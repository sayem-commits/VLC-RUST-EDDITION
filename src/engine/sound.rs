//! Audio decoding thread.

use super::queue::{Flush, Item, Opened};
use super::route::replay_gain;
use super::session::Session;
use crate::audio::Writer;
use crate::ff::{self, Frame, MixOptions, Resampler};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

struct Sound {
    s: Arc<Session>,
    dec: Option<Opened>,
    rs: Option<Resampler>,
    key: (i32, i32, usize, u32),
    w: Option<Writer>,
    flush: Flush,
    started: bool,
    /// Media time of the next sample to be written.
    next: f64,
    /// Converted frames still to be dropped so that sound starts exactly on time.
    trim: usize,
    gain: f32,
    buf: Vec<f32>,
}

pub fn run(s: Arc<Session>) {
    let mut me = Sound {
        dec: None,
        rs: None,
        key: Default::default(),
        w: None,
        flush: Flush { serial: 0, epoch: 0, target: 0.0, precise: true },
        started: false,
        next: 0.0,
        trim: 0,
        gain: 1.0,
        buf: vec![],
        s,
    };
    while !me.s.stopped() {
        match me.s.aq.pop(Duration::from_millis(20)) {
            None => me.idle(),
            Some(Item::Open(o)) => {
                me.dec = Some(*o);
                me.rs = None;
                me.gain = me.replay_gain();
            }
            Some(Item::Flush(f)) => {
                if let Some(d) = &mut me.dec {
                    d.dec.flush();
                }
                me.rs = None;
                me.flush = f;
                me.started = false;
                me.gain = me.replay_gain();
            }
            Some(Item::Packet(p, _)) => {
                if me.stale() {
                    continue;
                }
                let Some(d) = &mut me.dec else { continue };
                let mut r = d.dec.send(Some(&p));
                if r.is_err_and(|e| e.is_again()) {
                    me.receive();
                    r = me.dec.as_mut().unwrap().dec.send(Some(&p));
                }
                if r.is_err() {
                    me.s.stats.decode_errors.fetch_add(1, Relaxed);
                }
                me.receive();
            }
            Some(Item::Eof) => {
                if me.stale() {
                    continue;
                }
                if let Some(d) = &mut me.dec {
                    let _ = d.dec.send(None);
                    me.receive();
                    me.drain_resampler();
                }
                if let (Some(w), true) = (&me.w, me.started) {
                    w.end();
                } else if !me.started && !me.stale() && me.dec.is_some() {
                    // The track has no sound after this point: let the clock run on its own.
                    // Without a track it does so already, and must be left alone.
                    me.begin_silent();
                }
                if !me.stale() {
                    me.s.audio_done.store(me.flush.epoch, Release);
                }
                me.s.notify();
            }
            Some(Item::Close) => {
                me.dec = None;
                me.rs = None;
                if let Some(w) = me.w.take() {
                    w.flush();
                }
                *me.s.sink.lock() = None;
                me.s.clock.attach(None);
            }
        }
    }
    // Whoever plays next takes the sink over; otherwise fade out here.
    if let Some(w) = &me.w {
        w.flush();
    }
}

impl Sound {
    fn stale(&self) -> bool {
        self.s.epoch() != self.flush.epoch || self.s.stopped()
    }
    fn replay_gain(&self) -> f32 {
        let set = self.s.settings.lock().clone();
        self.s.info().map_or(1.0, |i| replay_gain(&set, |k| i.tag(k).map(str::to_owned)))
    }

    fn receive(&mut self) {
        while let Some(d) = &mut self.dec {
            match d.dec.receive() {
                Ok(f) => {
                    self.s.stats.audio_blocks.fetch_add(1, Relaxed);
                    let tb = d.time_base;
                    self.frame(f, tb);
                    if self.stale() {
                        return;
                    }
                }
                Err(e) => {
                    if !e.is_again() && !e.is_eof() {
                        self.s.stats.decode_errors.fetch_add(1, Relaxed);
                    }
                    return;
                }
            }
        }
    }

    /// Where the sound has to begin after a seek.
    fn start_point(&self, own: Option<f64>) -> Option<f64> {
        let delay = *self.s.audio_delay.lock();
        if self.flush.precise {
            return Some(self.flush.target - delay);
        }
        if self.s.selection().video.is_none() {
            return own.or(Some(self.flush.target));
        }
        // The picture decides: it can only start on certain frames.
        let t0 = Instant::now();
        while !self.stale() {
            if let (n, Some(t)) = *self.s.start_at.lock()
                && n == self.flush.serial
            {
                return Some(t - delay);
            }
            if t0.elapsed() > Duration::from_secs(4) || self.s.video_done.load(Acquire) == self.flush.serial {
                return Some(own.unwrap_or(self.flush.target));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    /// Gets hold of the device and starts a new stretch of sound at `start`.
    fn begin(&mut self, start: f64, rate: i32, channels: usize, speakers: u32) {
        let after = self.s.after.lock().take();
        if let Some(prev) = &after {
            // Gapless: append right behind the last sample of the previous track.
            while !prev.stopped() && prev.audio_done.load(Acquire) != prev.epoch() && !self.stale() {
                std::thread::sleep(Duration::from_millis(3));
            }
            if !self.s.route.fits(rate, channels, speakers) {
                // The device will be opened anew, and what of the previous track is still in it would be lost.
                self.s.waits.store(true, Release);
                while !prev.stopped() && !self.stale() && prev.sink.lock().clone().is_some_and(|k| !k.is_dead() && !k.drained()) {
                    std::thread::sleep(Duration::from_millis(3));
                }
            }
        }
        let Some((sink, news)) = self.s.route.acquire(rate, channels, speakers, || !self.s.stopped()) else { return };
        if let Some(n) = news {
            self.s.notice(n);
        }
        if self.w.as_ref().is_none_or(|w| !Arc::ptr_eq(&w.sink, &sink) || !w.is_owner()) {
            let Some(w) = sink.claim_if(|| !self.s.stopped()) else { return };
            self.w = Some(w);
        }
        let w = self.w.as_ref().unwrap();
        if after.is_none() {
            w.flush();
        }
        w.mark(self.flush.epoch, start);
        *self.s.sink.lock() = Some(sink.clone());
        if !self.s.chained.load(Acquire) {
            self.s.clock.attach(Some(sink));
        }
        self.started = true;
        self.next = start;
    }

    fn begin_silent(&mut self) {
        if let Some(t) = self.start_point(None) {
            self.begin(t, 48000, 2, 0);
            if let Some(w) = &self.w {
                w.end();
            }
        }
    }

    fn silence(&mut self, secs: f64) {
        let Some(w) = &self.w else { return };
        let mut left = (secs * w.sink.rate as f64).round() as usize;
        let zero = [0f32; 1024];
        let ch = w.sink.channels;
        while left > 0 {
            let n = left.min(zero.len() / ch);
            if !w.write(&zero[..n * ch], &|| self.stale()) {
                return;
            }
            left -= n;
        }
    }

    fn frame(&mut self, f: Frame, tb: ff::sys::AVRational) {
        let r = f.raw();
        let (rate, n, ch) = (r.sample_rate, f.samples(), f.channels());
        if rate <= 0 || n == 0 || ch == 0 || self.stale() {
            return;
        }
        let dur = n as f64 / rate as f64;
        let t = ff::ts_secs(r.best_effort_timestamp, tb).unwrap_or(self.next);
        let mut from = t;
        if !self.started {
            let Some(start) = self.start_point(Some(t)) else { return };
            if t + dur <= start + 1e-6 {
                return;
            }
            self.begin(start, rate, ch, ff::speakers(&r.ch_layout));
            if self.stale() || !self.started {
                return;
            }
            from = t.max(start);
        }
        let Some(out_rate) = self.w.as_ref().map(|w| w.sink.rate) else { return };
        let key = (rate, r.format, ch, out_rate);
        if self.rs.is_none() || self.key != key {
            self.drain_resampler();
            let mix = MixOptions { center_db: -3.0 + self.s.settings.lock().center_boost_db, ..Default::default() };
            let sink = &self.w.as_ref().unwrap().sink;
            match Resampler::for_speakers(&r.ch_layout, ff::sample_fmt_from(r.format), rate, out_rate as i32, sink.channels, sink.speakers, mix) {
                Ok(x) => self.rs = Some(x),
                Err(e) => {
                    log::warn!("cannot convert audio: {e}");
                    return;
                }
            }
            self.key = key;
            self.trim = 0;
        }
        if from > t {
            self.trim = ((from - t) * out_rate as f64).round() as usize;
        }
        // Follow the timestamps without touching the samples; only real holes are filled.
        let gap = from - self.next;
        if gap > 0.1 && gap < 20.0 {
            self.silence(gap);
        } else if gap.abs() > 0.004 {
            self.w.as_ref().unwrap().mark(self.flush.epoch, from);
        }
        self.next = t + dur;
        self.buf.clear();
        let Some(rs) = &mut self.rs else { return };
        if let Err(e) = rs.convert(Some(&f), &mut self.buf) {
            log::warn!("audio conversion: {e}");
            return;
        }
        self.write_out();
    }

    fn write_out(&mut self) {
        let Some(w) = &self.w else { return };
        let ch = w.sink.channels;
        let skip = self.trim.min(self.buf.len() / ch);
        self.trim -= skip;
        if self.gain != 1.0 {
            self.buf.iter_mut().for_each(|x| *x *= self.gain);
        }
        w.write(&self.buf[skip * ch..], &|| self.stale());
    }

    fn drain_resampler(&mut self) {
        if let Some(rs) = &mut self.rs {
            self.buf.clear();
            if rs.convert(None, &mut self.buf).is_ok() {
                self.write_out();
            }
        }
        self.rs = None;
    }

    /// Nothing to decode right now.
    fn idle(&mut self) {
        self.s.check_buffering();
        if self.dec.is_none() || self.flush.epoch == 0 || self.stale() || self.s.eof.load(Acquire) || !self.s.full.load(Acquire) {
            return;
        }
        // The demuxer has read as far ahead as it may and found no sound: there is none for a
        // while, so play silence to keep time moving.
        if self.s.aq.fill().packets == 0 && self.s.selection().video.is_some() {
            if !self.started {
                let Some(t) = self.start_point(None) else { return };
                self.begin(t, 48000, 2, 0);
            }
            self.silence(0.05);
            self.next += 0.05;
        }
    }
}
