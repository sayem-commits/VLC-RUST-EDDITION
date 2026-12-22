//! Bounded hand-over between the demuxer, the decoders and the display.

use crate::ff::{Bursts, Decoder, Frame, Packet, sys};
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;

use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct Flush {
    pub serial: u64,
    /// Identifies the audio written after this point.
    pub epoch: u64,
    pub target: f64,
    pub precise: bool,
}

pub struct Opened {
    pub dec: Decoder,
    pub time_base: sys::AVRational,
    pub fps: f64,
    /// Set if the sound is to be passed on without being decoded.
    pub bursts: Option<Bursts>,
}

pub enum Item {
    Open(Box<Opened>),
    Flush(Flush),
    /// Packet and its decode time in seconds.
    Packet(Packet, f64),
    Eof,
    Close,
}

#[derive(Default)]
struct Inner {
    items: VecDeque<Item>,
    bytes: usize,
    packets: usize,
}

#[derive(Default)]
pub struct Queue {
    q: Mutex<Inner>,
    cv: Condvar,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Fill {
    pub bytes: usize,
    pub packets: usize,
    pub secs: f64,
}

impl Queue {
    pub fn push(&self, i: Item) {
        let mut q = self.q.lock();
        if let Item::Packet(p, _) = &i {
            q.bytes += p.size();
            q.packets += 1;
        }
        q.items.push_back(i);
        self.cv.notify_one();
    }
    pub fn pop(&self, wait: Duration) -> Option<Item> {
        let mut q = self.q.lock();
        if q.items.is_empty() {
            self.cv.wait_for(&mut q, wait);
        }
        let i = q.items.pop_front()?;
        if let Item::Packet(p, _) = &i {
            q.bytes -= p.size();
            q.packets -= 1;
        }
        Some(i)
    }
    /// Drops queued packets but keeps decoders that are still to be delivered.
    pub fn clear(&self) {
        let mut q = self.q.lock();
        q.items.retain(|i| matches!(i, Item::Open(_) | Item::Close));
        q.bytes = 0;
        q.packets = 0;
    }
    pub fn wake(&self) {
        self.cv.notify_all();
    }
    pub fn fill(&self) -> Fill {
        let q = self.q.lock();
        let ts = |i: &Item| if let Item::Packet(_, t) = i { Some(*t) } else { None };
        let a = q.items.iter().find_map(ts);
        let b = q.items.iter().rev().find_map(ts);
        Fill { bytes: q.bytes, packets: q.packets, secs: a.zip(b).map_or(0.0, |(a, b)| (b - a).max(0.0)) }
    }
}

pub struct VideoFrame {
    pub frame: Frame,
    pub pts: f64,
    pub dur: f64,
    pub serial: u64,
}

#[derive(Default)]
pub struct FrameQueue {
    q: Mutex<VecDeque<VideoFrame>>,
    cv: Condvar,
}

pub struct Due {
    pub frame: Option<VideoFrame>,
    /// When the frame after it should appear.
    pub next: Option<f64>,
    pub skipped: usize,
}

impl FrameQueue {
    /// Waits for room for `f`. `retry` is asked every few milliseconds whether to go on waiting.
    pub fn push(&self, f: VideoFrame, max: usize, mut retry: impl FnMut(&mut VecDeque<VideoFrame>) -> bool) -> bool {
        let mut q = self.q.lock();
        while q.len() >= max {
            if !retry(&mut q) {
                return false;
            }
            if q.len() < max {
                break;
            }
            self.cv.wait_for(&mut q, Duration::from_millis(10));
        }
        if !retry(&mut q) {
            return false;
        }
        q.push_back(f);
        true
    }
    /// Takes the newest frame due at `now`. With `force` the first frame is taken even if early.
    /// `slack` keeps pictures from being repeated and dropped in turns when they arrive at the
    /// rate of the display: one is taken a little early, but another dropped only a little late.
    pub fn take(&self, serial: u64, now: f64, slack: f64, force: bool) -> Due {
        let mut q = self.q.lock();
        let before = q.len();
        q.retain(|f| f.serial == serial);
        let mut d = Due { frame: None, next: None, skipped: 0 };
        while let Some(f) = q.front() {
            let due = if d.frame.is_none() { now + slack } else { now - slack };
            if f.pts > due && !(force && d.frame.is_none()) {
                break;
            }
            d.skipped += d.frame.is_some() as usize;
            d.frame = q.pop_front();
        }
        d.next = q.front().map(|f| f.pts);
        if q.len() < before {
            self.cv.notify_all();
        }
        d
    }
    pub fn len(&self) -> usize {
        self.q.lock().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// When the first of the waiting pictures should appear.
    pub fn first(&self) -> Option<f64> {
        self.q.lock().front().map(|f| f.pts)
    }
    pub fn clear(&self) {
        self.q.lock().clear();
        self.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows video at `fps` on a display that refreshes `hz` times a second, whose frames start
    /// up to `jitter` seconds late. Returns how often a picture was repeated or dropped.
    fn play(fps: f64, hz: f64, jitter: f64, slack: f64) -> (usize, usize) {
        let q = FrameQueue::default();
        let (mut fed, mut seed, mut repeats, mut drops) = (0, 1u32, 0, 0);
        for n in 0..(hz * 60.0) as usize {
            while (fed as f64) < (n as f64 / hz + 0.5) * fps {
                q.push(VideoFrame { frame: Frame::new(), pts: fed as f64 / fps, dur: 1.0 / fps, serial: 1 }, 1000, |_| true);
                fed += 1;
            }
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let now = n as f64 / hz + (seed >> 8) as f64 / (1 << 24) as f64 * jitter;
            let d = q.take(1, now + 0.5 / hz, slack, false);
            repeats += d.frame.is_none() as usize;
            drops += d.skipped;
        }
        (repeats, drops)
    }

    #[test]
    fn pictures_at_the_rate_of_the_display_come_evenly() {
        // The rates drift past each other once in about 17 seconds; each time may cost one picture.
        for (fps, hz) in [(60.0, 59.94), (59.94, 60.0), (60.0, 60.0), (120.0, 119.88)] {
            let (repeats, drops) = play(fps, hz, 0.002, 0.2 / hz);
            assert!(repeats + drops <= 9, "{fps} on {hz}: {repeats} repeated, {drops} dropped");
        }
        // Without slack it stutters.
        let (r, d) = play(60.0, 59.94, 0.002, 0.0);
        assert!(r + d > 50, "{r} {d}");
    }
}
