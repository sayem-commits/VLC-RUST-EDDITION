//! Changes the tempo of audio without changing its pitch.
//!
//! Waveform-similarity overlap-add: each short block is taken from wherever, near its ideal
//! position, the input best continues what was just played. Joins fall on matching waveforms,
//! which avoids the warble of plain overlap-add.

pub struct Stretcher {
    ch: usize,
    win: usize,
    hop: usize,
    search: usize,
    window: Vec<f32>,
    input: Vec<f32>,
    mono: Vec<f32>,
    /// Input frames already dropped from the front of `input`.
    base: i64,
    /// Where the previously played block would naturally continue.
    target: i64,
    /// Ideal input position of the next block.
    ideal: f64,
    tail: Vec<f32>,
    speed: f64,
    started: bool,
}

impl Stretcher {
    pub fn new(rate: u32, ch: usize) -> Self {
        // 24 ms blocks suit music and speech alike; ±10 ms covers one period of 50 Hz.
        let hop = (rate as f64 * 0.012) as usize;
        let win = hop * 2;
        Stretcher {
            ch,
            win,
            hop,
            search: (rate as f64 * 0.020) as usize,
            window: (0..win).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * (i as f32 + 0.5) / win as f32).cos()).collect(),
            input: vec![],
            mono: vec![],
            base: 0,
            target: 0,
            ideal: 0.0,
            tail: vec![0.0; hop * ch],
            speed: 1.0,
            started: false,
        }
    }

    pub fn reset(&mut self) {
        self.input.clear();
        self.mono.clear();
        self.base = 0;
        self.target = 0;
        self.ideal = 0.0;
        self.tail.fill(0.0);
        self.started = false;
    }

    pub fn set_speed(&mut self, s: f64) {
        self.speed = s.clamp(0.05, 16.0);
    }

    /// Starts from `head` (at least one hop of input that has not been played yet) such that the
    /// output joins seamlessly onto audio that was passed through unprocessed.
    pub fn engage(&mut self, head: &[f32]) {
        self.reset();
        for i in 0..self.hop.min(head.len() / self.ch) {
            for c in 0..self.ch {
                self.tail[i * self.ch + c] = head[i * self.ch + c] * self.window[self.hop + i];
            }
        }
        self.started = true;
        self.push(head);
    }

    /// Input that would follow if processing stopped now; the counterpart of [`engage`].
    pub fn disengage(&mut self, out: &mut Vec<f32>) {
        let from = (self.target - self.base).max(0) as usize * self.ch;
        if from < self.input.len() {
            out.extend_from_slice(&self.input[from..]);
        }
        self.reset();
    }

    pub fn hop(&self) -> usize {
        self.hop
    }

    /// Reserves memory so that later calls do not allocate.
    pub fn reserve(&mut self, frames: usize) {
        self.input.reserve(frames * self.ch);
        self.mono.reserve(frames);
    }

    /// Input frames held back until more input arrives.
    pub fn pending(&self) -> f64 {
        ((self.base + self.mono.len() as i64) as f64 - self.ideal).max(0.0)
    }

    fn end(&self) -> i64 {
        self.base + self.mono.len() as i64
    }

    pub fn push(&mut self, x: &[f32]) {
        self.input.extend_from_slice(x);
        self.mono.extend(x.chunks_exact(self.ch).map(|f| f.iter().sum::<f32>()));
    }

    /// Produces as much output as the buffered input allows.
    pub fn pull(&mut self, out: &mut Vec<f32>) {
        let (win, hop, ch, half) = (self.win as i64, self.hop, self.ch, self.search as i64 / 2);
        loop {
            let centre = self.ideal.round() as i64;
            if centre + half + win > self.end() || self.target + win > self.end() {
                return;
            }
            let at = if !self.started {
                self.started = true;
                centre
            } else if (self.target - centre).abs() <= half {
                // Continuing exactly where we were is always the best join.
                self.target
            } else {
                self.best_match(centre - half, centre + half)
            };
            let at = at.max(self.base);
            let src = &self.input[(at - self.base) as usize * ch..][..self.win * ch];
            for i in 0..hop {
                for c in 0..ch {
                    out.push(self.tail[i * ch + c] + src[i * ch + c] * self.window[i]);
                    self.tail[i * ch + c] = src[(hop + i) * ch + c] * self.window[hop + i];
                }
            }
            self.target = at + hop as i64;
            self.ideal += hop as f64 * self.speed;
            // Keep the search range and the continuation; drop everything older.
            let keep = (self.target).min(self.ideal as i64 - half - 1).min(self.end()).max(self.base);
            let drop = (keep - self.base) as usize;
            if drop > 8192 {
                self.input.drain(..drop * ch);
                self.mono.drain(..drop);
                self.base = keep;
            }
        }
    }

    /// Emits what is left at the end of a stream.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let pad = vec![0.0; (self.win + self.search) * self.ch];
        let want = out.len() + ((self.pending() / self.speed) as usize) * self.ch;
        self.push(&pad);
        self.pull(out);
        out.truncate(want.max(self.ch).min(out.len()));
        self.reset();
    }

    fn best_match(&self, lo: i64, hi: i64) -> i64 {
        let lo = lo.max(self.base);
        let hi = hi.min(self.end() - self.win as i64);
        if lo >= hi {
            return lo.min(self.end() - self.win as i64).max(self.base);
        }
        // Judge by the first half-block: that is the part that overlaps what is playing.
        let t = &self.mono[(self.target - self.base) as usize..][..self.hop];
        let score = |p: i64, stride: usize| {
            let c = &self.mono[(p - self.base) as usize..][..self.hop];
            let (mut xy, mut yy) = (0f32, 1e-9f32);
            for (a, b) in t.iter().step_by(stride).zip(c.iter().step_by(stride)) {
                xy += a * b;
                yy += b * b;
            }
            xy / yy.sqrt()
        };
        let coarse = 4;
        let mut best = (f32::MIN, lo);
        let mut p = lo;
        while p <= hi {
            let s = score(p, 2);
            if s > best.0 {
                best = (s, p);
            }
            p += coarse;
        }
        let mut fine = (f32::MIN, best.1);
        for p in (best.1 - coarse).max(lo)..=(best.1 + coarse).min(hi) {
            let s = score(p, 1);
            if s > fine.0 {
                fine = (s, p);
            }
        }
        fine.1
    }
}

/// Plays audio at another rate by band-limited interpolation, moving pitch and tempo together.
pub struct VarRate {
    ch: usize,
    ratio: f64,
    table: Vec<f32>,
    hist: Vec<f32>,
    pos: f64,
}

const TAPS: usize = 32;
const PHASES: usize = 256;

impl VarRate {
    pub fn new(ch: usize) -> Self {
        let mut v = VarRate { ch, ratio: 0.0, table: vec![0.0; TAPS * (PHASES + 1)], hist: Vec::with_capacity(16384 * ch), pos: 0.0 };
        v.set_ratio(1.0);
        v.reset();
        v
    }
    pub fn reset(&mut self) {
        self.hist.clear();
        self.hist.resize((TAPS / 2 - 1) * self.ch, 0.0);
        self.pos = 0.0;
    }
    /// Input frames consumed per output frame.
    pub fn set_ratio(&mut self, r: f64) {
        if (r - self.ratio).abs() < 1e-9 {
            return;
        }
        self.ratio = r;
        let fc = 0.96 / r.max(1.0);
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row = &mut self.table[p * TAPS..(p + 1) * TAPS];
            let mut sum = 0.0;
            for (t, v) in row.iter_mut().enumerate() {
                let x = t as f64 - (TAPS / 2 - 1) as f64 - frac;
                let a = std::f64::consts::PI * x * fc;
                let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                let u = std::f64::consts::PI * x / (TAPS / 2) as f64;
                // Blackman–Harris: side lobes below −92 dB.
                let w = 0.35875 + 0.48829 * u.cos() + 0.14128 * (2.0 * u).cos() + 0.01168 * (3.0 * u).cos();
                *v = (sinc * w.max(0.0)) as f32;
                sum += *v;
            }
            row.iter_mut().for_each(|v| *v /= sum);
        }
    }
    pub fn process(&mut self, x: &[f32], out: &mut Vec<f32>) {
        let ch = self.ch;
        self.hist.extend_from_slice(x);
        let n = self.hist.len() / ch;
        while self.pos as usize + TAPS <= n {
            let i = self.pos as usize;
            let ph = (self.pos - i as f64) * PHASES as f64;
            let p = ph as usize;
            let a = (ph - p as f64) as f32;
            let (t0, t1) = (&self.table[p * TAPS..][..TAPS], &self.table[(p + 1) * TAPS..][..TAPS]);
            let h = &self.hist[i * ch..(i + TAPS) * ch];
            for c in 0..ch {
                let mut s = 0.0;
                for t in 0..TAPS {
                    s += h[t * ch + c] * (t0[t] + (t1[t] - t0[t]) * a);
                }
                out.push(s);
            }
            self.pos += self.ratio;
        }
        let d = (self.pos as usize).min(n);
        self.hist.drain(..d * ch);
        self.pos -= d as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stretch(rate: u32, speed: f64, x: &[f32]) -> Vec<f32> {
        let mut s = Stretcher::new(rate, 2);
        s.set_speed(speed);
        let mut out = vec![];
        for b in x.chunks(2 * 1024) {
            s.push(b);
            s.pull(&mut out);
        }
        s.finish(&mut out);
        out
    }

    /// Energy at `f` relative to the total, by correlation.
    fn purity(x: &[f32], f: f64, rate: f64) -> f64 {
        let (mut c, mut s, mut e) = (0.0, 0.0, 0.0);
        for (i, v) in x.iter().step_by(2).enumerate() {
            let w = std::f64::consts::TAU * f * i as f64 / rate;
            c += *v as f64 * w.cos();
            s += *v as f64 * w.sin();
            e += (*v as f64).powi(2);
        }
        let n = (x.len() / 2) as f64;
        2.0 * (c * c + s * s) / (n * e)
    }

    #[test]
    fn length_follows_speed_and_pitch_stays() {
        let rate = 48000.0;
        let x: Vec<f32> = (0..96000).flat_map(|i| [(std::f64::consts::TAU * 440.0 * i as f64 / rate).sin() as f32 * 0.5; 2]).collect();
        for speed in [0.5, 0.75, 1.25, 1.5, 2.0, 3.0] {
            let y = stretch(48000, speed, &x);
            let got = x.len() as f64 / y.len() as f64;
            assert!((got / speed - 1.0).abs() < 0.02, "speed {speed}: ratio {got}");
            let mid = &y[y.len() / 4 & !1..y.len() * 3 / 4 & !1];
            // Phase jumps would spread energy away from 440 Hz over such a long window.
            let p = purity(&mid[..mid.len().min(9600)], 440.0, rate);
            assert!(p > 0.97, "speed {speed}: purity {p}");
        }
    }

    #[test]
    fn variable_rate_moves_pitch_cleanly() {
        let rate = 48000.0;
        let x: Vec<f32> = (0..48000).flat_map(|i| [(std::f64::consts::TAU * 1000.0 * i as f64 / rate).sin() as f32 * 0.5; 2]).collect();
        for r in [0.75, 1.26] {
            let mut v = VarRate::new(2);
            v.set_ratio(r);
            let mut y = vec![];
            v.process(&x, &mut y);
            assert!((x.len() as f64 / y.len() as f64 / r - 1.0).abs() < 0.01);
            assert!(purity(&y[2000..20000], 1000.0 * r, rate) > 0.99999);
        }
    }

    #[test]
    fn engaging_at_normal_speed_changes_nothing() {
        let x: Vec<f32> = (0..40000).map(|i| ((i * 7919) % 1000) as f32 / 1000.0 - 0.5).collect();
        let mut s = Stretcher::new(48000, 2);
        s.engage(&x[..4000]);
        let mut y = vec![];
        for b in x[4000..].chunks(1000) {
            s.push(b);
            s.pull(&mut y);
        }
        s.disengage(&mut y);
        assert_eq!(y.len(), x.len());
        assert!(y.iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn output_has_no_clicks() {
        let rate = 44100.0;
        let x: Vec<f32> = (0..88200)
            .flat_map(|i| {
                let t = i as f64 / rate;
                let v = (std::f64::consts::TAU * 220.0 * t).sin() * 0.3 + (std::f64::consts::TAU * 277.18 * t).sin() * 0.3;
                [v as f32; 2]
            })
            .collect();
        let step = |v: &[f32]| v.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        let y = stretch(44100, 1.5, &x);
        assert!(step(&y[..y.len() - 4000]) < step(&x) * 1.6, "{} vs {}", step(&y[..y.len() - 4000]), step(&x));
    }
}
