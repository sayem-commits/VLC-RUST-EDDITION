//! Small pictures out of videos, for previews and lists.

use crate::engine::info::{Kind, MediaInfo};
use crate::engine::pixfmt;
use crate::ff::{self, Decoder, DecoderOptions, Frame, Input, Interrupt, Packet, SWS_BILINEAR, Scaler, sys};
use crate::video::color::{Color, Transfer};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Tightly packed RGBA.
#[derive(Clone)]
pub struct Still {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

pub struct Stills {
    input: Input,
    dec: Option<(usize, Decoder)>,
    pub info: MediaInfo,
    interrupt: Arc<Interrupt>,
    scaler: Scaler,
}

impl Stills {
    pub fn open(url: &str, options: &[(String, String)]) -> Option<Stills> {
        let interrupt = Arc::new(Interrupt::default());
        interrupt.arm(Some(Duration::from_secs(8)));
        let mut input = Input::open(url, None, options, interrupt.clone()).ok()?;
        input.find_streams().ok()?;
        let info = MediaInfo::read(&input, url);
        // The largest picture; some files start with a tiny one.
        let v = info.of(Kind::Video).max_by_key(|s| s.width as i64 * s.height as i64).map(|s| s.index);
        let dec = v.and_then(|i| Some((i, Decoder::open(input.stream(i), &DecoderOptions { threads: 2, skip_loop_filter: true, fast: true, ..Default::default() }).ok()?)));
        for i in 0..input.streams().len() {
            input.set_discard(i, Some(i) != v);
        }
        Some(Stills { input, dec, info, interrupt, scaler: Scaler::default() })
    }

    pub fn has_picture(&self) -> bool {
        self.dec.is_some()
    }

    /// The nearest key picture before `t`, at most `width` pixels wide.
    pub fn at(&mut self, t: f64, width: i32) -> Option<Still> {
        let (stream, dec) = self.dec.as_mut()?;
        self.interrupt.arm(Some(Duration::from_secs(6)));
        dec.flush();
        dec.set_skip(sys::AVDiscard::AVDISCARD_NONKEY);
        if self.info.seekable {
            let _ = self.input.seek(self.info.start + t);
        }
        let mut p = Packet::new();
        let mut key = None;
        for _ in 0..4000 {
            if self.input.read(&mut p).is_err() {
                break;
            }
            if p.stream() != *stream {
                continue;
            }
            if !p.is_key() && key.is_none() {
                continue;
            }
            key = Some(());
            if dec.send(Some(&p)).is_err() {
                continue;
            }
            // Asking for the end makes the decoder hand out what it has at once.
            let _ = dec.send(None);
            let f = dec.receive();
            dec.flush();
            if let Ok(f) = f {
                return self.small(f, width);
            }
        }
        None
    }

    fn small(&mut self, f: Frame, width: i32) -> Option<Still> {
        let s = self.dec.as_ref().and_then(|(i, _)| self.info.stream(*i)).cloned().unwrap_or_default();
        shrink(&mut self.scaler, &f, s.sar, s.rotation, width)
    }

    /// Something to stand for the whole file: its cover, or a picture from near the beginning.
    pub fn poster(&mut self, width: i32) -> Option<Still> {
        if let Some(c) = self.info.cover.clone()
            && let Ok(f) = ff::decode_image(&c)
        {
            return shrink(&mut self.scaler, &f, 1.0, 0, width);
        }
        let d = self.info.duration.unwrap_or(0.0);
        // Skip black openings, but not forever.
        let mut best: Option<(f32, Still)> = None;
        for part in [0.15, 0.3, 0.45, 0.05] {
            let Some(s) = self.at(d * part, width) else { continue };
            let v = variety(&s);
            if v > 24.0 {
                return Some(s);
            }
            if best.as_ref().is_none_or(|b| v > b.0) {
                best = Some((v, s));
            }
            if d <= 0.0 {
                break;
            }
        }
        best.map(|b| b.1)
    }
}

/// How much brightness varies: near zero for blank pictures.
fn variety(s: &Still) -> f32 {
    let n = (s.w * s.h).max(1) as f32;
    let y = || s.rgba.chunks_exact(4).map(|p| 0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32);
    let mean = y().sum::<f32>() / n;
    (y().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n).sqrt()
}

pub fn shrink(sc: &mut Scaler, f: &Frame, sar: f64, rotation: i32, width: i32) -> Option<Still> {
    let sar = if sar > 0.0 { sar } else { 1.0 };
    let (dw, dh) = (f.width() as f64 * sar, f.height() as f64);
    let turned = rotation % 180 != 0;
    // `width` is that of the upright picture.
    let k = (width as f64 / if turned { dh } else { dw }).min(1.0);
    let (w, h) = (((dw * k).round() as i32).max(2), ((dh * k).round() as i32).max(2));
    let plan = pixfmt::plan(f.pix_fmt());
    let color = plan.as_ref().map(|p| Color::of(f, p)).filter(|c| c.hdr());
    let mut rgba = match color {
        None => {
            let g = sc.convert(f, sys::AVPixelFormat::AV_PIX_FMT_RGBA, w, h, SWS_BILINEAR).ok()?;
            let (d, st) = g.plane(0, h as usize)?;
            (0..h as usize).flat_map(|y| d[y * st..][..w as usize * 4].iter().copied()).collect()
        }
        Some(c) => {
            let g = sc.convert(f, sys::AVPixelFormat::AV_PIX_FMT_RGBA64LE, w, h, SWS_BILINEAR).ok()?;
            let (d, st) = g.plane(0, h as usize)?;
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h as usize {
                for p in d[y * st..][..w as usize * 8].chunks_exact(8) {
                    let e = [0, 2, 4].map(|i| u16::from_le_bytes([p[i], p[i + 1]]) as f32 / 65535.0);
                    out.extend_from_slice(&tone(&c, e));
                    out.push(255);
                }
            }
            out
        }
    };
    let (mut w, mut h) = (w as u32, h as u32);
    for _ in 0..rotation.rem_euclid(360) / 90 {
        let mut o = vec![0; rgba.len()];
        for y in 0..h {
            for x in 0..w {
                let (a, b) = ((y * w + x) as usize * 4, (x * h + (h - 1 - y)) as usize * 4);
                o[b..b + 4].copy_from_slice(&rgba[a..a + 4]);
            }
        }
        rgba = o;
        (w, h) = (h, w);
    }
    Some(Still { w, h, rgba })
}

/// `tone` as a table of `n` steps per colour, in the format of Adobe's .cube files.
pub fn tone_table(c: &Color, n: usize) -> String {
    let mut s = format!("LUT_3D_SIZE {n}\n");
    let k = |i: usize| i as f32 / (n - 1) as f32;
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let o = tone_f(c, [k(r), k(g), k(b)]);
                s += &format!("{:.6} {:.6} {:.6}\n", o[0], o[1], o[2]);
            }
        }
    }
    s
}

fn tone(c: &Color, e: [f32; 3]) -> [u8; 3] {
    tone_f(c, e).map(|v| (v * 255.0 + 0.5) as u8)
}

/// HDR to an ordinary screen; simpler than the player's own way, but good enough at this size.
fn tone_f(c: &Color, e: [f32; 3]) -> [f32; 3] {
    let nits = match c.transfer {
        Transfer::Hlg => {
            let s = e.map(|v| if v <= 0.5 { v * v / 3.0 } else { (((v - 0.559_910_7) / 0.178_832_77).exp() + 0.284_668_92) / 12.0 });
            let y = (0.2627 * s[0] + 0.678 * s[1] + 0.0593 * s[2]).max(1e-6);
            s.map(|v| 1000.0 * y.powf(0.2) * v)
        }
        _ => e.map(|v| {
            let p = v.powf(1.0 / 78.84375);
            10000.0 * ((p - 0.835_937_5).max(0.0) / (18.851_562 - 18.6875 * p)).powf(1.0 / 0.159_301_76)
        }),
    };
    let v = nits.map(|n| n / 203.0);
    let g = c.gamut.unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    let l = [0, 1, 2].map(|i| (g[i * 3] * v[0] + g[i * 3 + 1] * v[1] + g[i * 3 + 2] * v[2]).max(0.0));
    let m = l[0].max(l[1]).max(l[2]);
    // Leaves the lower half as it is and rolls off above.
    let k = if m > 0.5 { (0.5 + 0.5 * (1.0 - (-(m - 0.5) / 0.5).exp())) / m } else { 1.0 };
    l.map(|x| (x * k).min(1.0).powf(1.0 / 2.2))
}

/// Loads a picture file.
pub fn load(p: &Path, width: i32) -> Option<Still> {
    let mut s = Stills::open(&p.to_string_lossy(), &[])?;
    s.at(0.0, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning() {
        let mut f = Frame::video(sys::AVPixelFormat::AV_PIX_FMT_RGBA, 8, 4).unwrap();
        let (d, st) = f.plane_mut(0, 4).unwrap();
        d.fill(0);
        // Red in the top left corner.
        for y in 0..2 {
            for x in 0..4 {
                d[y * st + x * 4..][..4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let s = shrink(&mut Scaler::default(), &f, 1.0, 90, 100).unwrap();
        assert_eq!((s.w, s.h), (4, 8));
        assert!(s.rgba[3 * 4] > 200, "a quarter turn moves it to the top right");
        assert!(s.rgba[0] < 50);
    }
}
