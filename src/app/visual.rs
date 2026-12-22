//! What is shown while music plays: spectrum, waveform and level meters.

use super::theme::pal;
use super::widgets::lerp_color;
use crate::audio::Sink;
use crate::settings::Visualizer;
use crate::still::Still;
use egui::epaint::{Mesh, PathShape, PathStroke};
use egui::*;

const N: usize = 8192;

#[derive(Default)]
pub struct Visual {
    window: Vec<f32>,
    bars: Vec<f32>,
    peaks: Vec<(f32, f32)>,
    levels: [(f32, f32); 2],
    kind: Option<Visualizer>,
}

/// Fourier transform in place; the length must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let h = len / 2;
        let w: Vec<(f32, f32)> = (0..h).map(|k| (-std::f32::consts::TAU * k as f32 / len as f32).sin_cos()).map(|(s, c)| (c, s)).collect();
        for s in (0..n).step_by(len) {
            for (k, (c, d)) in w.iter().enumerate() {
                let (a, b) = (s + k, s + k + h);
                let (x, y) = (re[b] * c - im[b] * d, re[b] * d + im[b] * c);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                re[a] += x;
                im[a] += y;
            }
        }
        len *= 2;
    }
}

/// Heavily blurred, for use as a background.
pub fn blur(s: &Still) -> Still {
    const W: usize = 48;
    let h = (W as u32 * s.h / s.w.max(1)).clamp(8, 96) as usize;
    let mut px = vec![[0f32; 3]; W * h];
    for (y, row) in px.chunks_exact_mut(W).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            let (sx, sy) = (x * s.w as usize / W, y * s.h as usize / h);
            let i = (sy * s.w as usize + sx) * 4;
            *p = [0, 1, 2].map(|c| s.rgba[i + c] as f32);
        }
    }
    for _ in 0..3 {
        for vertical in [false, true] {
            let src = px.clone();
            for y in 0..h as i32 {
                for x in 0..W as i32 {
                    let mut a = [0f32; 3];
                    for d in -4..=4 {
                        let (sx, sy) = if vertical { (x, (y + d).clamp(0, h as i32 - 1)) } else { ((x + d).clamp(0, W as i32 - 1), y) };
                        let p = src[(sy as usize) * W + sx as usize];
                        (0..3).for_each(|c| a[c] += p[c] / 9.0);
                    }
                    px[y as usize * W + x as usize] = a;
                }
            }
        }
    }
    Still { w: W as u32, h: h as u32, rgba: px.iter().flat_map(|p| [p[0] as u8, p[1] as u8, p[2] as u8, 255]).collect() }
}

impl Visual {
    /// Level of `n` bands from 0 to 1, from 30 Hz to 18 kHz.
    fn spectrum(&mut self, data: &[[f32; 2]], rate: f32, n: usize, dt: f32) {
        if self.window.len() != N {
            // Hann: keeps neighbouring tones apart.
            self.window = (0..N).map(|i| 0.5 - 0.5 * (i as f32 / N as f32 * std::f32::consts::TAU).cos()).collect();
        }
        let mut re: Vec<f32> = self.window.iter().enumerate().map(|(i, w)| data.get(i).map_or(0.0, |s| (s[0] + s[1]) * 0.5) * w).collect();
        let mut im = vec![0.0; N];
        fft(&mut re, &mut im);
        let b: Vec<f32> = re.iter().zip(&im).map(|(r, i)| r.hypot(*i)).collect();
        self.bars.resize(n, 0.0);
        self.peaks.resize(n, (0.0, 0.0));
        let (lo, hi) = (30f32, 18000f32.min(rate * 0.48));
        let edge = |i: usize| lo * (hi / lo).powf(i as f32 / n as f32) * N as f32 / rate;
        for i in 0..n {
            let (a, z) = (edge(i), edge(i + 1));
            // Low bands are narrower than the resolution; read between the lines there.
            let mag = if z - a < 1.5 {
                let m = (a + z) / 2.0;
                let k = m as usize;
                let f = m - k as f32;
                b[k] * (1.0 - f) + b[k + 1] * f
            } else {
                b[a as usize..=(z as usize).min(N / 2)].iter().copied().fold(0.0, f32::max)
            };
            // A full-scale tone gives N/4. Music falls off towards the top; lift it a little.
            let db = 20.0 * (mag / (N as f32 / 4.0)).max(1e-6).log10() + 3.0 * ((a * rate / N as f32) / 1000.0).max(0.03).log2().clamp(-3.0, 4.0);
            let v = ((db + 66.0) / 62.0).clamp(0.0, 1.0);
            let bar = &mut self.bars[i];
            *bar = if v > *bar { *bar + (v - *bar) * (dt * 28.0).min(1.0) } else { (*bar - dt * 1.5).max(v) };
            let p = &mut self.peaks[i];
            if *bar >= p.0 {
                *p = (*bar, 0.0);
            } else {
                p.1 += dt;
                if p.1 > 0.45 {
                    p.0 -= dt * (p.1 - 0.45) * 1.6;
                }
            }
        }
    }

    /// `inner` is the radius of what the radial view surrounds.
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, kind: Visualizer, sink: Option<&Sink>, playing: bool, inner: f32) {
        if kind == Visualizer::Off || rect.width() < 20.0 || rect.height() < 10.0 {
            return;
        }
        if self.kind != Some(kind) {
            self.kind = Some(kind);
            self.bars.clear();
            self.peaks.clear();
        }
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let rate = sink.map_or(48000.0, |s| s.rate as f32);
        // Show what is heard now, not what is on its way to the speakers.
        let data = sink.filter(|_| playing).map(|s| s.scope.latest(N, (s.latency() * rate as f64) as usize)).unwrap_or_default();
        let p = pal(ui);
        let light = lerp_color(p.accent, Color32::WHITE, 0.45);
        let paint = ui.painter_at(rect);
        match kind {
            Visualizer::Spectrum => {
                let n = ((rect.width() / 11.0) as usize).clamp(12, 96);
                self.spectrum(&data, rate, n, dt);
                let w = rect.width() / n as f32;
                for (i, (b, pk)) in self.bars.iter().zip(&self.peaks).enumerate() {
                    let x = rect.left() + i as f32 * w;
                    let h = (b * rect.height()).max(2.0);
                    let r = Rect::from_min_max(pos2(x + w * 0.16, rect.bottom() - h), pos2(x + w * 0.84, rect.bottom()));
                    gradient(&paint, r, lerp_color(p.accent, light, *b), p.accent.gamma_multiply(0.75), (w * 0.3).min(4.0));
                    if pk.0 > 0.02 {
                        let y = rect.bottom() - pk.0 * rect.height();
                        paint.rect_filled(Rect::from_min_max(pos2(r.left(), y - 3.0), pos2(r.right(), y - 1.0)), 1.0, light.gamma_multiply(0.8));
                    }
                }
            }
            Visualizer::Scope => {
                // Start at a rising zero crossing, so that the wave stands still.
                let show = (rate * 0.03) as usize;
                let mono: Vec<f32> = data.iter().map(|s| (s[0] + s[1]) * 0.5).collect();
                let end = mono.len().saturating_sub(show);
                let from = (end.saturating_sub((rate * 0.04) as usize)..end).max_by(|a, b| {
                    let k = |i: usize| if i > 0 && mono[i - 1] < 0.0 && mono[i] >= 0.0 { mono[i..(i + 40).min(mono.len())].iter().sum::<f32>() } else { -1.0 };
                    k(*a).total_cmp(&k(*b))
                });
                let m = (rect.width() / 1.5) as usize;
                let pts: Vec<Pos2> = (0..=m)
                    .map(|i| {
                        let t = i as f32 / m as f32;
                        let v = from.and_then(|f| mono.get(f + (t * (show - 1) as f32) as usize)).copied().unwrap_or(0.0);
                        // Fades at the ends.
                        let v = v * (t * std::f32::consts::PI).sin().max(0.0).powf(0.4);
                        pos2(lerp(rect.left()..=rect.right(), t), rect.center().y - v.clamp(-1.0, 1.0) * rect.height() * 0.48)
                    })
                    .collect();
                paint.add(PathShape { points: pts.clone(), closed: false, fill: Color32::TRANSPARENT, stroke: PathStroke::new(7.0, p.accent.gamma_multiply(0.22)) });
                paint.add(PathShape { points: pts, closed: false, fill: Color32::TRANSPARENT, stroke: PathStroke::new(2.2, light) });
            }
            Visualizer::Vu => {
                let last = &data[data.len().saturating_sub((rate * 0.05) as usize)..];
                let row = (rect.height() / 2.0).min(26.0);
                for c in 0..2 {
                    let rms = (last.iter().map(|s| s[c] * s[c]).sum::<f32>() / last.len().max(1) as f32).sqrt();
                    let peak = last.iter().map(|s| s[c].abs()).fold(0.0, f32::max);
                    let unit = |v: f32| ((20.0 * v.max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
                    let l = &mut self.levels[c];
                    l.0 = unit(rms).max(l.0 - dt * 0.8);
                    l.1 = unit(peak).max(l.1 - dt * 0.35);
                    let y = rect.center().y + (c as f32 - 1.0) * row;
                    let r = Rect::from_min_max(pos2(rect.left(), y + 4.0), pos2(rect.right(), y + row - 4.0));
                    paint.rect_filled(r, 4.0, p.raised);
                    let steps = 60;
                    for i in 0..(l.0 * steps as f32) as usize {
                        let t = i as f32 / steps as f32;
                        let col = if t > 0.95 { super::theme::DANGER } else if t > 0.8 { Color32::from_rgb(245, 190, 70) } else { p.accent };
                        let w = r.width() / steps as f32;
                        paint.rect_filled(Rect::from_min_size(pos2(r.left() + i as f32 * w, r.top()), vec2(w * 0.72, r.height())), 1.5, col);
                    }
                    let x = r.left() + r.width() * l.1;
                    paint.rect_filled(Rect::from_min_max(pos2(x - 2.0, r.top()), pos2(x, r.bottom())), 1.0, light);
                }
            }
            Visualizer::Radial => {
                let n = 96;
                self.spectrum(&data, rate, n / 2, dt);
                let c = rect.center();
                let (r0, room) = (inner, (rect.width().min(rect.height()) / 2.0 - inner).max(8.0));
                for i in 0..n {
                    // The left half mirrors the right one; low notes are at the bottom.
                    let k = if i < n / 2 { i } else { n - 1 - i };
                    let b = self.bars[k];
                    let a = (i as f32 + 0.5) / n as f32 * std::f32::consts::TAU + std::f32::consts::FRAC_PI_2;
                    let d = vec2(a.cos(), a.sin());
                    let w = (r0 * std::f32::consts::TAU / n as f32 * 0.55).max(2.0);
                    paint.line_segment([c + d * (r0 + 6.0), c + d * (r0 + 8.0 + b * room)], Stroke::new(w, lerp_color(p.accent, light, b)));
                }
            }
            Visualizer::Aurora => {
                const M: usize = 14;
                self.spectrum(&data, rate, M * 3, dt);
                let time = ui.input(|i| i.time) as f32;
                for (layer, (hue, deep)) in [(0.0, 1.0), (0.09, 0.78), (-0.1, 0.6)].into_iter().enumerate() {
                    let mut h = ecolor::Hsva::from(p.accent);
                    h.h = (h.h + hue).rem_euclid(1.0);
                    let col = Color32::from(h);
                    let raw = |i: usize| self.bars[i.min(M - 1) * 3 + layer];
                    // Neighbours lift each other, which turns peaks into waves.
                    let band = |i: usize| 0.22 * raw(i.saturating_sub(1)) + 0.56 * raw(i) + 0.22 * raw(i + 1);
                    let steps = 90;
                    let mut m = Mesh::default();
                    for s in 0..=steps {
                        let t = s as f32 / steps as f32;
                        let u = t * (M - 1) as f32;
                        let (i, f) = (u as usize, u.fract());
                        let f = f * f * (3.0 - 2.0 * f);
                        let v = band(i) * (1.0 - f) + band(i + 1) * f;
                        let drift = ((t * 5.0 + time * (0.35 + 0.13 * layer as f32) + layer as f32 * 2.0).sin() + 1.0) * 0.06;
                        let y = rect.bottom() - rect.height() * deep * (v * 0.8 + drift + 0.05);
                        let x = lerp(rect.left()..=rect.right(), t);
                        m.colored_vertex(pos2(x, y), col.gamma_multiply(0.42));
                        m.colored_vertex(pos2(x, rect.bottom()), col.gamma_multiply(0.0));
                        if s > 0 {
                            let k = s * 2;
                            m.add_triangle(k - 2, k - 1, k);
                            m.add_triangle(k - 1, k + 1, k);
                        }
                    }
                    paint.add(m);
                }
            }
            Visualizer::Off => {}
        }
        if playing || self.bars.iter().any(|b| *b > 0.01) {
            ui.ctx().request_repaint();
        }
    }
}

/// A rounded bar that changes colour from top to bottom.
fn gradient(p: &Painter, r: Rect, top: Color32, bottom: Color32, round: f32) {
    if r.height() <= round * 2.0 {
        p.rect_filled(r, round, bottom);
        return;
    }
    p.rect_filled(Rect::from_min_max(r.min, pos2(r.right(), r.top() + round * 2.0)), round, top);
    let mut m = Mesh::default();
    for (y, c) in [(r.top() + round, top), (r.bottom(), bottom)] {
        m.colored_vertex(pos2(r.left(), y), c);
        m.colored_vertex(pos2(r.right(), y), c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 3, 2);
    p.add(m);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_lights_up_its_band() {
        for f in [100.0f32, 1000.0, 8000.0] {
            let data: Vec<[f32; 2]> = (0..N).map(|i| [(i as f32 * f / 48000.0 * std::f32::consts::TAU).sin() * 0.5; 2]).collect();
            let mut v = Visual::default();
            for _ in 0..30 {
                v.spectrum(&data, 48000.0, 60, 0.016);
            }
            let top = (0..60).max_by(|a, b| v.bars[*a].total_cmp(&v.bars[*b])).unwrap();
            let want = ((f / 30.0).ln() / (18000.0f32 / 30.0).ln() * 60.0) as usize;
            assert!(top.abs_diff(want) <= 1, "{f} Hz: band {top}, not {want}");
            assert!(v.bars[top] > 0.8, "{}", v.bars[top]);
            assert!(v.bars[59] < 0.1 || f > 4000.0);
        }
    }
}
