//! Video decoding thread.

use super::pixfmt;
use super::queue::{Flush, Item, Opened, VideoFrame};
use super::session::{Order, Session, State};
use crate::ff::{self, Frame, SWS_ACCURATE_RND, SWS_BICUBIC, Scaler, VideoFilter, sys};
use crate::settings::{Deinterlace, DeinterlaceMode, Settings};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

struct Picture {
    s: Arc<Session>,
    dec: Option<Opened>,
    flush: Flush,
    /// The first picture after a seek has been delivered.
    landed: bool,
    next_pts: f64,
    last_pts: Option<f64>,
    /// Closest picture before the target, shown if the file ends there.
    before: Option<(Frame, f64, f64)>,
    filter: Option<VideoFilter>,
    filter_failed: String,
    scaler: Scaler,
    skip: sys::AVDiscard,
    hw_errors: u32,
    /// Failures so far, and whether the user knows that there will be no picture.
    errors: u32,
    told: bool,
    last_shown: Instant,
    interlaced_seen: u32,
}

pub fn run(s: Arc<Session>) {
    let mut me = Picture {
        dec: None,
        flush: Flush { serial: 0, epoch: 0, target: 0.0, precise: true },
        landed: false,
        next_pts: 0.0,
        last_pts: None,
        before: None,
        filter: None,
        filter_failed: String::new(),
        scaler: Scaler::default(),
        skip: sys::AVDiscard::AVDISCARD_DEFAULT,
        hw_errors: 0,
        errors: 0,
        told: false,
        last_shown: Instant::now(),
        interlaced_seen: 0,
        s,
    };
    while !me.s.stopped() {
        match me.s.vq.pop(Duration::from_millis(20)) {
            None => me.s.check_buffering(),
            Some(Item::Open(o)) => {
                *me.s.hw_name.lock() = o.dec.hw_name.clone();
                *me.s.decoder_name.lock() = o.dec.codec_name();
                me.dec = Some(*o);
                me.hw_errors = 0;
                me.filter = None;
            }
            Some(Item::Flush(f)) => {
                if let Some(d) = &mut me.dec {
                    d.dec.flush();
                }
                me.flush = f;
                me.landed = false;
                me.before = None;
                me.filter = None;
                me.set_skip(sys::AVDiscard::AVDISCARD_DEFAULT);
                me.next_pts = f.target;
                me.last_pts = None;
            }
            Some(Item::Packet(p, ts)) => {
                if me.stale() || me.dec.is_none() {
                    continue;
                }
                me.choose_skip(ts);
                let t0 = Instant::now();
                let mut r = me.dec.as_mut().unwrap().dec.send(Some(&p));
                if r.is_err_and(|e| e.is_again()) {
                    me.receive();
                    r = me.dec.as_mut().unwrap().dec.send(Some(&p));
                }
                if r.is_err_and(|e| !e.is_again()) {
                    me.error();
                }
                let us = t0.elapsed().as_micros() as u64;
                let old = me.s.stats.decode_us.load(Relaxed);
                me.s.stats.decode_us.store((old * 15 + us) / 16, Relaxed);
                me.receive();
            }
            Some(Item::Eof) => {
                if me.stale() {
                    continue;
                }
                if let Some(d) = &mut me.dec {
                    let _ = d.dec.send(None);
                    me.receive();
                }
                if let Some(mut f) = me.filter.take() {
                    let _ = f.push(None);
                    me.pull(&mut f);
                }
                if !me.landed
                    && let Some((f, p, d)) = me.before.take()
                {
                    me.deliver(f, p, d);
                }
                me.check_blank(1);
                if !me.stale() {
                    if !me.landed {
                        me.s.set_start(me.flush.serial, me.flush.target);
                    }
                    *me.s.last_frame_end.lock() = if me.landed { me.next_pts } else { me.flush.target };
                    me.s.video_done.store(me.flush.serial, Release);
                    me.s.clock.video_ready();
                }
                me.s.notify();
            }
            Some(Item::Close) => {
                me.dec = None;
                me.s.frames.clear();
                me.s.clock.video_ready();
            }
        }
    }
}

impl Picture {
    fn stale(&self) -> bool {
        self.s.serial() != self.flush.serial || self.s.stopped()
    }

    fn set_skip(&mut self, d: sys::AVDiscard) {
        if self.skip != d {
            self.skip = d;
            if let Some(o) = &mut self.dec {
                o.dec.set_skip(d);
            }
        }
    }

    /// Leaves out pictures nobody will see: before a seek target, or when decoding cannot keep up.
    fn choose_skip(&mut self, ts: f64) {
        use sys::AVDiscard as D;
        let set = self.s.settings.lock().clone();
        if self.flush.precise && !self.landed && ts < self.flush.target - 0.7 {
            self.set_skip(D::AVDISCARD_NONREF);
            return;
        }
        if !set.skip_late_frames || !self.landed || !self.s.clock.running() {
            self.set_skip(D::AVDISCARD_DEFAULT);
            return;
        }
        let lag = self.s.clock.now() - ts;
        let d = match lag {
            l if l > 3.0 => D::AVDISCARD_NONKEY,
            l if l > 0.4 => D::AVDISCARD_NONREF,
            l if l < 0.05 => D::AVDISCARD_DEFAULT,
            _ => self.skip,
        };
        self.set_skip(d);
    }

    /// Says so if not one picture could be decoded after `errors` failures.
    fn check_blank(&mut self, errors: u32) {
        if self.told || self.errors < errors || self.s.stats.decoded.load(Relaxed) > 0 || self.s.stopped() {
            return;
        }
        self.told = true;
        let codec = self.s.selection().video.and_then(|v| self.s.info()?.stream(v).map(|x| super::info::codec_label(&x.codec))).unwrap_or_default();
        let e = format!("its {codec} pictures cannot be decoded by this version of FFmpeg");
        if self.s.selection().audio.is_none() {
            *self.s.state.lock() = State::Failed(e);
            self.s.notify();
        } else {
            self.s.notice(format!("Only the sound can be played: {e}"));
            self.s.clock.video_ready();
        }
    }

    fn error(&mut self) {
        self.s.stats.decode_errors.fetch_add(1, Relaxed);
        self.errors += 1;
        self.check_blank(60);
        if self.dec.as_ref().is_some_and(|d| d.dec.hw_name.is_some()) {
            self.hw_errors += 1;
            if self.hw_errors == 4 {
                self.go_software();
            }
        }
    }
    fn go_software(&mut self) {
        log::warn!("hardware decoding failed, switching to software");
        self.s.order(Order::SoftwareVideo);
    }

    fn receive(&mut self) {
        while let Some(d) = &mut self.dec {
            let t0 = Instant::now();
            let r = d.dec.receive();
            if d.dec.hw_failed() && self.hw_errors < 4 {
                self.hw_errors = 4;
                self.go_software();
            }
            match r {
                Ok(f) => {
                    let us = t0.elapsed().as_micros() as u64;
                    let old = self.s.stats.decode_us.load(Relaxed);
                    self.s.stats.decode_us.store(old + us / 16, Relaxed);
                    self.s.stats.decoded.fetch_add(1, Relaxed);
                    self.frame(f);
                    if self.stale() {
                        return;
                    }
                }
                Err(e) => {
                    if !e.is_again() && !e.is_eof() {
                        self.error();
                    }
                    return;
                }
            }
        }
    }

    fn frame(&mut self, f: Frame) {
        let o = self.dec.as_ref().unwrap();
        let (tb, fps) = (o.time_base, o.fps);
        let r = f.raw();
        let mut pts = ff::ts_secs(r.best_effort_timestamp, tb).unwrap_or(self.next_pts);
        let one = if fps > 0.1 { 1.0 / fps } else { 0.04 };
        let mut dur = r.duration as f64 * ff::q2d(tb);
        if !(dur > 0.0 && dur < 60.0) {
            dur = one * (1.0 + r.repeat_pict as f64 / 2.0);
        }
        if self.last_pts == Some(pts) {
            // Two pictures with the same time would hide one of them.
            pts += dur / 2.0;
        }
        self.last_pts = Some(pts);
        self.next_pts = pts + dur;
        if let Some(cc) = f.side_data(sys::AVFrameSideDataType::AV_FRAME_DATA_A53_CC) {
            self.s.subs.lock().captions(pts, cc);
        }
        if self.flush.precise && !self.landed && pts + dur <= self.flush.target + 1e-3 {
            self.before = Some((f, pts, dur));
            return;
        }
        self.before = None;
        self.deliver(f, pts, dur);
    }

    fn deliver(&mut self, f: Frame, pts: f64, dur: f64) {
        let f = match f.download() {
            Ok(f) => f,
            Err(_) => return self.error(),
        };
        let set = self.s.settings.lock().clone();
        // Trust the interlaced flag only once several pictures carry it.
        self.interlaced_seen = if f.is_interlaced() { (self.interlaced_seen + 1).min(12) } else { self.interlaced_seen.saturating_sub(1) };
        let chain = filter_chain(&set, self.interlaced_seen > 2 || (f.is_interlaced() && !self.landed));
        if chain.is_empty() || chain == self.filter_failed {
            if self.filter.take().is_some() {
                log::debug!("video filters off");
            }
            return self.emit(f, pts, dur);
        }
        let key = VideoFilter::key_for(&f, &chain);
        if self.filter.as_ref().is_none_or(|x| x.key != key) {
            match VideoFilter::new(&f, sys::AVRational { num: 1, den: 1_000_000 }, &chain) {
                Ok(x) => self.filter = Some(x),
                Err(e) => {
                    log::warn!("video filter \"{chain}\": {e}");
                    self.s.notice(format!("Video filter not available: {e}"));
                    self.filter_failed = chain;
                    return self.emit(f, pts, dur);
                }
            }
        }
        let mut f = f;
        f.raw_mut().pts = (pts * 1e6) as i64;
        f.raw_mut().duration = (dur * 1e6) as i64;
        let mut x = self.filter.take().unwrap();
        if x.push(Some(&f)).is_err() {
            return self.emit(f, pts, dur);
        }
        self.pull(&mut x);
        self.filter = Some(x);
    }

    fn pull(&mut self, x: &mut VideoFilter) {
        while let Some((g, t)) = x.pull() {
            let d = g.raw().duration as f64 / 1e6;
            let t = t.unwrap_or(self.next_pts);
            self.emit(g, t, if d > 0.0 { d } else { 0.04 });
            if self.stale() {
                return;
            }
        }
    }

    fn emit(&mut self, f: Frame, pts: f64, dur: f64) {
        let s = self.s.clone();
        let running = s.clock.running();
        if self.landed && running && s.settings.lock().skip_late_frames && s.clock.now() - (pts + dur) > 0.12 && self.last_shown.elapsed() < Duration::from_millis(400) {
            s.stats.late.fetch_add(1, Relaxed);
            return;
        }
        let f = if pixfmt::plan(f.pix_fmt()).is_some() {
            f
        } else {
            let to = pixfmt::substitute(f.pix_fmt());
            match self.scaler.convert(&f, to, f.width(), f.height(), SWS_BICUBIC | SWS_ACCURATE_RND) {
                Ok(f) => f,
                Err(e) => {
                    log::warn!("cannot convert picture: {e}");
                    return;
                }
            }
        };
        if !self.landed {
            self.landed = true;
            s.set_start(self.flush.serial, if self.flush.precise { self.flush.target } else { pts });
            if !self.flush.precise {
                s.clock.land(pts, self.flush.epoch);
            }
        }
        self.last_shown = Instant::now();
        let bytes: usize = (0..4).map(|i| f.raw().linesize[i].unsigned_abs() as usize * f.height() as usize).sum();
        let max = (120_000_000 / bytes.max(1)).clamp(2, 8);
        let serial = self.flush.serial;
        let ok = s.frames.push(VideoFrame { frame: f, pts, dur, serial }, max, |q| {
            if s.serial() != serial || s.stopped() {
                return false;
            }
            // Nobody is looking (minimised window): keep decoding in step with the sound.
            while q.len() >= max && s.clock.running() && q.front().is_some_and(|f| s.clock.now() - (f.pts + f.dur) > 0.3) {
                q.pop_front();
            }
            true
        });
        if ok {
            s.clock.video_ready();
            s.notify();
        }
    }
}

/// The libavfilter chain for the current settings; empty if none is needed.
pub fn filter_chain(s: &Settings, interlaced: bool) -> String {
    let mut c: Vec<String> = vec![];
    if s.deinterlace == Deinterlace::On || (s.deinterlace == Deinterlace::Auto && interlaced) {
        let which = if s.deinterlace == Deinterlace::On { "all" } else { "interlaced" };
        c.push(match s.deinterlace_mode {
            DeinterlaceMode::Bwdif => format!("bwdif=mode=send_frame:deint={which}"),
            DeinterlaceMode::Bwdif2x => format!("bwdif=mode=send_field:deint={which}"),
            DeinterlaceMode::Yadif => format!("yadif=mode=send_frame:deint={which}"),
            DeinterlaceMode::Yadif2x => format!("yadif=mode=send_field:deint={which}"),
            DeinterlaceMode::W3fdif => format!("w3fdif=deint={which}"),
            DeinterlaceMode::Bob => "separatefields,scale=iw:ih*2:flags=bilinear".into(),
            DeinterlaceMode::Discard => "field=type=top,scale=iw:ih*2:flags=bicubic".into(),
            DeinterlaceMode::Blend => {
                let k = "0 1 0 0 2 0 0 1 0";
                format!("convolution={k}:{k}:{k}:{k}:1/4:1/4:1/4:1/4")
            }
            DeinterlaceMode::Ivtc => "fieldmatch,bwdif=deint=interlaced,decimate".into(),
        });
    }
    let d = s.video_fx.denoise;
    if d > 0.001 {
        c.push(format!("atadenoise=0a={0:.3}:0b={1:.3}:1a={0:.3}:1b={1:.3}:2a={0:.3}:2b={1:.3}:s=9", 0.02 + d * 0.06, 0.04 + d * 0.16));
    }
    if !s.video_filter.trim().is_empty() {
        c.push(s.video_filter.trim().to_string());
    }
    c.join(",")
}
