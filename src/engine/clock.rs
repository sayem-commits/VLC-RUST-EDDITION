//! The time shown to the user. It follows the sound being heard, or the system clock when
//! there is no sound.

use crate::audio::Sink;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Instant;

pub struct Clock(Mutex<St>);

struct St {
    /// Position while stopped or waiting.
    hold: f64,
    since: Option<Instant>,
    speed: f64,
    paused: bool,
    buffering: bool,
    wait_video: bool,
    wait_audio: bool,
    sink: Option<Arc<Sink>>,
    /// Only sound written under this id counts.
    epoch: u64,
    /// How much later than its picture the sound is played.
    delay: f64,
}

impl St {
    fn go(&self) -> bool {
        !(self.paused || self.buffering || self.wait_video || self.wait_audio)
    }
    fn wall(&self) -> f64 {
        self.hold + self.since.map_or(0.0, |t| t.elapsed().as_secs_f64() * self.speed)
    }
    fn read(&mut self) -> f64 {
        if let Some(k) = &self.sink {
            if let Some((id, t)) = k.position()
                && id == self.epoch
            {
                self.hold = t + self.delay;
            }
            return self.hold;
        }
        self.wall()
    }
    fn sync(&mut self) {
        let go = self.go();
        if let Some(k) = &self.sink {
            k.set_paused(!go);
            return;
        }
        if go && self.since.is_none() {
            self.since = Some(Instant::now());
        } else if !go && self.since.is_some() {
            self.hold = self.wall();
            self.since = None;
        }
    }
}

impl Clock {
    pub fn new(speed: f64, paused: bool, delay: f64) -> Self {
        Clock(Mutex::new(St {
            hold: 0.0,
            since: None,
            speed,
            paused,
            buffering: false,
            wait_video: false,
            wait_audio: true,
            sink: None,
            epoch: 0,
            delay,
        }))
    }
    pub fn now(&self) -> f64 {
        self.0.lock().read()
    }
    /// True while time is meant to advance.
    pub fn running(&self) -> bool {
        self.0.lock().go()
    }
    pub fn paused(&self) -> bool {
        self.0.lock().paused
    }
    pub fn buffering(&self) -> bool {
        self.0.lock().buffering
    }
    /// Jumps to `t` and waits there for the new picture and sound.
    pub fn jump(&self, t: f64, epoch: u64, wait_video: bool, wait_audio: bool) {
        let mut s = self.0.lock();
        s.hold = t;
        s.since = None;
        s.epoch = epoch;
        s.wait_video = wait_video;
        // A sink holds back by itself until sound arrives.
        s.wait_audio = wait_audio && s.sink.is_none();
        s.sync();
    }
    /// Corrects the position after a jump that landed elsewhere.
    pub fn land(&self, t: f64, epoch: u64) {
        let mut s = self.0.lock();
        if s.epoch == epoch && s.since.is_none() {
            s.hold = t;
        }
    }
    /// Moves the time while standing still, as when stepping through pictures.
    pub fn hold_at(&self, t: f64) {
        let mut s = self.0.lock();
        if !s.go() {
            s.read();
            s.hold = t;
            // Until sound restarts from here, its position no longer applies.
            s.epoch = 0;
        }
    }
    pub fn set_paused(&self, p: bool) {
        let mut s = self.0.lock();
        s.hold = if s.since.is_none() { s.read() } else { s.hold };
        s.paused = p;
        s.sync();
    }
    pub fn set_buffering(&self, b: bool) {
        let mut s = self.0.lock();
        s.buffering = b;
        s.sync();
    }
    pub fn video_ready(&self) {
        let mut s = self.0.lock();
        s.wait_video = false;
        s.sync();
    }
    pub fn speed(&self) -> f64 {
        self.0.lock().speed
    }
    pub fn set_speed(&self, v: f64) {
        let mut s = self.0.lock();
        s.hold = s.read();
        if s.since.is_some() {
            s.since = Some(Instant::now());
        }
        s.speed = v;
    }
    pub fn set_delay(&self, d: f64) {
        self.0.lock().delay = d;
    }
    /// Follows `sink` from now on; `None` returns to the system clock.
    pub fn attach(&self, sink: Option<Arc<Sink>>) {
        let mut s = self.0.lock();
        s.hold = s.read();
        s.since = None;
        s.sink = sink;
        s.wait_audio = false;
        s.sync();
    }
}
