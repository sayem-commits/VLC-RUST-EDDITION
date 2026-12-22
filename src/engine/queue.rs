//! Bounded hand-over between the demuxer, the decoders and the display.

use crate::ff::{Decoder, Frame, Packet, sys};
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
    pub fn take(&self, serial: u64, now: f64, force: bool) -> Due {
        let mut q = self.q.lock();
        let before = q.len();
        q.retain(|f| f.serial == serial);
        let mut d = Due { frame: None, next: None, skipped: 0 };
        while let Some(f) = q.front() {
            if f.pts > now && !(force && d.frame.is_none()) {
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
    pub fn clear(&self) {
        self.q.lock().clear();
        self.cv.notify_all();
    }
}
