//! What plays, for the media controls of the system, and the orders that come back from there: media
//! keys, the buttons of a headset, the taskbar.

use super::{Action, App};
use crate::settings::Repeat;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum State {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Now {
    pub state: State,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub video: bool,
    /// JPEG or PNG.
    pub cover: Option<Arc<Vec<u8>>>,
    /// Unknown for live streams.
    pub duration: Option<f64>,
    pub seekable: bool,
    pub speed: f64,
    /// Whether something comes after this.
    pub next: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// How far a conversion is, from 0 to 1.
    pub progress: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Press {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    Back,
    Ahead,
    To(f64),
    Speed(f64),
    Shuffle(bool),
    Repeat(Repeat),
}

/// Takes orders on any thread.
pub type Presser = Arc<dyn Fn(Press) + Send + Sync>;

pub struct Teller {
    /// What the system was told last.
    pub said: Now,
    pub at: f64,
    when: Instant,
    looked: Instant,
    orders: Receiver<Press>,
    send: Sender<Press>,
    /// The last order, and whether it was a key pressed in our window.
    last: Option<(bool, Instant)>,
    #[cfg(windows)]
    system: Option<crate::win::Controls>,
}

impl Default for Teller {
    fn default() -> Self {
        let (send, orders) = channel();
        let past = Instant::now();
        Teller {
            said: Now::default(),
            at: 0.0,
            when: past,
            looked: past,
            orders,
            send,
            last: None,
            #[cfg(windows)]
            system: None,
        }
    }
}

impl Teller {
    /// For the parts of the system that give orders.
    pub fn presser(&self, ctx: &egui::Context) -> Presser {
        let (tx, ctx) = (self.send.clone(), ctx.clone());
        Arc::new(move |p| {
            let _ = tx.send(p);
            ctx.request_repaint();
        })
    }
}

/// How often it is checked whether there is something new to tell.
const PAUSE: Duration = Duration::from_millis(150);

impl App {
    /// Connects to the media controls. The window has to exist.
    #[cfg(windows)]
    pub fn use_media_controls(&mut self) {
        let p = self.teller.presser(&self.ctx);
        self.teller.system = crate::win::Controls::new(p);
    }

    /// Does what was asked for, and tells the system about changes.
    pub(super) fn talk_to_system(&mut self) {
        while let Ok(p) = self.teller.orders.try_recv() {
            self.press(p, false);
        }
        let wait = PAUSE.saturating_sub(self.teller.looked.elapsed());
        if !wait.is_zero() {
            self.ctx.request_repaint_after(wait);
            return;
        }
        self.teller.looked = Instant::now();
        let now = self.now();
        let at = self.player.position();
        if now.progress.is_some() {
            // Nothing else may be moving.
            self.ctx.request_repaint_after(Duration::from_millis(500));
        }
        let t = &self.teller;
        let since = if now.state == State::Playing { t.when.elapsed().as_secs_f64() } else { 0.0 };
        // The system counts on by itself, so it only has to know about jumps, and now and then the truth.
        let moved = now.state != State::Stopped && ((at - t.at - since * now.speed).abs() > 0.8 || since > 10.0);
        if now == t.said && !moved {
            return;
        }
        #[cfg(windows)]
        if let Some(s) = &self.teller.system {
            s.tell(&now, at);
        }
        self.teller.said = now;
        self.teller.at = at;
        self.teller.when = Instant::now();
    }

    fn now(&self) -> Now {
        let progress = self.convert.progress();
        let (Some(e), true) = (self.list.current_entry(), self.player.is_open()) else {
            return Now { progress, ..Now::default() };
        };
        // Radio stations send what they are playing.
        let live = self.session().and_then(|s| s.now_playing()).filter(|n| !n.trim().is_empty());
        let (title, artist) = match live {
            Some(n) => (n, e.display()),
            None if e.title.is_empty() => (e.display(), e.artist.clone()),
            None => (e.title.clone(), e.artist.clone()),
        };
        Now {
            state: if self.playing() { State::Playing } else { State::Paused },
            title,
            artist,
            album: e.album.clone(),
            video: !self.music(),
            cover: self.cover_file.clone(),
            duration: self.player.duration(),
            seekable: self.info.as_ref().is_some_and(|i| i.seekable),
            speed: self.player.speed(),
            next: self.list.neighbour(1, self.set.repeat).is_some(),
            shuffle: self.set.shuffle,
            repeat: self.set.repeat,
            progress,
        }
    }

    /// `ours` tells the keys that our window got from those that went to the system. One press of a
    /// media key may arrive on both ways, but should count only once.
    pub(super) fn press(&mut self, p: Press, ours: bool) {
        if self.teller.last.is_some_and(|(o, t)| o != ours && t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.teller.last = Some((ours, Instant::now()));
        match p {
            Press::Play if self.playing() => {}
            Press::Play | Press::Toggle => self.toggle_play(),
            Press::Pause if self.playing() => self.toggle_play(),
            Press::Pause => {}
            Press::Stop => self.act(Action::Stop),
            Press::Next => self.act(Action::Next),
            Press::Previous => self.act(Action::Previous),
            Press::Back => self.act(Action::BackShort),
            Press::Ahead => self.act(Action::ForwardShort),
            Press::To(t) => self.seek_to(t),
            Press::Speed(v) => self.set_speed(v),
            Press::Shuffle(on) => {
                if on != self.set.shuffle {
                    self.act(Action::Shuffle);
                }
            }
            Press::Repeat(r) => self.set.repeat = r,
        }
    }
}
