//! Which pixel formats the GPU can take as they are, and how to read them.

use crate::ff::{self, sys};
use sys::AVPixelFormat as P;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Plane {
    /// Channels per texel: 1 to 4.
    pub channels: u8,
    /// Bytes per channel: 1 or 2.
    pub bytes: u8,
    /// Subsampling as shifts.
    pub sx: u8,
    pub sy: u8,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Plan {
    pub planes: [Plane; 4],
    pub count: usize,
    /// Plane and channel of each component (Y U V A, or R G B A). −1 if absent.
    pub map: [(i8, i8); 4],
    /// Brings a sampled value to 0–1 of the component's own range.
    pub scale: f32,
    pub rgb: bool,
    pub alpha: bool,
    pub depth: u8,
}

/// Length of a plane that is `shift` times halved.
pub fn subsampled(n: i32, shift: u8) -> i32 {
    (n + (1 << shift) - 1) >> shift
}

/// XYZ formats, as used by digital cinema. FFmpeg before 8.0 has no flag for them.
fn is_xyz(d: &sys::AVPixFmtDescriptor) -> bool {
    ff::cstr(d.name).starts_with("xyz")
}

/// `None` if the format must be converted first.
pub fn plan(f: P) -> Option<Plan> {
    let d = ff::pix_desc(f)?;
    let bad = (sys::AV_PIX_FMT_FLAG_BE | sys::AV_PIX_FMT_FLAG_PAL | sys::AV_PIX_FMT_FLAG_BITSTREAM | sys::AV_PIX_FMT_FLAG_HWACCEL | sys::AV_PIX_FMT_FLAG_BAYER) as u64
        | sys::AV_PIX_FMT_FLAG_FLOAT as u64;
    if d.flags & bad != 0 || is_xyz(d) || d.nb_components == 0 || d.log2_chroma_w > 2 || d.log2_chroma_h > 2 {
        return None;
    }
    let n = d.nb_components as usize;
    let c = &d.comp[..n];
    let bytes = if c[0].depth > 8 || c[0].shift > 0 { 2 } else { 1 };
    let mut p = Plan {
        map: [(-1, 0); 4],
        rgb: d.flags & sys::AV_PIX_FMT_FLAG_RGB as u64 != 0,
        alpha: d.flags & sys::AV_PIX_FMT_FLAG_ALPHA as u64 != 0,
        depth: c[0].depth as u8,
        scale: if bytes == 1 { 1.0 } else { 65535.0 / (((1u32 << c[0].depth) - 1) as f32 * (1u32 << c[0].shift) as f32) },
        ..Default::default()
    };
    for (i, x) in c.iter().enumerate() {
        if x.depth != c[0].depth || x.shift != c[0].shift || x.depth < 8 || x.step % bytes != 0 || x.offset % bytes != 0 || x.plane > 3 {
            return None;
        }
        let ch = x.step / bytes;
        if !(1..=4).contains(&ch) {
            return None;
        }
        let chroma = !p.rgb && (i == 1 || i == 2) && n >= 3;
        let pl = Plane {
            channels: ch as u8,
            bytes: bytes as u8,
            sx: if chroma { d.log2_chroma_w } else { 0 },
            sy: if chroma { d.log2_chroma_h } else { 0 },
        };
        let at = x.plane as usize;
        // Packed 4:2:2 mixes two resolutions in one plane.
        if at < p.count && p.planes[at].channels != 0 && p.planes[at] != pl {
            return None;
        }
        p.planes[at] = pl;
        p.count = p.count.max(at + 1);
        p.map[i] = (at as i8, (x.offset / bytes) as i8);
    }
    if n == 2 {
        // Grey with alpha.
        p.map[3] = p.map[1];
        p.map[1] = (-1, 0);
    }
    Some(p)
}

/// The closest format that can be shown directly.
pub fn substitute(f: P) -> P {
    let Some(d) = ff::pix_desc(f) else { return P::AV_PIX_FMT_YUV420P };
    let deep = d.comp[0].depth > 8;
    if d.flags & (sys::AV_PIX_FMT_FLAG_ALPHA | sys::AV_PIX_FMT_FLAG_PAL) as u64 != 0 {
        return if deep { P::AV_PIX_FMT_RGBA64LE } else { P::AV_PIX_FMT_RGBA };
    }
    if d.flags & (sys::AV_PIX_FMT_FLAG_RGB | sys::AV_PIX_FMT_FLAG_BAYER) as u64 != 0 || is_xyz(d) {
        return if deep { P::AV_PIX_FMT_RGB48LE } else { P::AV_PIX_FMT_RGB24 };
    }
    match (d.nb_components, d.log2_chroma_w, d.log2_chroma_h, deep) {
        (1, .., false) => P::AV_PIX_FMT_GRAY8,
        (1, .., true) => P::AV_PIX_FMT_GRAY16LE,
        (_, 1, 1, false) => P::AV_PIX_FMT_YUV420P,
        (_, 1, 1, true) => P::AV_PIX_FMT_YUV420P16LE,
        (_, 1, 0, false) => P::AV_PIX_FMT_YUV422P,
        (_, 1, 0, true) => P::AV_PIX_FMT_YUV422P16LE,
        (_, _, _, false) => P::AV_PIX_FMT_YUV444P,
        (_, _, _, true) => P::AV_PIX_FMT_YUV444P16LE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_formats_need_no_conversion() {
        for n in ["yuv420p", "yuvj420p", "yuv422p", "yuv444p", "yuv420p10le", "yuv422p10le", "yuv444p12le", "nv12", "nv21", "p010le", "p016le", "gbrp", "gbrp10le", "rgb24", "bgr24", "rgba", "bgra", "rgb0", "gray", "gray10le", "yuva420p", "yuv410p", "yuv411p", "rgb48le"] {
            assert!(plan(ff::pix_fmt_by_name(n)).is_some(), "{n}");
        }
        for n in ["yuyv422", "pal8", "monob", "yuv420p10be", "xyz12le", "bayer_rggb8", "rgb565le", "x2rgb10le", "gbrpf32le"] {
            let f = ff::pix_fmt_by_name(n);
            assert!(plan(f).is_none(), "{n}");
            assert!(plan(substitute(f)).is_some(), "{n}");
        }
    }

    #[test]
    fn component_layout() {
        let p = plan(P::AV_PIX_FMT_P010LE).unwrap();
        assert_eq!(p.map[..3], [(0, 0), (1, 0), (1, 1)]);
        assert_eq!((p.planes[1].channels, p.planes[1].sx, p.planes[1].sy), (2, 1, 1));
        // 1023 stored in the high bits reads as exactly 1.
        assert!(((1023 << 6) as f32 / 65535.0 * p.scale - 1.0).abs() < 1e-6);
        let p = plan(P::AV_PIX_FMT_YUV420P10LE).unwrap();
        assert!((1023.0 / 65535.0 * p.scale - 1.0).abs() < 1e-6);
        assert_eq!(plan(P::AV_PIX_FMT_NV21).unwrap().map[..3], [(0, 0), (1, 1), (1, 0)]);
        assert_eq!(plan(P::AV_PIX_FMT_BGRA).unwrap().map, [(0, 2), (0, 1), (0, 0), (0, 3)]);
        assert_eq!(plan(P::AV_PIX_FMT_GBRP).unwrap().map[..3], [(2, 0), (0, 0), (1, 0)]);
    }
}
