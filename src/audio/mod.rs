//! Audio output: a lock-free ring buffer feeding a real-time callback, and the clock derived
//! from what is actually being heard.

pub mod dsp;
pub mod stretch;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use dsp::{Chain, DspParams};
use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use parking_lot::Mutex;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use stretch::{Stretcher, VarRate};

/// Length of the fades around pauses, seeks and speed switches.
const FADE_SECS: f32 = 0.008;
/// How much audio must be waiting before playback starts or resumes.
const PREFILL_SECS: f64 = 0.05;

fn now_ns() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

// ---------------------------------------------------------------- shared state

struct Ring {
    buf: Box<[UnsafeCell<f32>]>,
    frames: u64,
}
// One writer (the decoder thread) and one reader (the callback); the indices in `Sink` order access.
unsafe impl Sync for Ring {}
unsafe impl Send for Ring {}

#[derive(Clone, Copy, Debug)]
struct Mark {
    frame: u64,
    media: f64,
    session: u64,
}

/// Last few thousand samples as heard, for visualisations.
pub struct Scope {
    data: Box<[AtomicU32]>,
    pos: AtomicUsize,
}

pub const SCOPE_LEN: usize = 16384;

impl Scope {
    fn new() -> Self {
        Scope { data: (0..SCOPE_LEN * 2).map(|_| AtomicU32::new(0)).collect(), pos: AtomicUsize::new(0) }
    }
    /// The newest `n` stereo samples, ending `behind` frames before the write position.
    pub fn latest(&self, n: usize, behind: usize) -> Vec<[f32; 2]> {
        let n = n.min(SCOPE_LEN / 2);
        let end = self.pos.load(Relaxed).wrapping_sub(behind.min(SCOPE_LEN / 2 - 1));
        (0..n)
            .map(|i| {
                let p = end.wrapping_sub(n - i) % SCOPE_LEN * 2;
                [f32::from_bits(self.data[p].load(Relaxed)), f32::from_bits(self.data[p + 1].load(Relaxed))]
            })
            .collect()
    }
}

/// One opened output stream. The decoder writes to it; the audio callback reads from it.
pub struct Sink {
    pub rate: u32,
    pub channels: usize,
    pub device: String,
    /// False when no usable sound device exists and time is only simulated.
    pub audible: bool,
    ring: Ring,
    owner: Mutex<u64>,
    write: AtomicU64,
    read: AtomicU64,
    flush_to: AtomicU64,
    /// End of the programme in input frames; `u64::MAX` while more is expected.
    eos: AtomicU64,
    paused: AtomicBool,
    speed: AtomicU64,
    ratio: AtomicU64,
    params: Mutex<DspParams>,
    marks: Mutex<VecDeque<Mark>>,
    // Clock published by the callback (sequence lock).
    seq: AtomicU64,
    pos0: AtomicU64,
    step: AtomicU64,
    heard_at: AtomicU64,
    smooth: Mutex<Option<(u64, f64, u64)>>,
    pub underruns: AtomicU64,
    pub scope: Scope,
    latency_us: AtomicU64,
    dead: AtomicBool,
}

impl Sink {
    pub fn new(rate: u32, channels: usize, device: String, audible: bool) -> Arc<Sink> {
        let frames = (rate as u64 / 2).next_power_of_two();
        Arc::new(Sink {
            rate,
            channels,
            device,
            audible,
            ring: Ring { buf: (0..frames as usize * channels).map(|_| UnsafeCell::new(0.0)).collect(), frames },
            owner: Mutex::new(0),
            write: AtomicU64::new(0),
            read: AtomicU64::new(0),
            flush_to: AtomicU64::new(0),
            eos: AtomicU64::new(u64::MAX),
            paused: AtomicBool::new(false),
            speed: AtomicU64::new(1f64.to_bits()),
            ratio: AtomicU64::new(1f64.to_bits()),
            params: Mutex::new(DspParams::default()),
            marks: Mutex::default(),
            seq: AtomicU64::new(0),
            pos0: AtomicU64::new(0),
            step: AtomicU64::new(0),
            heard_at: AtomicU64::new(0),
            smooth: Mutex::new(None),
            underruns: AtomicU64::new(0),
            scope: Scope::new(),
            latency_us: AtomicU64::new(0),
            dead: AtomicBool::new(false),
        })
    }

    pub fn is_dead(&self) -> bool {
        self.dead.load(Relaxed)
    }
    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Release);
    }
    /// `speed` is the tempo; `semitones` shifts the pitch. Without `keep_pitch` the pitch follows the tempo.
    pub fn set_speed(&self, speed: f64, semitones: f32, keep_pitch: bool) {
        let r = 2f64.powf(semitones as f64 / 12.0) * if keep_pitch { 1.0 } else { speed };
        self.speed.store(speed.to_bits(), Relaxed);
        self.ratio.store(r.to_bits(), Relaxed);
    }
    pub fn set_params(&self, p: DspParams) {
        *self.params.lock() = p;
    }
    /// Takes over writing. Whoever wrote before is refused from now on.
    pub fn claim(self: &Arc<Self>) -> Writer {
        self.claim_if(|| true).unwrap()
    }
    /// Takes over writing if `ok` still holds once nobody else can. Without this, a session that
    /// was just stopped could take the device away from the one that replaced it.
    pub fn claim_if(self: &Arc<Self>, ok: impl FnOnce() -> bool) -> Option<Writer> {
        let mut o = self.owner.lock();
        if !ok() {
            return None;
        }
        *o += 1;
        Some(Writer { sink: self.clone(), token: *o })
    }
    pub fn buffered(&self) -> f64 {
        let r = self.read.load(Acquire).max(self.flush_to.load(Acquire));
        self.write.load(Acquire).saturating_sub(r) as f64 / self.rate as f64
    }
    /// True once everything that was written has been heard to the last sample.
    pub fn drained(&self) -> bool {
        let w = self.write.load(Acquire);
        self.read.load(Acquire) >= w && self.heard().is_none_or(|h| h.0 >= w as f64)
    }
    pub fn latency(&self) -> f64 {
        self.latency_us.load(Relaxed) as f64 / 1e6
    }

    fn publish(&self, pos0: f64, step: f64, heard_at: u64) {
        self.seq.fetch_add(1, AcqRel);
        self.pos0.store(pos0.to_bits(), Relaxed);
        self.step.store(step.to_bits(), Relaxed);
        self.heard_at.store(heard_at, Relaxed);
        self.seq.fetch_add(1, Release);
    }

    /// Input position being heard right now, and how fast it moves.
    fn heard(&self) -> Option<(f64, f64)> {
        for _ in 0..64 {
            let s = self.seq.load(Acquire);
            if s == 0 {
                return None;
            }
            if s % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let (p, st, at) = (self.pos0.load(Relaxed), self.step.load(Relaxed), self.heard_at.load(Relaxed));
            std::sync::atomic::fence(Acquire);
            if self.seq.load(Relaxed) != s {
                continue;
            }
            let (p, st) = (f64::from_bits(p), f64::from_bits(st));
            // Never run further ahead than a stalled device could justify.
            let dt = ((now_ns() as i64 - at as i64) as f64 / 1e9).min(0.5);
            return Some((p + dt * st * self.rate as f64, st));
        }
        None
    }

    /// The session and media time being heard. `None` until sound from after the last flush is audible.
    pub fn position(&self) -> Option<(u64, f64)> {
        let (raw, step) = self.heard()?;
        let now = now_ns();
        let pos = {
            // Smooth out jitter in callback timing without adding lag.
            let mut s = self.smooth.lock();
            let p = match *s {
                // Standing still: stay there, instead of creeping towards the exact value.
                Some((_, p, _)) if step == 0.0 && (raw - p).abs() < 0.03 * self.rate as f64 => p,
                Some((t, p, st)) if st == step.to_bits() && now.saturating_sub(t) < 500_000_000 => {
                    let dt = (now - t) as f64 / 1e9;
                    let pred = p + dt * step * self.rate as f64;
                    let err = raw - pred;
                    if err.abs() > 0.04 * self.rate as f64 { raw } else { pred + err * (dt * 4.0).min(1.0) }
                }
                _ => raw,
            };
            *s = Some((now, p, step.to_bits()));
            p
        };
        if pos + 1.0 < self.flush_to.load(Acquire) as f64 {
            return None;
        }
        let mut m = self.marks.lock();
        while m.len() > 1 && m[1].frame as f64 <= pos {
            m.pop_front();
        }
        let f = m.front()?;
        (pos + 1.0 >= f.frame as f64).then(|| (f.session, f.media + (pos - f.frame as f64) / self.rate as f64))
    }
}

/// The right to write to a sink. Only the latest claim is honoured, so the ring always has
/// exactly one writer.
pub struct Writer {
    pub sink: Arc<Sink>,
    token: u64,
}

impl Writer {
    fn own<R>(&self, f: impl FnOnce(&Sink) -> R) -> Option<R> {
        let o = self.sink.owner.lock();
        (*o == self.token).then(|| f(&self.sink))
    }
    pub fn is_owner(&self) -> bool {
        *self.sink.owner.lock() == self.token
    }
    /// Drops everything written so far; what was playing fades out.
    pub fn flush(&self) {
        self.own(|s| {
            s.eos.store(u64::MAX, Release);
            s.marks.lock().clear();
            s.flush_to.store(s.write.load(Relaxed), Release);
            *s.smooth.lock() = None;
        });
    }
    /// The next frame written belongs to time `media` of `session`.
    pub fn mark(&self, session: u64, media: f64) {
        self.own(|s| {
            s.eos.store(u64::MAX, Release);
            s.marks.lock().push_back(Mark { frame: s.write.load(Relaxed), media, session });
        });
    }
    /// Declares that nothing follows. Time keeps running past the end.
    pub fn end(&self) {
        self.own(|s| s.eos.store(s.write.load(Relaxed), Release));
    }
    /// Writes interleaved frames, waiting for room. Returns false if `cancel` said to stop.
    pub fn write(&self, data: &[f32], cancel: &dyn Fn() -> bool) -> bool {
        let ch = self.sink.channels;
        let mut rest = data;
        while !rest.is_empty() {
            if cancel() {
                return false;
            }
            let Some(n) = self.own(|s| {
                let w = s.write.load(Relaxed);
                let r = s.read.load(Acquire);
                let speed = f64::from_bits(s.speed.load(Relaxed));
                // Keep the buffer short at normal speed so that track switches feel instant.
                let limit = ((0.3 * speed.max(1.0) * s.rate as f64) as u64).min(s.ring.frames);
                let n = limit.saturating_sub(w - r).min((rest.len() / ch) as u64) as usize;
                let mask = s.ring.frames - 1;
                for (i, f) in rest[..n * ch].chunks_exact(ch).enumerate() {
                    let p = ((w + i as u64) & mask) as usize * ch;
                    for (c, v) in f.iter().enumerate() {
                        unsafe { *s.ring.buf[p + c].get() = *v };
                    }
                }
                s.write.store(w + n as u64, Release);
                n
            }) else {
                return false;
            };
            if n == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            rest = &rest[n * ch..];
        }
        true
    }
}

// ---------------------------------------------------------------- real-time renderer

#[derive(PartialEq, Clone, Copy, Debug)]
enum Mode {
    Direct,
    Tempo,
    Pitch,
}

/// Produces the final output. Runs in the audio callback.
pub struct Renderer {
    sink: Arc<Sink>,
    chain: Chain,
    params: DspParams,
    stretch: Stretcher,
    vari: VarRate,
    mode: Mode,
    fifo: Vec<f32>,
    fifo_at: usize,
    scratch: Vec<f32>,
    tmp: Vec<f32>,
    env: f32,
    starved: bool,
    /// Counts an interruption as a fault only if sound was running.
    running: bool,
    /// Frames of silence played past the end of the programme.
    past_end: f64,
    last: [f32; dsp::MAX_CH],
}

impl Renderer {
    pub fn new(sink: Arc<Sink>) -> Self {
        let (rate, ch) = (sink.rate, sink.channels);
        let params = *sink.params.lock();
        let mut stretch = Stretcher::new(rate, ch);
        stretch.reserve(65536);
        let mut chain = Chain::new(rate, ch);
        chain.snap_gain(params.gain);
        Renderer {
            chain,
            params,
            stretch,
            vari: VarRate::new(ch),
            mode: Mode::Direct,
            fifo: Vec::with_capacity(65536 * ch),
            fifo_at: 0,
            scratch: Vec::with_capacity(65536 * ch),
            tmp: Vec::with_capacity(65536 * ch),
            env: 0.0,
            starved: true,
            running: false,
            past_end: 0.0,
            last: [0.0; dsp::MAX_CH],
            sink,
        }
    }

    fn available(&self) -> u64 {
        self.sink.write.load(Acquire) - self.sink.read.load(Relaxed)
    }

    /// Moves up to `n` frames from the ring to the end of `to`.
    fn take(sink: &Sink, n: usize, to: &mut Vec<f32>) -> usize {
        let (ch, r) = (sink.channels, sink.read.load(Relaxed));
        let n = ((sink.write.load(Acquire) - r) as usize).min(n);
        let mask = sink.ring.frames - 1;
        for i in 0..n as u64 {
            let p = ((r + i) & mask) as usize * ch;
            for c in 0..ch {
                to.push(unsafe { *sink.ring.buf[p + c].get() });
            }
        }
        sink.read.store(r + n as u64, Release);
        n
    }

    fn reset_input(&mut self) {
        self.stretch.reset();
        self.vari.reset();
        self.fifo.clear();
        self.fifo_at = 0;
        self.mode = Mode::Direct;
        self.past_end = 0.0;
    }

    /// Input position of the next frame to be produced.
    fn input_pos(&self, step: f64) -> f64 {
        let queued = (self.fifo.len() - self.fifo_at) as f64 / self.sink.channels as f64;
        let held = match self.mode {
            Mode::Direct => queued,
            _ => queued * step + self.stretch.pending(),
        };
        self.sink.read.load(Relaxed) as f64 - held + self.past_end - self.chain.latency() as f64 * step
    }

    fn set_mode(&mut self, want: Mode) {
        match (self.mode, want) {
            (Mode::Direct, Mode::Tempo) => {
                // Let the stretcher continue exactly where direct playback stopped.
                self.tmp.clear();
                self.tmp.extend_from_slice(&self.fifo[self.fifo_at..]);
                let need = self.stretch.hop().saturating_sub(self.tmp.len() / self.sink.channels);
                if need > 0 && Self::take(&self.sink, need, &mut self.tmp) < need {
                    // Too little input to join smoothly: put it back in line and try again later.
                    std::mem::swap(&mut self.tmp, &mut self.fifo);
                    self.fifo_at = 0;
                    return;
                }
                self.fifo.clear();
                self.fifo_at = 0;
                self.stretch.engage(&self.tmp);
            }
            (Mode::Tempo, Mode::Direct) => {
                self.compact();
                self.stretch.disengage(&mut self.fifo);
            }
            (Mode::Pitch, _) | (_, Mode::Pitch) => {
                // Only reached at silence.
                self.stretch.reset();
                self.vari.reset();
                self.fifo.clear();
                self.fifo_at = 0;
            }
            _ => return,
        }
        self.mode = want;
    }

    fn compact(&mut self) {
        if self.fifo_at > 0 {
            self.fifo.drain(..self.fifo_at);
            self.fifo_at = 0;
        }
    }

    /// Appends up to `n` frames of programme to `scratch`; returns how many.
    fn produce(&mut self, n: usize, tempo: f64, ratio: f64) -> usize {
        let ch = self.sink.channels;
        if self.mode == Mode::Direct {
            let q = ((self.fifo.len() - self.fifo_at) / ch).min(n);
            self.scratch.extend_from_slice(&self.fifo[self.fifo_at..self.fifo_at + q * ch]);
            self.fifo_at += q * ch;
            if self.fifo_at == self.fifo.len() {
                self.fifo.clear();
                self.fifo_at = 0;
            }
            return q + Self::take(&self.sink, n - q, &mut self.scratch);
        }
        self.stretch.set_speed(tempo);
        self.vari.set_ratio(ratio);
        while (self.fifo.len() - self.fifo_at) / ch < n {
            self.tmp.clear();
            if Self::take(&self.sink, 256, &mut self.tmp) == 0 {
                break;
            }
            self.compact();
            self.stretch.push(&self.tmp);
            if self.mode == Mode::Pitch {
                self.tmp.clear();
                self.stretch.pull(&mut self.tmp);
                self.vari.process(&self.tmp, &mut self.fifo);
            } else {
                self.stretch.pull(&mut self.fifo);
            }
        }
        let q = ((self.fifo.len() - self.fifo_at) / ch).min(n);
        self.scratch.extend_from_slice(&self.fifo[self.fifo_at..self.fifo_at + q * ch]);
        self.fifo_at += q * ch;
        q
    }

    /// Fills `out`; its first frame will be heard `latency` seconds from now.
    pub fn render(&mut self, out: &mut [f32], latency: f64) {
        let t0 = now_ns();
        let ch = self.sink.channels;
        let rate = self.sink.rate as f64;
        let total = out.len() / ch;
        if let Some(p) = self.sink.params.try_lock() {
            self.params = *p;
        }
        let speed = f64::from_bits(self.sink.speed.load(Relaxed)).max(0.05);
        let ratio = f64::from_bits(self.sink.ratio.load(Relaxed));
        let tempo = speed / ratio;
        let want = if (ratio - 1.0).abs() > 1e-6 {
            Mode::Pitch
        } else if (tempo - 1.0).abs() > 1e-6 {
            Mode::Tempo
        } else {
            Mode::Direct
        };
        let fade = 1.0 / (FADE_SECS * rate as f32);
        let prefill = ((PREFILL_SECS * rate * speed.max(1.0)) as u64).min(self.sink.ring.frames / 2);

        let mut done = 0;
        let mut pos0 = None;
        let mut moving = 0usize;
        self.scratch.clear();
        while done < total {
            let flush = self.sink.flush_to.load(Acquire);
            let flushing = self.sink.read.load(Relaxed) < flush;
            let eos = self.sink.eos.load(Acquire);
            let ended = eos != u64::MAX && self.sink.read.load(Relaxed) >= eos && !flushing;
            if eos == u64::MAX && self.past_end != 0.0 {
                // Another programme follows directly; its marks count from the real position.
                self.past_end = 0.0;
                pos0 = None;
            }
            let switching = self.mode != want && (self.mode == Mode::Pitch || want == Mode::Pitch);
            let hold = flushing || switching || self.sink.paused.load(Acquire);
            if self.env <= 0.0 {
                if flushing {
                    self.sink.read.store(flush, Release);
                    self.reset_input();
                    self.starved = true;
                    self.running = false;
                    pos0 = None;
                    continue;
                }
                if switching {
                    self.set_mode(want);
                    continue;
                }
                if self.starved && (self.available() >= prefill || eos != u64::MAX) {
                    self.starved = false;
                }
                if hold || self.starved {
                    // Silence; effects keep ringing out below.
                    self.scratch.resize(total * ch, 0.0);
                    break;
                }
            }
            if !hold && self.mode != want {
                self.set_mode(want);
            }
            let goal = if hold || self.starved { 0.0 } else { 1.0 };
            let n = if self.env != goal { (((goal - self.env).abs() / fade).ceil() as usize).clamp(1, total - done) } else { total - done };
            if pos0.is_none() {
                pos0 = Some((self.input_pos(speed), done));
            }
            let at = self.scratch.len();
            let mut got = if self.starved { 0 } else { self.produce(n, tempo, ratio) };
            if got < n && (ended || (eos != u64::MAX && self.available() == 0)) && !self.starved {
                // Past the end: silence that still counts as time.
                self.scratch.resize(at + n * ch, 0.0);
                self.past_end += (n - got) as f64 * speed;
                got = n;
            }
            moving += got;
            if got > 0 {
                self.running = true;
                for f in self.scratch[at..].chunks_exact_mut(ch) {
                    self.env = if goal > self.env { (self.env + fade).min(goal) } else { (self.env - fade).max(goal) };
                    let e = self.env * self.env * (3.0 - 2.0 * self.env);
                    if e < 1.0 {
                        f.iter_mut().for_each(|x| *x *= e);
                    }
                }
                let l = self.scratch.len() - ch;
                self.last[..ch].copy_from_slice(&self.scratch[l..]);
                done += got;
            }
            if got < n {
                // Ran dry: let the last value decay instead of cutting off.
                if self.running {
                    self.sink.underruns.fetch_add(1, Relaxed);
                    self.running = false;
                }
                self.starved = true;
                self.env = 0.0;
                while done < total {
                    for c in 0..ch {
                        self.scratch.push(self.last[c]);
                        self.last[c] *= 0.985;
                    }
                    done += 1;
                }
            }
        }
        self.last.iter_mut().for_each(|x| if x.abs() < 1e-6 { *x = 0.0 });
        out.copy_from_slice(&self.scratch[..total * ch]);
        let scope = &self.sink.scope;
        let mut p = scope.pos.load(Relaxed);
        self.chain.process(&self.params, out, |l, r| {
            let i = p % SCOPE_LEN * 2;
            scope.data[i].store(l.to_bits(), Relaxed);
            scope.data[i + 1].store(r.to_bits(), Relaxed);
            p = p.wrapping_add(1);
        });
        scope.pos.store(p, Relaxed);
        self.sink.latency_us.store((latency * 1e6) as u64, Relaxed);
        let (pos, first) = pos0.unwrap_or_else(|| (self.input_pos(speed), 0));
        let step = if moving > 0 { speed } else { 0.0 };
        self.sink.publish(pos, step, t0 + ((latency + first as f64 / rate) * 1e9) as u64);
    }
}

// ---------------------------------------------------------------- devices

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub channels: u16,
}

/// Output devices as offered to the user. May take a while on some systems.
pub fn devices() -> Vec<DeviceInfo> {
    quiet_alsa();
    let mut out: Vec<DeviceInfo> = vec![];
    let host = cpal::default_host();
    let Ok(list) = host.output_devices() else { return out };
    for d in list {
        let Ok(id) = d.id() else { continue };
        let raw = id.id().to_string();
        // ALSA lists dozens of aliases for the same card; keep those that make sense to pick.
        if cfg!(target_os = "linux") && !["default", "pipewire", "pulse", "jack", "hw:", "plughw:", "hdmi:", "surround51:", "surround71:", "iec958:", "front:"].iter().any(|p| raw.starts_with(p)) {
            continue;
        }
        let name = d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| raw.clone());
        let channels = d.default_output_config().map(|c| c.channels()).unwrap_or(2);
        let name = if out.iter().any(|o| o.name == name) { format!("{name} ({raw})") } else { name };
        out.push(DeviceInfo { id: raw, name, channels });
    }
    out
}

/// alsa-lib prints to stderr while devices are probed; that is noise for the user.
fn quiet_alsa() {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::{c_char, c_int};
        type Handler = unsafe extern "C" fn(*const c_char, c_int, *const c_char, c_int, *const c_char);
        unsafe extern "C" fn ignore(_: *const c_char, _: c_int, _: *const c_char, _: c_int, _: *const c_char) {}
        unsafe extern "C" {
            fn snd_lib_error_set_handler(h: Option<Handler>) -> c_int;
        }
        unsafe { snd_lib_error_set_handler(Some(ignore)) };
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// `None` follows the system default.
    pub device: Option<String>,
    pub source_rate: u32,
    pub source_channels: usize,
    /// 0 uses the device's own rate.
    pub rate: u32,
    /// Run the device at the rate of the source when it can.
    pub match_source: bool,
    /// 0 follows the device.
    pub channels: usize,
}

enum Cmd {
    Open(Request, Sender<Arc<Sink>>),
    Idle(bool),
    Close(Option<Sender<()>>),
}

/// Owns the device from its own thread, so that slow drivers never stall the interface.
pub struct Output {
    tx: Sender<Cmd>,
}

impl Default for Output {
    fn default() -> Self {
        Self::new()
    }
}

impl Output {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        std::thread::Builder::new().name("audio-device".into()).spawn(move || device_thread(rx)).expect("cannot start a thread");
        Output { tx }
    }
    /// Opens a stream suited to the source, replacing the previous one.
    /// If no device works, the returned sink plays silently in real time.
    pub fn open(&self, r: Request) -> Arc<Sink> {
        let (tx, rx) = channel();
        let fallback = (r.source_rate.max(8000), 2);
        if self.tx.send(Cmd::Open(r, tx)).is_ok()
            && let Ok(s) = rx.recv()
        {
            return s;
        }
        Sink::new(fallback.0, fallback.1, String::new(), false)
    }
    /// Stops the device while paused for long, and starts it again.
    pub fn idle(&self, on: bool) {
        let _ = self.tx.send(Cmd::Idle(on));
    }
    pub fn close(&self) {
        let _ = self.tx.send(Cmd::Close(None));
    }
    /// Closes the device and waits for it, but never hangs on a broken driver.
    pub fn close_now(&self) {
        let (tx, rx) = channel();
        if self.tx.send(Cmd::Close(Some(tx))).is_ok() {
            let _ = rx.recv_timeout(Duration::from_millis(800));
        }
    }
}

enum Running {
    Device(cpal::Stream),
    Null(Arc<AtomicBool>, Option<JoinHandle<()>>),
}
impl Running {
    fn stop(self) {
        if let Running::Null(q, t) = self {
            q.store(true, Relaxed);
            let _ = t.map(|t| t.join());
        }
    }
}

fn device_thread(rx: Receiver<Cmd>) {
    let mut cur: Option<Running> = None;
    while let Ok(c) = rx.recv() {
        match c {
            Cmd::Open(req, reply) => {
                if let Some(r) = cur.take() {
                    r.stop();
                }
                let (sink, r) = match open_device(&req) {
                    Ok(v) => v,
                    Err(e) => {
                        log::warn!("no sound output: {e}");
                        open_null(req.source_rate, 2)
                    }
                };
                cur = Some(r);
                let _ = reply.send(sink);
            }
            Cmd::Idle(on) => {
                if let Some(Running::Device(s)) = &cur {
                    let r = if on { s.pause() } else { s.play() };
                    if let Err(e) = r {
                        log::debug!("audio idle({on}): {e}");
                    }
                }
            }
            Cmd::Close(reply) => {
                if let Some(r) = cur.take() {
                    r.stop();
                }
                if let Some(t) = reply {
                    let _ = t.send(());
                }
            }
        }
    }
    if let Some(r) = cur {
        r.stop();
    }
}

/// Runs a renderer in real time without a device. The samples go to `out`, if given.
fn run_clocked(sink: Arc<Sink>, mut out: Option<WavFile>) -> Running {
    let quit = Arc::new(AtomicBool::new(false));
    let q = quit.clone();
    let t = std::thread::Builder::new().name("audio-null".into()).spawn(move || {
        let mut r = Renderer::new(sink.clone());
        let n = sink.rate as usize / 100;
        let mut buf = vec![0f32; n * sink.channels];
        let mut next = Instant::now();
        while !q.load(Relaxed) {
            r.render(&mut buf, 0.01);
            if let Some(f) = &mut out
                && let Err(e) = f.write(&buf)
            {
                log::warn!("cannot write the sound file: {e}");
                out = None;
            }
            next += Duration::from_millis(10);
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else if now - next > Duration::from_millis(200) {
                next = now;
            }
        }
    });
    Running::Null(quit, t.ok())
}

fn open_null(rate: u32, ch: usize) -> (Arc<Sink>, Running) {
    let sink = Sink::new(rate.max(8000), ch, "No sound output".into(), false);
    (sink.clone(), run_clocked(sink, None))
}

/// Prefix of device names that write the sound to a WAV file instead of playing it.
pub const FILE_DEVICE: &str = "file:";

fn open_file(req: &Request, path: &str) -> std::io::Result<(Arc<Sink>, Running)> {
    let rate = if req.rate != 0 { req.rate } else { req.source_rate.max(8000) };
    let ch = if req.channels != 0 { req.channels.min(dsp::MAX_CH) } else { req.source_channels.clamp(1, dsp::MAX_CH) };
    let out = WavFile::create(path, rate, ch)?;
    let sink = Sink::new(rate, ch, format!("File {path}"), true);
    Ok((sink.clone(), run_clocked(sink, Some(out))))
}

/// 32-bit float WAV.
struct WavFile {
    f: std::io::BufWriter<std::fs::File>,
    bytes: u32,
}

impl WavFile {
    fn create(path: &str, rate: u32, ch: usize) -> std::io::Result<WavFile> {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
        let block = ch as u32 * 4;
        f.write_all(b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x03\0")?;
        f.write_all(&(ch as u16).to_le_bytes())?;
        f.write_all(&rate.to_le_bytes())?;
        f.write_all(&(rate * block).to_le_bytes())?;
        f.write_all(&(block as u16).to_le_bytes())?;
        f.write_all(b"\x20\0data\xff\xff\xff\xff")?;
        Ok(WavFile { f, bytes: 0 })
    }
    fn write(&mut self, x: &[f32]) -> std::io::Result<()> {
        use std::io::Write;
        for v in x {
            self.f.write_all(&v.to_le_bytes())?;
        }
        self.bytes = self.bytes.saturating_add(x.len() as u32 * 4);
        Ok(())
    }
}

impl Drop for WavFile {
    fn drop(&mut self) {
        use std::io::{Seek, SeekFrom, Write};
        for (at, v) in [(4, self.bytes.saturating_add(36)), (40, self.bytes)] {
            let _ = self.f.seek(SeekFrom::Start(at)).and_then(|_| self.f.write_all(&v.to_le_bytes()));
        }
        let _ = self.f.flush();
    }
}

type AnyError = Box<dyn std::error::Error + Send + Sync>;

fn open_device(req: &Request) -> Result<(Arc<Sink>, Running), AnyError> {
    if let Some(p) = req.device.as_deref().and_then(|d| d.strip_prefix(FILE_DEVICE)) {
        return Ok(open_file(req, p)?);
    }
    quiet_alsa();
    let host = cpal::default_host();
    let mut dev = None;
    if let Some(id) = &req.device {
        dev = host.output_devices()?.find(|d| d.id().is_ok_and(|i| i.id() == id));
        if dev.is_none() {
            log::warn!("audio device {id} is gone, using the default one");
        }
    }
    let dev = dev.or_else(|| host.default_output_device()).ok_or("no output device")?;
    let name = dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "Default".into());
    let def = dev.default_output_config()?;
    let ranges: Vec<_> = dev.supported_output_configs().map(|c| c.collect()).unwrap_or_default();
    let offers = |ch: u16, rate: u32| ranges.iter().any(|r| r.channels() == ch && r.min_sample_rate() <= rate && rate <= r.max_sample_rate());

    let auto_ch = def.channels().clamp(1, dsp::MAX_CH as u16);
    let mut plans = vec![];
    let want_ch = if req.channels == 0 { auto_ch } else { req.channels.min(dsp::MAX_CH) as u16 };
    let want_rate = if req.rate != 0 {
        req.rate
    } else if req.match_source && offers(want_ch, req.source_rate) {
        req.source_rate
    } else {
        def.sample_rate()
    };
    plans.push((want_ch, want_rate));
    plans.push((want_ch, def.sample_rate()));
    plans.push((auto_ch, def.sample_rate()));
    plans.push((2, 48000));
    plans.dedup();

    let mut last: AnyError = "no usable format".into();
    for (ch, rate) in plans {
        // The most precise format the device takes at this rate and layout.
        let mut fmts: Vec<cpal::SampleFormat> = ranges
            .iter()
            .filter(|r| r.channels() == ch && r.min_sample_rate() <= rate && rate <= r.max_sample_rate())
            .map(|r| r.sample_format())
            .collect();
        fmts.sort_by_key(|f| match f {
            cpal::SampleFormat::F32 => 0,
            cpal::SampleFormat::I32 => 1,
            cpal::SampleFormat::I24 => 2,
            cpal::SampleFormat::F64 => 3,
            cpal::SampleFormat::I16 => 4,
            cpal::SampleFormat::U16 => 5,
            cpal::SampleFormat::U8 => 6,
            _ => 9,
        });
        fmts.dedup();
        if fmts.is_empty() {
            fmts.push(def.sample_format());
        }
        // A roomier buffer than the default on Linux, where the callback has no real-time priority.
        let sizes: &[cpal::BufferSize] =
            if cfg!(target_os = "linux") { &[cpal::BufferSize::Fixed(2048), cpal::BufferSize::Default] } else { &[cpal::BufferSize::Default] };
        for f in fmts {
            for size in sizes {
                let cfg = cpal::StreamConfig { channels: ch, sample_rate: rate, buffer_size: *size };
                let sink = Sink::new(rate, ch as usize, name.clone(), true);
                match build(&dev, cfg, f, &sink).and_then(|s| {
                    s.play()?;
                    Ok(s)
                }) {
                    Ok(s) => {
                        log::info!("audio: {name}, {rate} Hz, {ch} channels, {f:?}");
                        return Ok((sink, Running::Device(s)));
                    }
                    Err(e) => last = e.into(),
                }
            }
        }
    }
    Err(last)
}

fn build(dev: &cpal::Device, cfg: cpal::StreamConfig, f: cpal::SampleFormat, sink: &Arc<Sink>) -> Result<cpal::Stream, cpal::Error> {
    use cpal::SampleFormat as F;
    match f {
        F::F32 => build_as::<f32>(dev, cfg, sink, |x, _| x),
        F::F64 => build_as::<f64>(dev, cfg, sink, |x, _| x as f64),
        F::I32 => build_as::<i32>(dev, cfg, sink, |x, _| (x as f64 * 2147483647.0) as i32),
        F::I24 => build_as::<cpal::I24>(dev, cfg, sink, |x, _| cpal::I24::new((x as f64 * 8388607.0).round() as i32).unwrap_or(cpal::I24::new(0).unwrap())),
        F::I16 => build_as::<i16>(dev, cfg, sink, |x, d| (x * 32767.0 + d).round().clamp(-32768.0, 32767.0) as i16),
        F::U16 => build_as::<u16>(dev, cfg, sink, |x, d| (x * 32767.0 + 32768.0 + d).round().clamp(0.0, 65535.0) as u16),
        F::U8 => build_as::<u8>(dev, cfg, sink, |x, d| (x * 127.0 + 128.0 + d).round().clamp(0.0, 255.0) as u8),
        _ => Err(cpal::Error::new(cpal::ErrorKind::UnsupportedConfig)),
    }
}

/// ALSA orders surround channels differently from FFmpeg.
fn device_order(ch: usize) -> [usize; dsp::MAX_CH] {
    if cfg!(target_os = "linux") && ch >= 6 { [0, 1, 4, 5, 2, 3, 6, 7] } else { [0, 1, 2, 3, 4, 5, 6, 7] }
}

fn build_as<T: cpal::SizedSample + Send + 'static>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    sink: &Arc<Sink>,
    conv: fn(f32, f32) -> T,
) -> Result<cpal::Stream, cpal::Error> {
    let mut r = Renderer::new(sink.clone());
    let mut buf = Vec::with_capacity(65536);
    let ch = cfg.channels as usize;
    let order = device_order(ch);
    let mut seed = 0x2545F491u32;
    // Triangular dither turns rounding error into a faint, steady hiss instead of distortion.
    let mut dither = move || {
        let mut n = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        n() - n()
    };
    let bad = sink.clone();
    dev.build_output_stream::<T, _, _>(
        cfg,
        move |out, info| {
            let t = info.timestamp();
            let lat = t.playback.duration_since(t.callback).as_secs_f64().min(2.0);
            buf.clear();
            buf.resize(out.len(), 0.0);
            r.render(&mut buf, lat);
            for (o, f) in out.chunks_exact_mut(ch).zip(buf.chunks_exact(ch)) {
                for (c, o) in o.iter_mut().enumerate() {
                    let x = f[order[c]];
                    // Digital silence stays silent.
                    *o = conv(x, if x == 0.0 { 0.0 } else { dither() });
                }
            }
        },
        move |e| match e.kind() {
            cpal::ErrorKind::Xrun => {
                bad.underruns.fetch_add(1, Relaxed);
            }
            cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied => {}
            k => {
                log::warn!("audio device: {e}");
                if matches!(k, cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::BackendError) {
                    bad.dead.store(true, Relaxed);
                }
            }
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, from: usize) -> Vec<f32> {
        (from..from + n).flat_map(|i| [(i as f32 * 0.03).sin() * 0.5; 2]).collect()
    }
    fn pump(r: &mut Renderer, frames: usize, out: &mut Vec<f32>) {
        let mut b = vec![0f32; 480 * 2];
        for _ in 0..frames / 480 {
            r.render(&mut b, 0.0);
            out.extend_from_slice(&b);
        }
    }
    fn biggest_step(v: &[f32]) -> f32 {
        v.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn plays_exactly_what_was_written() {
        let s = Sink::new(48000, 2, String::new(), false);
        let w = s.claim();
        w.mark(1, 10.0);
        let src = tone(9600, 0);
        assert!(w.write(&src, &|| false));
        let mut r = Renderer::new(s.clone());
        let mut out = vec![];
        pump(&mut r, 4800, &mut out);
        let d = r.chain.latency();
        // After the opening fade every sample is identical.
        let skip = (FADE_SECS * 48000.0) as usize + 2;
        for i in skip..4800 - d {
            assert_eq!(out[(i + d) * 2], src[i * 2], "frame {i}");
        }
        assert_eq!(s.underruns.load(Relaxed), 0);
    }

    #[test]
    fn pauses_seeks_and_speed_changes_never_click() {
        let s = Sink::new(48000, 2, String::new(), false);
        let w = s.claim();
        w.mark(1, 0.0);
        let mut r = Renderer::new(s.clone());
        let mut out = vec![];
        let mut at = 0;
        for i in 0..400 {
            while s.buffered() < 0.25 {
                w.write(&tone(480, at), &|| false);
                at += 480;
            }
            match i % 40 {
                5 => s.set_paused(true),
                8 => s.set_paused(false),
                12 => s.set_speed(1.5, 0.0, true),
                18 => s.set_speed(1.0, 0.0, true),
                22 => {
                    // A seek: the waveform restarts at another phase.
                    at += 77777;
                    w.flush();
                    w.mark(1, 0.0);
                }
                26 => s.set_speed(1.0, 3.0, true),
                32 => s.set_speed(1.0, 0.0, true),
                36 => s.set_speed(0.75, 0.0, true),
                39 => s.set_speed(1.0, 0.0, true),
                _ => {}
            }
            pump(&mut r, 480, &mut out);
        }
        let step = biggest_step(&out);
        // The tone itself moves by at most 0.015 per sample, a little more when shifted up.
        assert!(step < 0.03, "step {step}");
        assert_eq!(s.underruns.load(Relaxed), 0);
        assert!(out.iter().map(|x| x.abs()).fold(0.0, f32::max) > 0.45);
    }

    #[test]
    fn running_dry_decays_smoothly_and_recovers() {
        let s = Sink::new(48000, 2, String::new(), false);
        let w = s.claim();
        w.mark(1, 0.0);
        w.write(&tone(3000, 0), &|| false);
        let mut r = Renderer::new(s.clone());
        let mut out = vec![];
        pump(&mut r, 9600, &mut out);
        assert_eq!(s.underruns.load(Relaxed), 1);
        assert_eq!(out[out.len() - 1], 0.0);
        w.write(&tone(4800, 3000), &|| false);
        pump(&mut r, 2400, &mut out);
        assert!(biggest_step(&out) < 0.03, "{}", biggest_step(&out));
        assert!(out[out.len() - 960..].iter().any(|x| x.abs() > 0.4));
    }

    #[test]
    fn clock_follows_marks_and_runs_past_the_end() {
        let s = Sink::new(48000, 2, String::new(), false);
        let w = s.claim();
        assert!(s.position().is_none());
        w.mark(7, 100.0);
        w.write(&tone(4800, 0), &|| false);
        w.end();
        let mut r = Renderer::new(s.clone());
        let mut out = vec![];
        pump(&mut r, 2400, &mut out);
        let (id, t) = s.position().unwrap();
        assert_eq!(id, 7);
        assert!((t - 100.04).abs() < 0.02, "{t}");
        // 0.1 s of sound, then half a second of silence that still counts.
        pump(&mut r, 24000, &mut out);
        let t = s.position().unwrap().1;
        assert!((t - 100.54).abs() < 0.03, "{t}");
        w.flush();
        assert!(s.position().is_none());
    }

    #[test]
    fn a_new_writer_shuts_out_the_old_one() {
        let s = Sink::new(48000, 2, String::new(), false);
        let a = s.claim();
        a.mark(1, 0.0);
        assert!(a.write(&tone(100, 0), &|| false));
        let b = s.claim();
        assert!(!a.write(&tone(100, 0), &|| false));
        a.flush();
        a.end();
        assert_eq!(s.write.load(Relaxed), 100);
        assert_eq!(s.eos.load(Relaxed), u64::MAX);
        // Gapless: the next programme follows without a break.
        b.mark(2, 0.0);
        assert!(b.write(&tone(4800, 100), &|| false));
        let mut r = Renderer::new(s.clone());
        let mut out = vec![];
        pump(&mut r, 2400, &mut out);
        assert_eq!(s.position().unwrap().0, 2);
        assert!(biggest_step(&out) < 0.02);
    }

    #[test]
    fn double_speed_consumes_twice_the_input() {
        let s = Sink::new(48000, 2, String::new(), false);
        let w = s.claim();
        w.mark(1, 0.0);
        s.set_speed(2.0, 0.0, true);
        let mut r = Renderer::new(s.clone());
        let mut out = vec![];
        let mut at = 0;
        for _ in 0..100 {
            while s.buffered() < 0.2 {
                w.write(&tone(480, at), &|| false);
                at += 480;
            }
            pump(&mut r, 480, &mut out);
        }
        let used = s.read.load(Relaxed) as f64;
        assert!((used / 96000.0 - 1.0).abs() < 0.04, "{used}");
        let t = s.position().unwrap().1;
        assert!((t - 2.0).abs() < 0.06, "{t}");
    }
}
