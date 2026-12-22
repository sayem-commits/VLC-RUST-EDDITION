//! How to turn the stored values of a picture into colours.

use crate::engine::pixfmt::Plan;
use crate::ff::{self, Frame, sys};

pub type Mat = [f32; 9];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Transfer {
    Sdr,
    Pq,
    Hlg,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    /// RGB = `m` × stored values + `b`; rows first.
    pub m: Mat,
    pub b: [f32; 3],
    pub transfer: Transfer,
    /// Linear light to BT.709, unless it already is.
    pub gamut: Option<Mat>,
    /// Brightest point of HDR pictures in nits.
    pub peak: f32,
    /// How far the colour samples lie from the middle of the pixels they cover, in luma pixels.
    pub chroma: [f32; 2],
}

fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut r = [0.0; 9];
    for i in 0..3 {
        for j in 0..3 {
            r[i * 3 + j] = (0..3).map(|k| a[i * 3 + k] * b[k * 3 + j]).sum();
        }
    }
    r
}

fn inverse(m: &Mat) -> Mat {
    let c = |a: usize, b: usize, c: usize, d: usize| m[a] * m[d] - m[b] * m[c];
    let (a, b, d) = (c(4, 5, 7, 8), -c(3, 5, 6, 8), c(3, 4, 6, 7));
    let det = m[0] * a + m[1] * b + m[2] * d;
    let r = [a, -c(1, 2, 7, 8), c(1, 2, 4, 5), b, c(0, 2, 6, 8), -c(0, 2, 3, 5), d, -c(0, 1, 6, 7), c(0, 1, 3, 4)];
    r.map(|x| x / det)
}

/// RGB to XYZ for primaries given as x and y of red, green, blue and white.
fn to_xyz(p: [[f32; 2]; 4]) -> Mat {
    let xyz = p.map(|[x, y]| [x / y, 1.0, (1.0 - x - y) / y]);
    let m = [xyz[0][0], xyz[1][0], xyz[2][0], xyz[0][1], xyz[1][1], xyz[2][1], xyz[0][2], xyz[1][2], xyz[2][2]];
    let i = inverse(&m);
    let w = xyz[3];
    let s = [0, 1, 2].map(|r| i[r * 3] * w[0] + i[r * 3 + 1] * w[1] + i[r * 3 + 2] * w[2]);
    let mut o = m;
    for r in 0..3 {
        for c in 0..3 {
            o[r * 3 + c] *= s[c];
        }
    }
    o
}

const D65: [f32; 2] = [0.3127, 0.3290];
const BT709: [[f32; 2]; 4] = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06], D65];
const BT2020: [[f32; 2]; 4] = [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046], D65];
const P3: [[f32; 2]; 4] = [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060], D65];

fn gamut(p: sys::AVColorPrimaries) -> Option<Mat> {
    use sys::AVColorPrimaries as C;
    let from = match p {
        C::AVCOL_PRI_BT2020 => BT2020,
        C::AVCOL_PRI_SMPTE432 | C::AVCOL_PRI_SMPTE431 => P3,
        _ => return None,
    };
    Some(mul(&inverse(&to_xyz(BT709)), &to_xyz(from)))
}

/// Brightest value the picture was made for.
fn peak(f: &Frame) -> f32 {
    use sys::AVFrameSideDataType as S;
    let u = |d: &[u8], at: usize| d.get(at..at + 4).map_or(0, |b| i32::from_ne_bytes(b.try_into().unwrap()));
    // Structures of FFmpeg that the bindings lack: a light level is two integers, and the
    // mastering display ends with its luminance range and two flags.
    if let Some(d) = f.side_data(S::AV_FRAME_DATA_CONTENT_LIGHT_LEVEL)
        && let v @ 100..=10000 = u(d, 0)
    {
        return v as f32;
    }
    if let Some(d) = f.side_data(S::AV_FRAME_DATA_MASTERING_DISPLAY_METADATA)
        && d.len() >= 88
        && u(d, 84) != 0
        && u(d, 76) != 0
    {
        let v = u(d, 72) as f32 / u(d, 76) as f32;
        if (100.0..=10000.0).contains(&v) {
            return v;
        }
    }
    1000.0
}

impl Color {
    pub fn of(f: &Frame, p: &Plan) -> Color {
        use sys::AVChromaLocation as L;
        use sys::AVColorSpace as S;
        use sys::AVColorTransferCharacteristic as T;
        let r = f.raw();
        let max = ((1u32 << p.depth) - 1) as f32;
        let unit = (1u32 << (p.depth - 8)) as f32;
        let jpeg = r.chroma_location == L::AVCHROMA_LOC_UNSPECIFIED && ff::is_yuvj(f.pix_fmt());
        let full = ff::full_range(f);
        // Stored value to 0–1 for luma, and to ±½ for colour differences.
        let (yo, ys, co, cs) = if full { (0.0, 1.0, (128.0 * unit) / max, 1.0) } else { (16.0 * unit / max, max / (219.0 * unit), 128.0 * unit / max, max / (224.0 * unit)) };
        let transfer = match r.color_trc {
            T::AVCOL_TRC_SMPTE2084 => Transfer::Pq,
            T::AVCOL_TRC_ARIB_STD_B67 => Transfer::Hlg,
            _ => Transfer::Sdr,
        };
        let (m, b) = if p.rgb {
            ([ys, 0.0, 0.0, 0.0, ys, 0.0, 0.0, 0.0, ys], [-yo * ys; 3])
        } else {
            let k = match r.colorspace {
                S::AVCOL_SPC_BT709 => (0.2126, 0.0722),
                S::AVCOL_SPC_BT470BG | S::AVCOL_SPC_SMPTE170M => (0.299, 0.114),
                S::AVCOL_SPC_BT2020_NCL | S::AVCOL_SPC_BT2020_CL => (0.2627, 0.0593),
                S::AVCOL_SPC_SMPTE240M => (0.212, 0.087),
                S::AVCOL_SPC_FCC => (0.30, 0.11),
                _ if transfer != Transfer::Sdr || r.color_primaries == sys::AVColorPrimaries::AVCOL_PRI_BT2020 => (0.2627, 0.0593),
                // Files that do not say follow the custom for their size.
                _ if r.height > 576 || r.width > 1024 => (0.2126, 0.0722),
                _ => (0.299, 0.114),
            };
            let m: Mat = if r.colorspace == S::AVCOL_SPC_YCGCO {
                [ys, -cs, cs, ys, cs, 0.0, ys, -cs, -cs]
            } else {
                let (kr, kb): (f32, f32) = k;
                let kg = 1.0 - kr - kb;
                [ys, 0.0, 2.0 * (1.0 - kr) * cs, ys, -2.0 * kb * (1.0 - kb) / kg * cs, -2.0 * kr * (1.0 - kr) / kg * cs, ys, 2.0 * (1.0 - kb) * cs, 0.0]
            };
            let b = [0, 1, 2].map(|i| -(m[i * 3] * yo + (m[i * 3 + 1] + m[i * 3 + 2]) * co));
            (m, b)
        };
        let sub = p.planes[p.map[1].0.max(0) as usize];
        let (left, top) = match r.chroma_location {
            L::AVCHROMA_LOC_CENTER | L::AVCHROMA_LOC_TOP | L::AVCHROMA_LOC_BOTTOM => (false, r.chroma_location == L::AVCHROMA_LOC_TOP),
            L::AVCHROMA_LOC_TOPLEFT => (true, true),
            L::AVCHROMA_LOC_LEFT | L::AVCHROMA_LOC_BOTTOMLEFT => (true, false),
            // Unknown: HDR discs use the corner, JPEG the middle, everything else the left edge.
            _ => (!jpeg, transfer != Transfer::Sdr && !jpeg),
        };
        let off = |on: bool, s: u8| if on && s > 0 { ((1u32 << s) - 1) as f32 / 2.0 } else { 0.0 };
        Color { m, b, transfer, gamut: gamut(r.color_primaries), peak: if transfer == Transfer::Pq { peak(f) } else { 1000.0 }, chroma: [off(left, sub.sx), off(top, sub.sy)] }
    }

    pub fn hdr(&self) -> bool {
        self.transfer != Transfer::Sdr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::pixfmt::plan;

    fn rgb(c: &Color, v: [f32; 3]) -> [f32; 3] {
        [0, 1, 2].map(|i| c.m[i * 3] * v[0] + c.m[i * 3 + 1] * v[1] + c.m[i * 3 + 2] * v[2] + c.b[i])
    }
    fn near(a: [f32; 3], b: [f32; 3], e: f32) {
        assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < e), "{a:?} != {b:?}");
    }

    #[test]
    fn white_black_and_red() {
        for (fmt, depth) in [(sys::AVPixelFormat::AV_PIX_FMT_YUV420P, 8), (sys::AVPixelFormat::AV_PIX_FMT_YUV420P10LE, 10)] {
            let f = Frame::video(fmt, 1920, 1080).unwrap();
            let c = Color::of(&f, &plan(fmt).unwrap());
            let (u, max) = ((1 << (depth - 8)) as f32, ((1 << depth) - 1) as f32);
            let v = |a: f32, b: f32, c: f32| [a * u / max, b * u / max, c * u / max];
            near(rgb(&c, v(16.0, 128.0, 128.0)), [0.0; 3], 1e-5);
            near(rgb(&c, v(235.0, 128.0, 128.0)), [1.0; 3], 1e-5);
            // Pure red in BT.709.
            near(rgb(&c, v(62.558, 102.332, 240.0)), [1.0, 0.0, 0.0], 0.001);
        }
    }

    #[test]
    fn primaries() {
        let g = gamut(sys::AVColorPrimaries::AVCOL_PRI_BT2020).unwrap();
        // White stays white, and the known matrix from BT.2087 comes out.
        for r in 0..3 {
            assert!((g[r * 3] + g[r * 3 + 1] + g[r * 3 + 2] - 1.0).abs() < 1e-3);
        }
        near([g[0], g[1], g[2]], [1.6605, -0.5876, -0.0728], 0.002);
    }
}
