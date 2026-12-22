//! State shared by the threads that play one media, and by the interface.

use super::clock::Clock;
use super::info::{Kind, MediaInfo};
use super::queue::{FrameQueue, Queue};
use super::route::Route;
use crate::audio::Sink;
use crate::ff::Interrupt;
use crate::settings::Settings;
use crate::subtitle::{Store, TrackId};
use parking_lot::{Condvar, Mutex};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Numbers that are unique across all sessions.
pub fn fresh() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Relaxed)
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Opening,
    Ready,
    Failed(String),
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Source {
    pub url: String,
    /// Forces an FFmpeg input format, as capture devices need.
    pub format: Option<String>,
    pub options: Vec<(String, String)>,
    pub start: Option<f64>,
}

#[derive(Default)]
pub struct Stats {
    pub decoded: AtomicU64,
    pub shown: AtomicU64,
    /// Frames skipped because they came too late.
    pub late: AtomicU64,
    pub decode_errors: AtomicU64,
    pub audio_blocks: AtomicU64,
    pub bytes: AtomicU64,
    /// Smoothed input bitrate in bits per second.
    pub bitrate: AtomicU64,
    pub decode_us: AtomicU64,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub struct Selection {
    pub video: Option<usize>,
    pub audio: Option<usize>,
}

pub enum Order {
    Select(Kind, Option<usize>),
    /// Reopen the video decoder without hardware help.
    SoftwareVideo,
    Record(Option<PathBuf>),
}

#[derive(Default)]
pub struct Ctl {
    pub seek: Option<(f64, bool)>,
    pub orders: Vec<Order>,
}

pub struct Session {
    pub id: u64,
    pub source: Source,
    pub settings: Mutex<Arc<Settings>>,
    pub route: Arc<Route>,
    pub clock: Clock,
    pub frames: FrameQueue,
    pub subs: Mutex<Store>,
    pub stats: Stats,
    pub(super) state: Mutex<State>,
    pub(super) info: OnceLock<Arc<MediaInfo>>,
    pub(super) ctl: Mutex<Ctl>,
    pub(super) wake: Condvar,
    pub(super) vq: Queue,
    pub(super) aq: Queue,
    pub(super) sel: Mutex<Selection>,
    pub(super) interrupt: Arc<Interrupt>,
    pub(super) quit: AtomicBool,
    /// Changes with every seek.
    pub(super) serial: AtomicU64,
    /// Changes whenever the sound restarts.
    pub(super) epoch: AtomicU64,
    pub(super) eof: AtomicBool,
    /// The demuxer has read far enough ahead and is resting.
    pub(super) full: AtomicBool,
    pub(super) start_at: Mutex<(u64, Option<f64>)>,
    pub(super) video_done: AtomicU64,
    pub(super) audio_done: AtomicU64,
    pub(super) last_frame_end: Mutex<f64>,
    pub(super) waker: Waker,
    pub(super) sink: Mutex<Option<Arc<Sink>>>,
    /// Session this one follows without a gap; it takes over the sound once that one is done.
    pub(super) after: Mutex<Option<Arc<Session>>>,
    pub(super) chained: AtomicBool,
    /// Ready to follow, but the device has to be opened anew once the item before has been heard.
    pub(super) waits: AtomicBool,
    /// The sound could go to a receiver without being decoded.
    pub(super) coded: AtomicBool,
    pub(super) hungry_since: Mutex<Option<Instant>>,
    pub(super) recording: Mutex<Option<PathBuf>>,
    pub(super) notices: Mutex<Vec<String>>,
    pub(super) audio_delay: Mutex<f64>,
    /// Pictures to advance by while paused.
    pub(super) step: AtomicU64,
    pub(super) stepped: AtomicBool,
    /// Time and length of the picture on screen.
    pub(super) shown: Mutex<(f64, f64)>,
    pub(super) first_shown: AtomicU64,
    pub(super) hw_name: Mutex<Option<String>>,
    pub(super) decoder_name: Mutex<String>,
    /// What a radio station says it is playing.
    pub(super) now_playing: Mutex<Option<String>>,
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(source: Source, settings: Arc<Settings>, route: Arc<Route>, waker: Waker, speed: f64, paused: bool, delay: f64, after: Option<Arc<Session>>) -> Session {
        Session {
            id: fresh(),
            source,
            settings: Mutex::new(settings),
            route,
            clock: Clock::new(speed, paused, delay),
            frames: FrameQueue::default(),
            subs: Mutex::default(),
            stats: Stats::default(),
            state: Mutex::new(State::Opening),
            info: OnceLock::new(),
            ctl: Mutex::default(),
            wake: Condvar::new(),
            vq: Queue::default(),
            aq: Queue::default(),
            sel: Mutex::default(),
            interrupt: Arc::default(),
            quit: AtomicBool::new(false),
            serial: AtomicU64::new(0),
            epoch: AtomicU64::new(0),
            eof: AtomicBool::new(false),
            full: AtomicBool::new(false),
            start_at: Mutex::new((0, None)),
            video_done: AtomicU64::new(0),
            audio_done: AtomicU64::new(0),
            last_frame_end: Mutex::new(0.0),
            waker,
            sink: Mutex::new(None),
            chained: AtomicBool::new(after.is_some()),
            waits: AtomicBool::new(false),
            coded: AtomicBool::new(false),
            after: Mutex::new(after),
            hungry_since: Mutex::new(None),
            recording: Mutex::new(None),
            notices: Mutex::default(),
            audio_delay: Mutex::new(delay),
            step: AtomicU64::new(0),
            stepped: AtomicBool::new(false),
            shown: Mutex::new((0.0, 0.04)),
            first_shown: AtomicU64::new(0),
            hw_name: Mutex::new(None),
            decoder_name: Mutex::default(),
            now_playing: Mutex::default(),
        }
    }
    pub fn info(&self) -> Option<&Arc<MediaInfo>> {
        self.info.get()
    }
    pub fn state(&self) -> State {
        self.state.lock().clone()
    }
    pub fn selection(&self) -> Selection {
        *self.sel.lock()
    }
    pub fn serial(&self) -> u64 {
        self.serial.load(Acquire)
    }
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Acquire)
    }
    pub fn stopped(&self) -> bool {
        self.quit.load(Relaxed)
    }
    pub fn stop(&self) {
        self.quit.store(true, Release);
        self.interrupt.abort.store(true, Release);
        self.wake.notify_all();
        self.vq.wake();
        self.aq.wake();
    }
    pub fn duration(&self) -> Option<f64> {
        self.info().and_then(|i| i.duration)
    }
    pub fn notify(&self) {
        (self.waker)()
    }
    pub fn notice(&self, s: impl Into<String>) {
        self.notices.lock().push(s.into());
        self.notify();
    }
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.lock())
    }
    /// Hardware decoder in use, if any.
    pub fn hw_name(&self) -> Option<String> {
        self.hw_name.lock().clone()
    }
    pub fn now_playing(&self) -> Option<String> {
        self.now_playing.lock().clone()
    }
    pub fn decoder_name(&self) -> String {
        self.decoder_name.lock().clone()
    }

    pub fn seek(&self, to: f64, precise: bool) {
        let to = match self.duration() {
            Some(d) => to.clamp(0.0, d),
            None => to.max(0.0),
        };
        {
            let mut c = self.ctl.lock();
            c.seek = Some((to, precise));
            let e = fresh();
            self.serial.store(e, Release);
            self.epoch.store(e, Release);
            self.eof.store(false, Release);
            let sel = self.selection();
            self.clock.jump(to, e, sel.video.is_some(), sel.audio.is_some());
        }
        self.wake.notify_all();
        self.notify();
    }
    pub fn order(&self, o: Order) {
        self.ctl.lock().orders.push(o);
        self.wake.notify_all();
    }
    pub fn select(&self, k: Kind, i: Option<usize>) {
        self.order(Order::Select(k, i));
    }
    pub fn select_subtitle(&self, id: Option<TrackId>, second: bool) {
        self.subs.lock().select(id, second);
        self.notify();
    }
    pub fn recording(&self) -> Option<PathBuf> {
        self.recording.lock().clone()
    }

    pub(super) fn set_start(&self, serial: u64, t: f64) {
        *self.start_at.lock() = (serial, Some(t));
    }

    /// How far ahead packets have been read, in seconds.
    pub fn read_ahead(&self) -> f64 {
        let sel = self.selection();
        let (v, a) = (self.vq.fill().secs, self.aq.fill().secs);
        match (sel.video, sel.audio) {
            (Some(_), Some(_)) => v.min(a),
            (Some(_), None) => v,
            _ => a,
        }
    }
    /// Share of the wanted reserve that has arrived while buffering.
    pub fn buffer_level(&self) -> f32 {
        (self.read_ahead() / self.reserve()).clamp(0.0, 1.0) as f32
    }
    fn reserve(&self) -> f64 {
        match self.info() {
            Some(i) if i.network => self.settings.lock().network_caching_ms as f64 / 1000.0,
            _ => 0.3,
        }
    }

    /// Pauses for data when a slow source cannot keep up, and resumes once there is a reserve.
    pub(super) fn check_buffering(&self) {
        let on = self.clock.buffering();
        if self.eof.load(Acquire) || self.full.load(Acquire) {
            if on {
                self.clock.set_buffering(false);
                self.notify();
            }
            *self.hungry_since.lock() = None;
            return;
        }
        if on {
            if self.read_ahead() >= self.reserve() {
                self.clock.set_buffering(false);
                self.notify();
            }
            return;
        }
        let sel = self.selection();
        let dry_a = sel.audio.is_some() && self.aq.fill().packets == 0 && self.sink.lock().as_ref().is_some_and(|s| s.buffered() < 0.1);
        let dry_v = sel.video.is_some() && self.vq.fill().packets == 0 && self.frames.is_empty();
        // Sound may legitimately end before the picture does.
        let hungry = if sel.video.is_some() { dry_v || (dry_a && self.vq.fill().secs < 0.5) } else { dry_a };
        let mut h = self.hungry_since.lock();
        if !hungry || !self.clock.running() {
            *h = None;
        } else if h.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(120) {
            *h = None;
            drop(h);
            self.clock.set_buffering(true);
            self.notify();
        }
    }

    /// True once everything has been played.
    pub fn finished(&self) -> bool {
        if self.state() != State::Ready || !self.eof.load(Acquire) || self.clock.paused() {
            return false;
        }
        let sel = self.selection();
        let Some(info) = self.info() else { return false };
        if info.is_image {
            return self.clock.now() >= self.settings.lock().image_seconds;
        }
        let audio = sel.audio.is_none() || (self.audio_done.load(Acquire) == self.epoch() && self.sink.lock().as_ref().is_none_or(|s| s.drained()));
        let now = self.clock.now();
        // Damage can move a picture hours away. Past the end there is no point in waiting for it.
        let next = self.frames.first().unwrap_or_else(|| *self.last_frame_end.lock());
        let lost = info.duration.is_some_and(|d| now > d + 0.5) && next > now + 5.0;
        let video = sel.video.is_none()
            || lost
            || (self.video_done.load(Acquire) == self.serial() && self.frames.is_empty() && self.clock.now() + 0.002 >= *self.last_frame_end.lock());
        audio && video
    }
}
