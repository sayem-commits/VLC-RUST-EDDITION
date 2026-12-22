//! Sound processing that runs inside the audio callback.
//!
//! Nothing here allocates, locks or blocks once constructed. With every effect off and the
//! volume at 100 % the chain returns its input bit for bit (delayed by the limiter's look-ahead).

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const MAX_CH: usize = 8;
pub const BANDS: usize = 10;
/// ISO octave centres.
pub const EQ_FREQS: [f64; BANDS] = [31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

pub fn db_to_lin(db: f32) -> f32 {
    if db <= -100.0 { 0.0 } else { 10f32.powf(db / 20.0) }
}
pub fn lin_to_db(x: f32) -> f32 {
    20.0 * x.max(1e-10).log10()
}

// ---------------------------------------------------------------- biquads

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    pub const UNITY: Biquad = Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Biquad { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }
    /// Bell filter whose bandwidth is `oct` octaves.
    pub fn peak(rate: f64, f: f64, oct: f64, db: f64) -> Self {
        if db.abs() < 1e-4 || f >= rate * 0.49 {
            return Self::UNITY;
        }
        let a = 10f64.powf(db / 40.0);
        let w = 2.0 * PI * f / rate;
        // Pre-warped bandwidth, so the top bands keep their width near Nyquist.
        let alpha = w.sin() * ((2f64.ln() / 2.0) * oct * w / w.sin()).sinh();
        let cw = -2.0 * w.cos();
        Self::norm(1.0 + alpha * a, cw, 1.0 - alpha * a, 1.0 + alpha / a, cw, 1.0 - alpha / a)
    }
    pub fn low_pass(rate: f64, f: f64, q: f64) -> Self {
        let w = 2.0 * PI * (f / rate).min(0.49);
        let (s, cw) = w.sin_cos();
        let al = s / (2.0 * q);
        Self::norm((1.0 - cw) / 2.0, 1.0 - cw, (1.0 - cw) / 2.0, 1.0 + al, -2.0 * cw, 1.0 - al)
    }
    pub fn high_pass(rate: f64, f: f64, q: f64) -> Self {
        let w = 2.0 * PI * (f / rate).min(0.49);
        let (s, cw) = w.sin_cos();
        let al = s / (2.0 * q);
        Self::norm((1.0 + cw) / 2.0, -1.0 - cw, (1.0 + cw) / 2.0, 1.0 + al, -2.0 * cw, 1.0 - al)
    }
    pub fn high_shelf(rate: f64, f: f64, db: f64) -> Self {
        let a = 10f64.powf(db / 40.0);
        let w = 2.0 * PI * (f / rate).min(0.49);
        let (s, cw) = w.sin_cos();
        let al = s / 2.0 * 2f64.sqrt();
        let k = 2.0 * a.sqrt() * al;
        Self::norm(
            a * ((a + 1.0) + (a - 1.0) * cw + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cw),
            a * ((a + 1.0) + (a - 1.0) * cw - k),
            (a + 1.0) - (a - 1.0) * cw + k,
            2.0 * ((a - 1.0) - (a + 1.0) * cw),
            (a + 1.0) - (a - 1.0) * cw - k,
        )
    }
    /// Gain in dB at frequency `f`.
    pub fn response_db(&self, rate: f64, f: f64) -> f64 {
        let w = 2.0 * PI * f / rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let n = (self.b0 + self.b1 * c1 + self.b2 * c2).powi(2) + (self.b1 * s1 + self.b2 * s2).powi(2);
        let d = (1.0 + self.a1 * c1 + self.a2 * c2).powi(2) + (self.a1 * s1 + self.a2 * s2).powi(2);
        10.0 * (n / d).max(1e-30).log10()
    }
}

#[derive(Clone, Copy, Default)]
struct BqState([(f64, f64); MAX_CH]);

impl BqState {
    #[inline(always)]
    fn run(&mut self, c: &Biquad, ch: usize, x: f64) -> f64 {
        let (z1, z2) = self.0[ch];
        let y = c.b0 * x + z1;
        self.0[ch] = (c.b1 * x - c.a1 * y + z2, c.b2 * x - c.a2 * y);
        y
    }
}

// ---------------------------------------------------------------- equaliser

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqCoefs {
    pub bands: [Biquad; BANDS],
    pub gain: f32,
}

impl EqCoefs {
    /// Designs a cascade whose combined response passes through the slider positions.
    ///
    /// Neighbouring bells overlap, so using the slider values directly would overshoot (all
    /// sliders at +6 dB would give about +11 dB). Solving for the overlap removes that error.
    pub fn design(rate: f64, gains_db: &[f32; BANDS], preamp_db: f32, auto_preamp: bool) -> Self {
        const OCT: f64 = 1.35;
        let mut pts = [0.0; BANDS * 2 - 1];
        let mut want = [0.0; BANDS * 2 - 1];
        for i in 0..BANDS {
            pts[i * 2] = EQ_FREQS[i];
            want[i * 2] = gains_db[i] as f64;
            if i + 1 < BANDS {
                pts[i * 2 + 1] = (EQ_FREQS[i] * EQ_FREQS[i + 1]).sqrt();
                want[i * 2 + 1] = (gains_db[i] + gains_db[i + 1]) as f64 / 2.0;
            }
        }
        let mut g: [f64; BANDS] = std::array::from_fn(|i| gains_db[i] as f64);
        for _ in 0..4 {
            // Response of each band per dB of its own gain, near the current solution.
            let mut m = [[0.0; BANDS]; BANDS * 2 - 1];
            for b in 0..BANDS {
                let probe = if g[b].abs() < 0.5 { 6.0 } else { g[b] };
                let f = Biquad::peak(rate, EQ_FREQS[b], OCT, probe);
                for (p, row) in m.iter_mut().enumerate() {
                    row[b] = if pts[p] < rate * 0.49 { f.response_db(rate, pts[p]) / probe } else { 0.0 };
                }
            }
            // Weighted least squares; the slider positions count more than the points between them.
            let mut a = [[0.0; BANDS + 1]; BANDS];
            for i in 0..BANDS {
                for j in 0..BANDS {
                    a[i][j] = (0..pts.len()).map(|p| weight(p) * m[p][i] * m[p][j]).sum::<f64>() + if i == j { 1e-6 } else { 0.0 };
                }
                a[i][BANDS] = (0..pts.len()).map(|p| weight(p) * m[p][i] * want[p]).sum();
            }
            solve(&mut a, &mut g);
            g.iter_mut().for_each(|v| *v = v.clamp(-40.0, 40.0));
        }
        let bands: [Biquad; BANDS] = std::array::from_fn(|b| Biquad::peak(rate, EQ_FREQS[b], OCT, g[b]));
        let mut c = EqCoefs { bands, gain: 1.0 };
        let mut db = preamp_db;
        if auto_preamp {
            let peak = (0..200).map(|i| c.response_db(rate, 20.0 * 1000f64.powf(i as f64 / 199.0))).fold(0.0, f64::max);
            db -= peak as f32;
        }
        c.gain = db_to_lin(db);
        c
    }
    /// Response without the preamp.
    pub fn response_db(&self, rate: f64, f: f64) -> f64 {
        self.bands.iter().map(|b| b.response_db(rate, f.min(rate * 0.49))).sum()
    }
}

fn weight(p: usize) -> f64 {
    if p.is_multiple_of(2) { 1.0 } else { 0.15 }
}

fn solve(a: &mut [[f64; BANDS + 1]; BANDS], x: &mut [f64; BANDS]) {
    for i in 0..BANDS {
        let p = (i..BANDS).max_by(|&p, &q| a[p][i].abs().total_cmp(&a[q][i].abs())).unwrap();
        a.swap(i, p);
        let d = a[i][i];
        if d.abs() < 1e-12 {
            continue;
        }
        for r in i + 1..BANDS {
            let k = a[r][i] / d;
            for c in i..=BANDS {
                a[r][c] -= k * a[i][c];
            }
        }
    }
    for i in (0..BANDS).rev() {
        let s: f64 = (i + 1..BANDS).map(|j| a[i][j] * x[j]).sum();
        x[i] = if a[i][i].abs() < 1e-12 { 0.0 } else { (a[i][BANDS] - s) / a[i][i] };
    }
}

#[derive(Clone)]
struct Eq {
    cur: Option<EqCoefs>,
    next: Option<EqCoefs>,
    st: [BqState; BANDS],
    st_next: [BqState; BANDS],
    fade: f32,
    fading: bool,
}

impl Eq {
    fn new() -> Self {
        Eq { cur: None, next: None, st: [BqState::default(); BANDS], st_next: [BqState::default(); BANDS], fade: 0.0, fading: false }
    }
    fn process(&mut self, want: Option<EqCoefs>, buf: &mut [f32], ch: usize, rate: f32) {
        if !self.fading && want != self.cur {
            self.next = want;
            // Carry the state over so that the new filter starts settled.
            self.st_next = self.st;
            self.fading = true;
            self.fade = 0.0;
        }
        if self.cur.is_none() && !self.fading {
            return;
        }
        let step = 1.0 / (0.025 * rate);
        for f in buf.chunks_exact_mut(ch) {
            let mix = self.fade.min(1.0) as f64;
            for (c, s) in f.iter_mut().enumerate() {
                let x = *s as f64;
                let run = |co: &Option<EqCoefs>, st: &mut [BqState; BANDS]| match co {
                    Some(k) => k.bands.iter().zip(st).fold(x * k.gain as f64, |v, (b, z)| z.run(b, c, v)),
                    None => x,
                };
                let mut y = run(&self.cur, &mut self.st);
                if self.fading {
                    y += (run(&self.next, &mut self.st_next) - y) * mix;
                }
                *s = y as f32;
            }
            if self.fading {
                self.fade += step;
                if self.fade >= 1.0 {
                    self.fading = false;
                    self.cur = self.next;
                    self.st = self.st_next;
                    if self.cur.is_none() {
                        self.st = [BqState::default(); BANDS];
                        // The rest of this block already passes through unchanged.
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- compressor

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorParams {
    pub attack_ms: f32,
    pub release_ms: f32,
    pub threshold_db: f32,
    pub ratio: f32,
    pub knee_db: f32,
    pub makeup_db: f32,
}
impl Default for CompressorParams {
    fn default() -> Self {
        Self { attack_ms: 25.0, release_ms: 100.0, threshold_db: -11.0, ratio: 4.0, knee_db: 5.0, makeup_db: 7.0 }
    }
}
impl CompressorParams {
    /// Evens out loud effects and quiet speech for late-night viewing.
    pub const NIGHT: Self =
        Self { attack_ms: 8.0, release_ms: 250.0, threshold_db: -32.0, ratio: 4.0, knee_db: 10.0, makeup_db: 12.0 };
}

#[derive(Clone, Default)]
struct Compressor {
    env1: f32,
    env2: f32,
    rms: f32,
    wet: f32,
}

impl Compressor {
    fn process(&mut self, p: Option<&CompressorParams>, buf: &mut [f32], ch: usize, rate: f32) {
        if p.is_none() && self.wet <= 0.0 {
            return;
        }
        let q = p.copied().unwrap_or_default();
        let (at, rl) = (coef(q.attack_ms, rate), coef(q.release_ms, rate));
        let rc = coef(5.0, rate);
        let slope = 1.0 / q.ratio.max(1.0) - 1.0;
        let knee = q.knee_db.max(0.01);
        let makeup = db_to_lin(q.makeup_db);
        let dir = if p.is_some() { 1.0 } else { -1.0 } / (0.02 * rate);
        for f in buf.chunks_exact_mut(ch) {
            let e = f.iter().map(|x| x * x).fold(0.0, f32::max);
            self.rms = e + (self.rms - e) * rc;
            let over = 10.0 * self.rms.max(1e-10).log10() + 3.0 - q.threshold_db;
            let g = if over <= -knee / 2.0 {
                0.0
            } else if over >= knee / 2.0 {
                slope * over
            } else {
                slope * (over + knee / 2.0).powi(2) / (2.0 * knee)
            };
            let g = -g; // reduction, positive dB
            self.env1 = g.max(g + (self.env1 - g) * rl);
            self.env2 = self.env1 + (self.env2 - self.env1) * at;
            self.wet = (self.wet + dir).clamp(0.0, 1.0);
            let gain = 1.0 + (db_to_lin(-self.env2) * makeup - 1.0) * self.wet;
            f.iter_mut().for_each(|x| *x *= gain);
        }
    }
}

/// One-pole coefficient reaching 63 % in `ms`.
fn coef(ms: f32, rate: f32) -> f32 {
    (-1.0 / (ms.max(0.01) * 0.001 * rate)).exp()
}

// ---------------------------------------------------------------- loudness normaliser

/// Slow automatic gain that brings programmes to a common loudness without pumping.
#[derive(Clone)]
struct Normalizer {
    shelf: Biquad,
    hp: Biquad,
    s1: BqState,
    s2: BqState,
    sum: f64,
    n: u32,
    blocks: [f32; 30],
    pos: usize,
    filled: usize,
    target: f32,
    gain: f32,
}

impl Normalizer {
    fn new(rate: f64) -> Self {
        Normalizer {
            // K-weighting (ITU-R BS.1770): head shelf plus low-frequency roll-off.
            shelf: Biquad::high_shelf(rate, 1681.97, 4.0),
            hp: Biquad::high_pass(rate, 38.13, 0.5),
            s1: BqState::default(),
            s2: BqState::default(),
            sum: 0.0,
            n: 0,
            blocks: [0.0; 30],
            pos: 0,
            filled: 0,
            target: 1.0,
            gain: 1.0,
        }
    }
    fn process(&mut self, target_lufs: Option<f32>, buf: &mut [f32], ch: usize, rate: f32) {
        if target_lufs.is_none() && self.gain == 1.0 {
            return;
        }
        let block = (rate / 10.0) as u32;
        for f in buf.chunks_exact_mut(ch) {
            if let Some(t) = target_lufs {
                for (c, x) in f.iter().enumerate() {
                    if ch >= 6 && c == 3 {
                        continue; // LFE does not count towards loudness
                    }
                    let y = self.s1.run(&self.shelf, c, *x as f64);
                    let y = self.s2.run(&self.hp, c, y);
                    self.sum += y * y;
                }
                self.n += 1;
                if self.n >= block {
                    let ms = (self.sum / self.n as f64) as f32;
                    self.sum = 0.0;
                    self.n = 0;
                    // Gate: silence and room tone must not raise the gain.
                    if ms > 1e-5 {
                        self.blocks[self.pos] = ms;
                        self.pos = (self.pos + 1) % self.blocks.len();
                        self.filled = (self.filled + 1).min(self.blocks.len());
                        let mean = self.blocks[..self.filled].iter().sum::<f32>() / self.filled as f32;
                        let lufs = -0.691 + 10.0 * mean.max(1e-10).log10();
                        self.target = db_to_lin((t - lufs).clamp(-20.0, 12.0));
                    }
                }
            } else {
                self.target = 1.0;
                self.filled = 0;
            }
            // At most about 4 dB/s up and 12 dB/s down.
            let lim = if self.target > self.gain { 0.46 } else { 1.4 } / rate;
            let r = (self.target / self.gain).ln().clamp(-lim, lim);
            self.gain *= 1.0 + r;
            if target_lufs.is_none() && (self.gain - 1.0).abs() < 1e-3 {
                self.gain = 1.0;
            }
            f.iter_mut().for_each(|x| *x *= self.gain);
        }
    }
}

// ---------------------------------------------------------------- reverb ("spatializer")

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ReverbParams {
    pub room: f32,
    pub width: f32,
    pub wet: f32,
    pub dry: f32,
    pub damp: f32,
}
impl Default for ReverbParams {
    fn default() -> Self {
        Self { room: 0.7, width: 1.0, wet: 0.25, dry: 0.85, damp: 0.5 }
    }
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

/// Schroeder–Moorer reverb: eight damped combs into four all-passes per side.
struct Reverb {
    combs: [[(Box<[f32]>, usize, f32); 8]; 2],
    alls: [[(Box<[f32]>, usize); 4]; 2],
    mix: f32,
}

impl Reverb {
    fn new(rate: f32) -> Self {
        let k = |n: usize| vec![0.0; ((n as f32 * rate / 44100.0) as usize).max(1)].into_boxed_slice();
        Reverb {
            combs: std::array::from_fn(|s| std::array::from_fn(|i| (k(COMBS[i] + s * SPREAD), 0, 0.0))),
            alls: std::array::from_fn(|s| std::array::from_fn(|i| (k(ALLPASS[i] + s * SPREAD), 0))),
            mix: 0.0,
        }
    }
    fn clear(&mut self) {
        for s in &mut self.combs {
            for c in s {
                c.0.fill(0.0);
                c.2 = 0.0;
            }
        }
        for s in &mut self.alls {
            for a in s {
                a.0.fill(0.0);
            }
        }
    }
    fn process(&mut self, p: Option<&ReverbParams>, buf: &mut [f32], ch: usize, rate: f32) {
        if p.is_none() && self.mix <= 0.0 {
            return;
        }
        let q = p.copied().unwrap_or_default();
        let fb = 0.7 + 0.28 * q.room.clamp(0.0, 1.0);
        let damp = 0.4 * q.damp.clamp(0.0, 1.0);
        let wet = q.wet * 3.0;
        let (w1, w2) = (wet * (q.width / 2.0 + 0.5), wet * (1.0 - q.width) / 2.0);
        let step = if p.is_some() { 1.0 } else { -1.0 } / (0.05 * rate);
        for f in buf.chunks_exact_mut(ch) {
            let (l, r) = (f[0], f[1]);
            let x = (l + r) * 0.015;
            let mut o = [0f32; 2];
            for (s, out) in o.iter_mut().enumerate() {
                for (b, i, store) in &mut self.combs[s] {
                    let y = b[*i];
                    *store = y * (1.0 - damp) + *store * damp;
                    b[*i] = x + *store * fb + 1e-20;
                    *i = if *i + 1 == b.len() { 0 } else { *i + 1 };
                    *out += y;
                }
                for (b, i) in &mut self.alls[s] {
                    let y = b[*i];
                    b[*i] = *out + y * 0.5;
                    *i = if *i + 1 == b.len() { 0 } else { *i + 1 };
                    *out = y - *out;
                }
            }
            self.mix = (self.mix + step).clamp(0.0, 1.0);
            f[0] = l + (l * q.dry + o[0] * w1 + o[1] * w2 - l) * self.mix;
            f[1] = r + (r * q.dry + o[1] * w1 + o[0] * w2 - r) * self.mix;
        }
        if self.mix <= 0.0 {
            self.clear();
        }
    }
}

// ---------------------------------------------------------------- stereo image

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum StereoMode {
    #[default]
    Stereo,
    Mono,
    Left,
    Right,
    Reverse,
    /// Gentle cross-feed, so that speakers-mixed music does not fatigue on headphones.
    Headphones,
    /// Removes what is centred in the mix (usually the lead vocal), keeping the bass.
    Karaoke,
}

impl StereoMode {
    pub const ALL: [StereoMode; 7] =
        [Self::Stereo, Self::Mono, Self::Left, Self::Right, Self::Reverse, Self::Headphones, Self::Karaoke];
    pub fn label(self) -> &'static str {
        match self {
            Self::Stereo => "Stereo",
            Self::Mono => "Mono",
            Self::Left => "Left only",
            Self::Right => "Right only",
            Self::Reverse => "Swap left and right",
            Self::Headphones => "Headphones",
            Self::Karaoke => "Karaoke",
        }
    }
}

#[derive(Clone)]
struct Image {
    // Mixing matrix, glided to avoid clicks: [ll, lr, rl, rr, width, crossfeed, karaoke]
    k: [f32; 7],
    lp: [f32; 2],
    bass: [f32; 2],
}

impl Image {
    fn target(p: &DspParams) -> [f32; 7] {
        let (mut m, mut x, mut kar) = ([1.0, 0.0, 0.0, 1.0], 0.0, 0.0);
        match p.stereo {
            StereoMode::Stereo => {}
            StereoMode::Mono => m = [0.5; 4],
            StereoMode::Left => m = [1.0, 0.0, 1.0, 0.0],
            StereoMode::Right => m = [0.0, 1.0, 0.0, 1.0],
            StereoMode::Reverse => m = [0.0, 1.0, 1.0, 0.0],
            StereoMode::Headphones => x = 0.3,
            StereoMode::Karaoke => kar = 1.0,
        }
        let (bl, br) = ((1.0 - p.balance).min(1.0), (1.0 + p.balance).min(1.0));
        [m[0] * bl, m[1] * bl, m[2] * br, m[3] * br, p.width, x, kar]
    }
    fn process(&mut self, p: &DspParams, buf: &mut [f32], ch: usize, rate: f32) {
        const FLAT: [f32; 7] = [1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0];
        let t = Self::target(p);
        if t == FLAT && self.k == FLAT {
            return;
        }
        let glide = 1.0 - coef(6.0, rate);
        let lp = 1.0 - (-2.0 * std::f32::consts::PI * 700.0 / rate).exp();
        let lb = 1.0 - (-2.0 * std::f32::consts::PI * 160.0 / rate).exp();
        for f in buf.chunks_exact_mut(ch) {
            for (k, t) in self.k.iter_mut().zip(t) {
                *k += (t - *k) * glide;
            }
            let k = &self.k;
            let (mut l, mut r) = (k[0] * f[0] + k[1] * f[1], k[2] * f[0] + k[3] * f[1]);
            // Width scales the side signal only, so mono playback stays intact.
            let (m, s) = ((l + r) * 0.5, (l - r) * 0.5 * k[4]);
            (l, r) = (m + s, m - s);
            // Cross-feed that leaves centred sound untouched: L − c(L) + c(R).
            self.lp[0] += (l - self.lp[0]) * lp;
            self.lp[1] += (r - self.lp[1]) * lp;
            let d = (self.lp[1] - self.lp[0]) * k[5];
            (l, r) = (l + d, r - d);
            // Karaoke: cancel the centre above the bass.
            let mid = (l + r) * 0.5;
            self.bass[0] += (mid - self.bass[0]) * lb;
            self.bass[1] += (self.bass[0] - self.bass[1]) * lb;
            let voice = (mid - self.bass[1]) * k[6];
            f[0] = l - voice;
            f[1] = r - voice;
        }
        if self.k.iter().zip(t).all(|(a, b)| (a - b).abs() < 1e-5) {
            self.k = t;
        }
    }
}

// ---------------------------------------------------------------- limiter

/// Look-ahead peak limiter. Leaves everything up to full scale untouched and never lets a
/// sample past it, so boosted or badly mastered material cannot clip.
struct Limiter {
    delay: Box<[f32]>,
    look: usize,
    pos: usize,
    // Sliding-window minimum of the required gain (monotonic queue).
    q: Box<[(u64, f32)]>,
    head: usize,
    len: usize,
    t: u64,
    // Box filter over the minimum: ramps down over exactly the look-ahead.
    avg: Box<[f32]>,
    reduced: u32,
    sum: f64,
    release: f32,
    env: f32,
}

impl Limiter {
    fn new(rate: f32, ch: usize) -> Self {
        let look = ((rate * 0.0015) as usize).max(16);
        Limiter {
            delay: vec![0.0; look * ch].into(),
            look,
            pos: 0,
            q: vec![(0, 1.0); look + 2].into(),
            head: 0,
            len: 0,
            t: 0,
            avg: vec![1.0; look].into(),
            reduced: 0,
            sum: look as f64,
            release: 1.0 - coef(120.0, rate),
            env: 1.0,
        }
    }
    fn process(&mut self, buf: &mut [f32], ch: usize) {
        let cap = self.q.len();
        for f in buf.chunks_exact_mut(ch) {
            let peak = f.iter().fold(0f32, |m, x| m.max(x.abs()));
            let need = if peak > 1.0 { 1.0 / peak } else { 1.0 };
            while self.len > 0 && self.q[(self.head + self.len - 1) % cap].1 >= need {
                self.len -= 1;
            }
            self.q[(self.head + self.len) % cap] = (self.t, need);
            self.len += 1;
            // Window of look+1 samples: covers the sample leaving the delay line.
            while self.q[self.head].0 + (self.look as u64) < self.t {
                self.head = (self.head + 1) % cap;
                self.len -= 1;
            }
            self.t += 1;
            let min = self.q[self.head].1;
            // Instant hold, slow release.
            self.env = if min < self.env { min } else { (self.env + (min - self.env) * self.release).min(min) };
            if self.env > 0.99999 && min >= 1.0 {
                self.env = 1.0;
            }
            let i = self.pos;
            let old = self.avg[i];
            self.reduced = self.reduced + (self.env < 1.0) as u32 - (old < 1.0) as u32;
            self.sum += self.env as f64 - old as f64;
            self.avg[i] = self.env;
            let gain = if self.reduced == 0 {
                self.sum = self.look as f64;
                1.0
            } else {
                (self.sum / self.look as f64) as f32
            };
            let d = &mut self.delay[i * ch..(i + 1) * ch];
            for (x, z) in f.iter_mut().zip(d) {
                let y = *z;
                *z = *x;
                *x = if gain == 1.0 { y } else { (y * gain).clamp(-1.0, 1.0) };
            }
            self.pos = if i + 1 == self.look { 0 } else { i + 1 };
        }
    }
}

// ---------------------------------------------------------------- chain

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DspParams {
    /// Linear output gain.
    pub gain: f32,
    pub balance: f32,
    pub stereo: StereoMode,
    pub width: f32,
    pub eq: Option<EqCoefs>,
    pub compressor: Option<CompressorParams>,
    pub reverb: Option<ReverbParams>,
    /// Target loudness of the normaliser in LUFS.
    pub normalize: Option<f32>,
}
impl Default for DspParams {
    fn default() -> Self {
        Self { gain: 1.0, balance: 0.0, stereo: StereoMode::Stereo, width: 1.0, eq: None, compressor: None, reverb: None, normalize: None }
    }
}

pub struct Chain {
    rate: f32,
    ch: usize,
    norm: Normalizer,
    eq: Eq,
    comp: Compressor,
    reverb: Reverb,
    image: Image,
    gain: f32,
    limiter: Limiter,
}

impl Chain {
    pub fn new(rate: u32, ch: usize) -> Self {
        let r = rate as f32;
        Chain {
            rate: r,
            ch,
            norm: Normalizer::new(rate as f64),
            eq: Eq::new(),
            comp: Compressor::default(),
            reverb: Reverb::new(r),
            image: Image { k: [1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0], lp: [0.0; 2], bass: [0.0; 2] },
            gain: 0.0,
            limiter: Limiter::new(r, ch),
        }
    }
    /// Frames by which the output lags the input.
    pub fn latency(&self) -> usize {
        self.limiter.look
    }
    /// `tap` receives the sound before the volume control, for the visualiser.
    pub fn process(&mut self, p: &DspParams, buf: &mut [f32], mut tap: impl FnMut(f32, f32)) {
        let (ch, rate) = (self.ch, self.rate);
        self.norm.process(p.normalize, buf, ch, rate);
        self.eq.process(p.eq, buf, ch, rate);
        self.comp.process(p.compressor.as_ref(), buf, ch, rate);
        if ch == 2 {
            self.reverb.process(p.reverb.as_ref(), buf, ch, rate);
            self.image.process(p, buf, ch, rate);
        }
        for f in buf.chunks_exact(ch) {
            tap(f[0], if ch > 1 { f[1] } else { f[0] });
        }
        if self.gain == p.gain {
            if p.gain != 1.0 {
                buf.iter_mut().for_each(|x| *x *= p.gain);
            }
        } else {
            let k = 1.0 - coef(6.0, rate);
            for f in buf.chunks_exact_mut(ch) {
                self.gain += (p.gain - self.gain) * k;
                if (self.gain - p.gain).abs() < 2e-5 {
                    self.gain = p.gain;
                }
                f.iter_mut().for_each(|x| *x *= self.gain);
            }
        }
        self.limiter.process(buf, ch);
    }
    /// Skips the start-up volume glide (used when a stream begins from silence).
    pub fn snap_gain(&mut self, g: f32) {
        self.gain = g;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(f: f64, rate: f64, n: usize, amp: f32) -> Vec<f32> {
        (0..n).flat_map(|i| [((2.0 * PI * f * i as f64 / rate).sin() as f32) * amp; 2]).collect()
    }
    fn run(c: &mut Chain, p: &DspParams, v: &mut [f32]) {
        for b in v.chunks_mut(2 * 480) {
            c.process(p, b, |_, _| {});
        }
    }
    fn rms(v: &[f32]) -> f64 {
        (v.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
    }

    #[test]
    fn neutral_chain_is_bit_exact() {
        let mut c = Chain::new(48000, 2);
        c.snap_gain(1.0);
        // Full-scale 24-bit noise, including both extremes.
        let mut seed = 1u32;
        let src: Vec<f32> = (0..96000)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if i % 5000 == 0 { 1.0 } else { ((seed as i32) >> 8) as f32 / 8388608.0 }
            })
            .collect();
        let mut v = src.clone();
        run(&mut c, &DspParams::default(), &mut v);
        let d = c.latency() * 2;
        assert_eq!(&v[d..], &src[..src.len() - d]);
    }

    #[test]
    fn limiter_never_exceeds_full_scale_and_keeps_quiet_parts() {
        let mut c = Chain::new(48000, 2);
        c.snap_gain(4.0);
        let p = DspParams { gain: 4.0, ..Default::default() };
        let mut v = sine(997.0, 48000.0, 48000, 0.9);
        run(&mut c, &p, &mut v);
        let peak = v.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(peak <= 1.0, "peak {peak}");
        assert!(peak > 0.97, "over-limited: {peak}");
        // A steady loud tone must not be crushed into a square wave.
        let r = rms(&v[48000..]);
        assert!((0.66..0.72).contains(&r), "rms {r}");
    }

    #[test]
    fn equaliser_follows_the_sliders() {
        for rate in [44100.0, 48000.0, 96000.0] {
            for g in [[6.0; 10], [12.0, 6.0, 0.0, -6.0, -12.0, -6.0, 0.0, 6.0, 12.0, 6.0], [0.0, 0.0, 0.0, 0.0, 9.0, 0.0, 0.0, 0.0, 0.0, 0.0]] {
                let e = EqCoefs::design(rate, &g, 0.0, false);
                for (f, want) in EQ_FREQS.iter().zip(g) {
                    let got = e.response_db(rate, *f);
                    assert!((got - want as f64).abs() < 1.0, "{rate} Hz: {f} Hz wants {want}, got {got:.2}");
                }
            }
        }
    }

    #[test]
    fn equaliser_response_matches_what_is_heard() {
        let mut g = [0f32; 10];
        g[5] = 6.0;
        let eq = EqCoefs::design(48000.0, &g, 0.0, false);
        let mut c = Chain::new(48000, 2);
        c.snap_gain(1.0);
        let mut v = sine(1000.0, 48000.0, 96000, 0.1);
        let before = rms(&v[96000..]);
        run(&mut c, &DspParams { eq: Some(eq), ..Default::default() }, &mut v);
        let got = 20.0 * (rms(&v[96000..]) / before).log10();
        assert!((got - 6.0).abs() < 0.3, "{got}");
    }

    #[test]
    fn effect_changes_do_not_click() {
        // Largest sample-to-sample step of the tone is known; toggling effects must stay near it.
        // Its period does not divide the block length, so changes land anywhere in the wave.
        let mut c = Chain::new(48000, 2);
        c.snap_gain(0.5);
        let mut v = sine(187.3, 48000.0, 96000, 0.5);
        for (f, r) in v.chunks_mut(2).zip(sine(251.1, 48000.0, 96000, 0.5).chunks(2)) {
            f[1] = r[0];
        }
        let mut g = [0f32; 10];
        g[2] = 9.0;
        let eq = Some(EqCoefs::design(48000.0, &g, 0.0, true));
        for (i, b) in v.chunks_mut(960).enumerate() {
            let mut p = DspParams { gain: 0.5, ..Default::default() };
            match (i / 12) % 8 {
                1 => p.eq = eq,
                2 => p.stereo = StereoMode::Mono,
                3 => p.reverb = Some(ReverbParams::default()),
                4 => p.compressor = Some(CompressorParams::default()),
                5 => p.gain = 0.05,
                6 => p.width = 1.8,
                7 => p.balance = -0.7,
                _ => {}
            }
            c.process(&p, b, |_, _| {});
        }
        let step = v.windows(3).map(|w| (w[2] - w[0]).abs()).fold(0.0, f32::max);
        assert!(step < 0.035, "discontinuity of {step}");
    }

    #[test]
    fn normaliser_reaches_its_target() {
        for amp in [0.02f32, 0.5] {
            let mut c = Chain::new(48000, 2);
            c.snap_gain(1.0);
            let mut v = sine(1000.0, 48000.0, 48000 * 20, amp);
            run(&mut c, &DspParams { normalize: Some(-18.0), ..Default::default() }, &mut v);
            // A 1 kHz tone in both channels reads its RMS plus 3 dB in LUFS.
            let lufs = 20.0 * rms(&v[48000 * 36..]).log10() + 3.01;
            let want = if amp < 0.1 { -22.0..-17.0 } else { -19.0..-17.0 };
            assert!(want.contains(&lufs), "amp {amp}: {lufs}");
        }
    }

    #[test]
    fn headphone_mode_leaves_centred_sound_alone() {
        let mut c = Chain::new(48000, 2);
        c.snap_gain(1.0);
        let p = DspParams { stereo: StereoMode::Headphones, ..Default::default() };
        let src = sine(300.0, 48000.0, 24000, 0.5);
        let mut v = src.clone();
        run(&mut c, &p, &mut v);
        let d = c.latency() * 2;
        let worst = v[d..].iter().zip(&src).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 1e-5, "{worst}");
    }

    #[test]
    fn karaoke_removes_the_centre() {
        let mut c = Chain::new(48000, 2);
        c.snap_gain(1.0);
        let mut v = sine(1000.0, 48000.0, 48000, 0.5);
        let before = rms(&v);
        run(&mut c, &DspParams { stereo: StereoMode::Karaoke, ..Default::default() }, &mut v);
        assert!(rms(&v[48000..]) < before * 0.05);
    }
}
