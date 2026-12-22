//! Draws subtitles on a thread of its own, so that they never hold up the picture.

use super::render::{Image, Renderer, Source, View};
use super::{Store, TrackId};
use crate::engine::Session;
use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::Duration;

/// When and how to show the subtitles of a session.
#[derive(Clone)]
pub struct Request {
    pub session: Arc<Session>,
    /// Position in the media, already corrected for the delay of each track.
    pub time: [f64; 2],
    pub view: View,
}

#[derive(Default)]
struct State {
    next: Option<Request>,
    asked: u64,
    done: u64,
    images: Arc<Vec<Image>>,
    families: Arc<Vec<String>>,
    quit: bool,
}

#[derive(Default)]
struct Shared {
    st: Mutex<State>,
    work: Condvar,
    ready: Condvar,
    busy: AtomicBool,
}

pub struct Overlay {
    sh: Arc<Shared>,
}

impl Overlay {
    /// `wake` is called when a drawing took too long to be returned right away.
    pub fn new(wake: impl Fn() + Send + 'static) -> Overlay {
        let sh = Arc::<Shared>::default();
        let s = sh.clone();
        std::thread::Builder::new().name("subtitles".into()).spawn(move || run(s, wake)).expect("cannot start a thread");
        Overlay { sh }
    }

    /// The subtitles for `r`. If they are not ready within a few milliseconds, the previous ones.
    pub fn show(&self, r: Request) -> Arc<Vec<Image>> {
        let mut st = self.sh.st.lock();
        st.next = Some(r);
        st.asked += 1;
        let id = st.asked;
        self.sh.work.notify_one();
        if !self.sh.busy.load(Relaxed) {
            self.sh.ready.wait_while_for(&mut st, |s| s.done < id, Duration::from_millis(4));
        }
        st.images.clone()
    }

    /// Font families on this computer; empty until they have been listed.
    pub fn families(&self) -> Arc<Vec<String>> {
        self.sh.st.lock().families.clone()
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.sh.st.lock().quit = true;
        self.sh.work.notify_one();
    }
}

/// True if the session has anything to show at all.
pub fn wanted(s: &Session) -> bool {
    let st = s.subs.lock();
    st.active.is_some() || st.second.is_some()
}

fn sources(st: &Store, time: [f64; 2]) -> Vec<Source> {
    let one = |id: &Option<TrackId>, t: f64, top: bool| {
        let k = st.track(id.as_ref()?)?;
        Some(Source { header: k.header.clone(), styled: k.styled, canvas: k.canvas, events: k.active_at(t), top })
    };
    [one(&st.active, time[0], false), one(&st.second, time[1], true)].into_iter().flatten().collect()
}

/// The next moment within three seconds at which a new line appears.
fn upcoming(st: &Store, time: [f64; 2]) -> Option<f64> {
    [(&st.active, time[0]), (&st.second, time[1])]
        .into_iter()
        .filter_map(|(id, t)| {
            let k = st.track(id.as_ref()?)?;
            let i = k.events.partition_point(|e| e.start <= t);
            k.events.get(i).map(|e| e.start - t).filter(|d| *d < 3.0)
        })
        .min_by(f64::total_cmp)
}

fn run(sh: Arc<Shared>, wake: impl Fn()) {
    let mut r = Renderer::new(true);
    sh.st.lock().families = Arc::new(r.fonts().families());
    let mut session = 0;
    let mut prepared = (0u64, 0.0f64);
    loop {
        let (req, id) = {
            let mut st = sh.st.lock();
            while st.next.is_none() && !st.quit {
                sh.work.wait(&mut st);
            }
            if st.quit {
                return;
            }
            (st.next.take().unwrap(), st.asked)
        };
        if req.session.id != session {
            session = req.session.id;
            r.fonts().forget_added();
            for f in req.session.info().iter().flat_map(|i| &i.fonts) {
                r.fonts().add(f.to_vec());
            }
        }
        let (src, ahead) = {
            let st = req.session.subs.lock();
            (sources(&st, req.time), upcoming(&st, req.time))
        };
        let t0 = std::time::Instant::now();
        let images = Arc::new(r.render(&src, req.time, &req.view));
        let slow = t0.elapsed() > Duration::from_micros(3500);
        {
            let mut st = sh.st.lock();
            st.images = images;
            st.done = id;
            sh.ready.notify_all();
        }
        sh.busy.store(slow, Relaxed);
        if slow {
            wake();
        }
        // Use the pause to draw the next line in advance.
        if let Some(d) = ahead {
            let at = req.time.map(|t| t + d + 1e-4);
            if (prepared.0, prepared.1) != (session, at[0]) && sh.st.lock().next.is_none() {
                prepared = (session, at[0]);
                let src = sources(&req.session.subs.lock(), at);
                r.prepare(&src, at, &req.view);
            }
        }
    }
}
