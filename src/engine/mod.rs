//! Playback.

pub mod clock;
pub mod demux;
pub mod dvd;
pub mod info;
mod picture;
pub mod pixfmt;
pub mod queue;
pub mod route;
pub mod session;
mod sound;

pub use info::{Kind, MediaInfo, StreamInfo};
pub use queue::VideoFrame;
pub use session::{Order, Selection, Session, Source, State, Waker};

use crate::audio::Sink;
use crate::settings::Settings;
use route::Route;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq)]
pub enum Event {
    Opened,
    Failed(String),
    /// Playback reached the end.
    Ended,
    /// The preloaded item with this id took over without a gap.
    Advanced(u64),
    Notice(String),
}

/// Plays one media at a time, with the next one optionally waiting in the wings.
pub struct Player {
    pub route: Arc<Route>,
    settings: Arc<Settings>,
    waker: Waker,
    cur: Option<Arc<Session>>,
    next: Option<(u64, Arc<Session>)>,
    announced: bool,
    failed: bool,
    ended: bool,
    speed: f64,
    paused: bool,
    audio_delay: f64,
    paused_at: Option<Instant>,
    idle: bool,
    /// When a picture was last asked for.
    looked: Option<Instant>,
    /// Part of the file to play.
    range: (f64, Option<f64>),
    loop_ab: (Option<f64>, Option<f64>),
}

impl Player {
    pub fn new(settings: Arc<Settings>, waker: Waker) -> Player {
        Player {
            route: Route::new(settings.clone()),
            settings,
            waker,
            cur: None,
            next: None,
            announced: false,
            failed: false,
            ended: false,
            speed: 1.0,
            paused: false,
            audio_delay: 0.0,
            paused_at: None,
            idle: false,
            looked: None,
            range: (0.0, None),
            loop_ab: (None, None),
        }
    }

    fn start(&self, src: Source, after: Option<Arc<Session>>) -> Arc<Session> {
        let s = Arc::new(Session::new(src, self.settings.clone(), self.route.clone(), self.waker.clone(), self.speed, self.paused, self.audio_delay, after));
        demux::spawn("demux", &s, demux::run);
        s
    }

    /// Opens a media and starts playing it. `end` cuts it short, as cue sheets need.
    pub fn open(&mut self, src: Source, end: Option<f64>) {
        self.drop_next();
        if let Some(c) = self.cur.take() {
            c.stop();
        }
        self.wake_device();
        self.audio_delay = 0.0;
        self.loop_ab = (None, None);
        self.range = (0.0, end);
        self.announced = false;
        self.failed = false;
        self.ended = false;
        self.paused = false;
        self.cur = Some(self.start(src, None));
    }
    /// Plays only from `start` on, and counts time from there.
    pub fn set_origin(&mut self, start: f64) {
        self.range.0 = start;
    }

    pub fn stop(&mut self) {
        self.drop_next();
        if let Some(c) = self.cur.take() {
            c.stop();
        }
        self.paused = false;
        self.route.close();
    }

    /// Prepares the item that follows, so that it can start without a gap.
    pub fn preload(&mut self, key: u64, src: Source) {
        if self.next.as_ref().is_some_and(|n| n.0 == key) {
            return;
        }
        self.drop_next();
        if let Some(c) = &self.cur {
            self.next = Some((key, self.start(src, Some(c.clone()))));
        }
    }
    pub fn drop_next(&mut self) {
        if let Some((_, n)) = self.next.take() {
            n.stop();
        }
    }
    pub fn preloaded(&self) -> Option<u64> {
        self.next.as_ref().map(|n| n.0)
    }

    pub fn session(&self) -> Option<&Arc<Session>> {
        self.cur.as_ref()
    }
    pub fn info(&self) -> Option<Arc<MediaInfo>> {
        self.cur.as_ref().and_then(|c| c.info().cloned())
    }
    pub fn sink(&self) -> Option<Arc<Sink>> {
        self.route.sink()
    }
    pub fn is_open(&self) -> bool {
        self.cur.is_some()
    }
    pub fn is_ready(&self) -> bool {
        self.cur.as_ref().is_some_and(|c| c.state() == State::Ready)
    }
    pub fn position(&self) -> f64 {
        self.cur.as_ref().map_or(0.0, |c| (c.clock.now() - self.range.0).max(0.0))
    }
    pub fn duration(&self) -> Option<f64> {
        let d = self.cur.as_ref()?.duration();
        match self.range.1 {
            Some(e) => Some(e - self.range.0),
            None => d.map(|d| d - self.range.0),
        }
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    /// Waiting for data that arrives too slowly.
    pub fn buffering(&self) -> bool {
        self.cur.as_ref().is_some_and(|c| c.clock.buffering())
    }
    pub fn speed(&self) -> f64 {
        self.speed
    }

    fn wake_device(&mut self) {
        self.paused_at = None;
        if std::mem::take(&mut self.idle) {
            self.route.idle(false);
        }
    }

    pub fn set_paused(&mut self, p: bool) {
        if !p {
            self.wake_device();
        } else if !self.paused {
            self.paused_at = Some(Instant::now());
        }
        self.paused = p;
        if let Some(c) = &self.cur {
            if !p && c.stepped.swap(false, Relaxed) {
                // Pictures were stepped through while the sound stood still.
                c.seek(c.clock.now(), true);
            }
            c.clock.set_paused(p);
        }
        (self.waker)();
    }

    pub fn seek(&mut self, t: f64, precise: bool) {
        self.ended = false;
        self.drop_next();
        if let Some(c) = &self.cur {
            let end = self.range.1.unwrap_or(f64::INFINITY);
            c.stepped.store(false, Relaxed);
            c.seek((t.max(0.0) + self.range.0).min(end), precise);
        }
    }

    pub fn set_speed(&mut self, v: f64) {
        let was = std::mem::replace(&mut self.speed, v.clamp(0.05, 16.0));
        self.route.set_speed(self.speed);
        for s in self.cur.iter().chain(self.next.iter().map(|n| &n.1)) {
            s.clock.set_speed(self.speed);
        }
        // Sound for a receiver has only one speed; at any other it has to be decoded here.
        if let Some(c) = &self.cur
            && c.coded.load(Relaxed)
            && (was == 1.0) != (self.speed == 1.0)
        {
            c.seek(c.clock.now(), true);
        }
    }

    pub fn audio_delay(&self) -> f64 {
        self.audio_delay
    }
    /// Positive values play the sound later than the picture.
    pub fn set_audio_delay(&mut self, d: f64) {
        self.audio_delay = d;
        if let Some(c) = &self.cur {
            let now = c.clock.now();
            *c.audio_delay.lock() = d;
            c.clock.set_delay(d);
            c.seek(now, true);
        }
    }

    pub fn loop_ab(&self) -> (Option<f64>, Option<f64>) {
        self.loop_ab
    }
    pub fn set_loop_ab(&mut self, a: Option<f64>, b: Option<f64>) {
        self.loop_ab = (a, b);
    }

    pub fn set_settings(&mut self, s: Arc<Settings>) {
        let restart = self.route.set_settings(s.clone());
        let video = s.hw_decoding != self.settings.hw_decoding
            || s.hw_device != self.settings.hw_device
            || s.decoder_threads != self.settings.decoder_threads
            || s.skip_loop_filter != self.settings.skip_loop_filter;
        let filters = s.deinterlace != self.settings.deinterlace
            || s.deinterlace_mode != self.settings.deinterlace_mode
            || s.video_filter != self.settings.video_filter
            || s.video_fx.denoise != self.settings.video_fx.denoise;
        let passthrough = self.settings.passthrough;
        self.settings = s.clone();
        for x in self.cur.iter().chain(self.next.iter().map(|n| &n.1)) {
            *x.settings.lock() = s.clone();
        }
        if let Some(c) = &self.cur
            && c.state() == State::Ready
        {
            if s.passthrough != passthrough && let a @ Some(_) = c.selection().audio {
                c.select(Kind::Audio, a);
            }
            if video && let v @ Some(_) = c.selection().video {
                c.select(Kind::Video, v);
            } else if restart || (filters && self.paused) {
                c.seek(c.clock.now(), true);
            }
        }
    }

    /// Shows the following (+1) or preceding (−1) picture while paused.
    pub fn step(&mut self, dir: i32) {
        if !self.paused {
            self.set_paused(true);
        }
        let Some(c) = &self.cur else { return };
        if c.selection().video.is_none() {
            return;
        }
        if dir > 0 {
            c.step.fetch_add(1, Relaxed);
            c.stepped.store(true, Relaxed);
        } else {
            let (pts, dur) = *c.shown.lock();
            c.stepped.store(false, Relaxed);
            c.seek(pts - dur * 0.5, true);
        }
        (self.waker)();
    }

    /// The picture to show now, if it changed, and how long until the next one is due.
    /// `lead` is how far ahead of now the display will actually refresh, `slack` how much a
    /// picture may miss its moment to keep an even pace.
    pub fn frame(&mut self, lead: f64, slack: f64) -> (Option<VideoFrame>, Option<f64>) {
        // Nobody misses what passes while the window is hidden.
        let watched = self.looked.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_millis(300));
        let Some(c) = &self.cur else { return (None, None) };
        let serial = c.serial();
        let force = c.first_shown.load(Relaxed) != serial;
        let step = c.step.load(Relaxed) > 0;
        let now = c.clock.now() + if c.clock.running() { lead * self.speed } else { 0.0 };
        let slack = if c.clock.running() { slack * self.speed } else { 0.0 };
        let d = c.frames.take(serial, now, slack, force || step);
        if let Some(f) = &d.frame {
            c.first_shown.store(serial, Relaxed);
            c.stats.shown.fetch_add(1, Relaxed);
            if d.skipped > 0 && !force && watched {
                // Only a loss if the display could have shown it.
                c.stats.late.fetch_add((f.dur / self.speed > 0.012) as u64 * d.skipped as u64, Relaxed);
            }
            *c.shown.lock() = (f.pts, f.dur);
            if step && !force {
                c.step.fetch_sub(1, Relaxed);
                c.clock.hold_at(f.pts);
            }
        }
        let wait = d.next.filter(|_| c.clock.running()).map(|n| ((n - c.clock.now()) / self.speed - lead).max(0.0));
        (d.frame, wait)
    }

    /// Advances the state machine; call regularly.
    pub fn tick(&mut self) -> Vec<Event> {
        let mut ev = vec![];
        if self.paused && !self.idle && self.paused_at.is_some_and(|t| t.elapsed() > Duration::from_secs(8)) {
            self.idle = true;
            self.route.idle(true);
        }
        let Some(c) = self.cur.clone() else { return ev };
        ev.extend(c.take_notices().into_iter().map(Event::Notice));
        match c.state() {
            State::Opening => return ev,
            State::Failed(e) => {
                // This can also turn out after it seemed to have opened.
                if !std::mem::replace(&mut self.failed, true) {
                    ev.push(Event::Failed(e));
                }
                return ev;
            }
            State::Ready => {
                if !std::mem::replace(&mut self.announced, true) {
                    ev.push(Event::Opened);
                }
            }
        }
        if self.sink().is_some_and(|k| k.is_dead()) {
            log::info!("sound device lost, reopening");
            self.route.invalidate();
            c.seek(c.clock.now(), true);
        }
        // Gapless hand-over: the sound of the next item has become audible.
        let heard = self.next.as_ref().and_then(|(key, n)| {
            let k = n.sink.lock().clone()?;
            k.position().is_some_and(|p| p.0 == n.epoch()).then(|| (*key, n.clone(), k))
        });
        if let Some((key, n, k)) = heard {
            n.chained.store(false, Release);
            n.clock.set_paused(self.paused);
            n.clock.attach(Some(k));
            self.next = None;
            c.stop();
            self.cur = Some(n);
            self.range = (0.0, None);
            self.loop_ab = (None, None);
            self.audio_delay = 0.0;
            self.ended = false;
            ev.push(Event::Advanced(key));
            return ev;
        }
        let now = c.clock.now();
        if let (Some(a), Some(b)) = self.loop_ab
            && now - self.range.0 >= b
            && b > a
        {
            self.seek(a, true);
            return ev;
        }
        let cut = self.range.1.is_some_and(|e| now >= e);
        if !self.ended && (cut || c.finished()) {
            // A preloaded item is about to take over by itself.
            if self.next.as_ref().is_some_and(|n| matches!(n.1.state(), State::Ready) && (n.1.waits.load(Acquire) || n.1.sink.lock().is_some())) && !cut {
                return ev;
            }
            self.ended = true;
            ev.push(Event::Ended);
        }
        ev
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
        self.route.shutdown();
    }
}
