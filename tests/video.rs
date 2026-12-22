//! Measures what the graphics card is told to draw, on a software OpenGL.

#[path = "common/screen.rs"]
mod screen;

use screen::Screen;
use vlcr::engine::pixfmt;
use vlcr::ff::{Frame, SWS_ACCURATE_RND, SWS_BICUBIC, SWS_FULL_CHR_H_INT, Scaler, pix_fmt_by_name, sys};
use vlcr::settings::{Distort, Look, Scaler as Filter, Stereo3d, ToneMap};
use vlcr::subtitle::render::Image;
use vlcr::video::{Placement, Quality, gl::Renderer};

fn rgb_frame(w: i32, h: i32, f: impl Fn(i32, i32) -> [u8; 3]) -> Frame {
    let mut o = Frame::video(sys::AVPixelFormat::AV_PIX_FMT_RGB24, w, h).unwrap();
    let (d, st) = o.plane_mut(0, h as usize).unwrap();
    for y in 0..h {
        for x in 0..w {
            d[y as usize * st + x as usize * 3..][..3].copy_from_slice(&f(x, y));
        }
    }
    o
}

/// Large blocks of saturated and mixed colours.
fn blocks(x: i32, y: i32) -> [u8; 3] {
    let c = [[255, 255, 255], [0, 0, 0], [255, 0, 0], [0, 255, 0], [0, 0, 255], [200, 120, 40], [30, 90, 210], [128, 128, 128], [255, 255, 0], [16, 235, 200], [90, 20, 60], [240, 200, 180]];
    c[(x / 40 + y / 40 * 4) as usize % 12]
}

fn draw(s: &Screen, r: &mut Renderer, place: &Placement, q: &Quality) {
    s.clear();
    r.draw([0, 0, s.w as i32, s.h as i32], place, q, 0.0);
}
fn fill(s: &Screen) -> Placement {
    Placement { rect: [0.0, 0.0, s.w as f32, s.h as f32], ..Default::default() }
}
fn diff(a: [u8; 3], b: [u8; 3]) -> i32 {
    a.iter().zip(b).map(|(a, b)| (*a as i32 - b as i32).abs()).max().unwrap()
}

#[test]
fn colours_of_all_layouts() {
    let Some(s) = Screen::open(160, 120) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    println!("{}", r.driver());
    let src = rgb_frame(160, 120, blocks);
    let names = [
        "yuv420p", "yuvj420p", "yuv422p", "yuv444p", "yuv410p", "yuv411p", "nv12", "nv21", "nv16", "yuv420p10le", "yuv422p10le", "yuv444p12le", "yuv420p16le", "p010le", "p016le", "gbrp", "gbrp10le", "rgb24", "bgr24", "rgba", "bgra", "argb", "abgr", "rgb0", "rgb48le",
        "rgba64le", "yuva420p", "yuyv422", "rgb565le", "gbrpf32le", "yuv420p10be",
    ];
    for name in names {
        let fmt = pix_fmt_by_name(name);
        let direct = pixfmt::plan(fmt).is_some();
        let f = Scaler::default().convert(&src, fmt, 160, 120, SWS_BICUBIC | SWS_ACCURATE_RND | SWS_FULL_CHR_H_INT).unwrap();
        for scaler in [Filter::Bilinear, Filter::Bicubic] {
            r.upload(&f).unwrap();
            draw(&s, &mut r, &fill(&s), &Quality { scaler, ..Default::default() });
            // Reduced colour resolution only blurs the borders of the blocks.
            let worst = (0..12).map(|i| (20 + i % 4 * 40, 20 + i / 4 * 40)).map(|(x, y)| diff(s.at(x, y), blocks(x as i32, y as i32))).max().unwrap();
            println!("{name:12} direct {direct:5} {scaler:?} off by {worst}");
            let allowed = if name == "rgb565le" { 8 } else if name.starts_with("yuv") && !name.contains("1") || name.starts_with("nv") || name.contains("420p") || name.contains("41") || name.contains("yuva") { 3 } else { 2 };
            assert!(worst <= allowed, "{name}");
        }
    }
}

#[test]
fn rgb_is_exact() {
    let Some(s) = Screen::open(97, 61) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    let f = |x: i32, y: i32| [(x * 37 + y * 11) as u8, (x * 5 + y * 71) as u8, (x * y) as u8];
    r.upload(&rgb_frame(97, 61, f)).unwrap();
    for scaler in [Filter::Bilinear, Filter::Bicubic, Filter::Lanczos] {
        draw(&s, &mut r, &fill(&s), &Quality { scaler, ..Default::default() });
        for y in 0..61 {
            for x in 0..97 {
                assert_eq!(s.at(x, y), f(x as i32, y as i32), "{scaler:?} {x} {y}");
            }
        }
    }
}

#[test]
fn turning_and_mirroring() {
    let Some(s) = Screen::open(120, 120) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    let (red, green, blue, white) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]);
    // Red and green on top, blue and white below.
    let f = rgb_frame(80, 60, |x, y| [[red, green], [blue, white]][(y / 30) as usize][(x / 40) as usize]);
    let want = |turns: u8, h: bool, v: bool| {
        let mut c = [red, green, blue, white];
        for _ in 0..turns {
            c = [c[2], c[0], c[3], c[1]];
        }
        if h {
            c = [c[1], c[0], c[3], c[2]];
        }
        if v {
            c = [c[2], c[3], c[0], c[1]];
        }
        c
    };
    for fmt in ["rgb24", "yuv420p"] {
        let f = Scaler::default().convert(&f, pix_fmt_by_name(fmt), 80, 60, SWS_BICUBIC | SWS_ACCURATE_RND).unwrap();
        r.upload(&f).unwrap();
        for scaler in [Filter::Bilinear, Filter::Lanczos] {
            for turns in 0..4u8 {
                for (h, v) in [(false, false), (true, false), (false, true), (true, true)] {
                    let (w, hh) = if turns % 2 == 1 { (60.0, 80.0) } else { (80.0, 60.0) };
                    for k in [1.0f32, 1.37] {
                        let p = Placement { rect: [5.0, 7.0, w * k, hh * k], turns, flip_h: h, flip_v: v, ..Default::default() };
                        draw(&s, &mut r, &p, &Quality { scaler, ..Default::default() });
                        for (i, c) in want(turns, h, v).into_iter().enumerate() {
                            let at = (5.0 + w * k * (0.25 + 0.5 * (i % 2) as f32), 7.0 + hh * k * (0.25 + 0.5 * (i / 2) as f32));
                            let got = s.at(at.0 as usize, at.1 as usize);
                            assert!(diff(got, c) <= 3, "{fmt} {scaler:?} turns {turns} mirrored {h} {v} scale {k}: {got:?} instead of {c:?}");
                        }
                        // Nothing outside.
                        assert_eq!(s.at(2, 2), [0; 3]);
                        assert_eq!(s.at((5.0 + w * k) as usize + 3, 20), [0; 3]);
                    }
                }
            }
        }
    }
}

#[test]
fn scaling_follows_the_picture() {
    let Some(s) = Screen::open(300, 200) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    let f = |x: f32, y: f32| 128.0 + 50.0 * (x * 9.0).sin() + 40.0 * (y * 7.0).cos();
    for (w, h, most) in [(100, 80, 0.9), (150, 100, 0.8), (601, 397, 0.8), (1200, 800, 0.8)] {
        let g = |x: i32, y: i32| [f((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32).round() as u8; 3];
        r.upload(&rgb_frame(w, h, g)).unwrap();
        for scaler in [Filter::Bilinear, Filter::Bicubic, Filter::Lanczos] {
            draw(&s, &mut r, &fill(&s), &Quality { scaler, ..Default::default() });
            let mut sum = 0.0;
            for y in 8..192 {
                for x in 8..292 {
                    let e = s.at(x, y)[1] as f32 - f((x as f32 + 0.5) / 300.0, (y as f32 + 0.5) / 200.0);
                    sum += e * e;
                }
            }
            let rms = (sum / (184.0 * 284.0)).sqrt();
            println!("{w}x{h} {scaler:?} rms {rms:.3}");
            assert!(rms < if scaler == Filter::Bilinear { 1.5 } else { most }, "{w}x{h} {scaler:?} {rms}");
        }
    }
}

#[test]
fn shrinking_keeps_the_brightness() {
    let Some(s) = Screen::open(100, 100) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    // Half the light of white is not half its value.
    r.upload(&rgb_frame(300, 300, |x, y| [((x + y) % 2 * 255) as u8; 3])).unwrap();
    for scaler in [Filter::Bicubic, Filter::Lanczos] {
        draw(&s, &mut r, &fill(&s), &Quality { scaler, ..Default::default() });
        let v = s.at(50, 50)[0] as i32;
        assert!((v - 186).abs() <= 3, "{scaler:?}: {v}");
    }
}

/// The fast way may lose fine detail, but not the place or the colours of the picture.
#[test]
fn drawing_in_one_pass_is_close() {
    let Some(s) = Screen::open(300, 180) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    let mut strain = vlcr::video::gl::Strain::default();
    for (w, h) in [(1600, 960), (600, 360), (333, 200), (160, 96)] {
        let src = rgb_frame(w, h, |x, y| blocks(x * 160 / w, y * 120 / h));
        let f = Scaler::default().convert(&src, sys::AVPixelFormat::AV_PIX_FMT_YUV420P, w, h, SWS_BICUBIC | SWS_ACCURATE_RND).unwrap();
        r.upload(&f).unwrap();
        for fast in [false, true] {
            draw(&s, &mut r, &fill(&s), &Quality { fast, ..Default::default() });
            for (x, y) in (0..12).map(|i| (37 + i % 4 * 75, 30 + i / 4 * 60)) {
                let d = diff(s.at(x, y), blocks(x as i32 * 160 / 300, y as i32 * 120 / 180));
                assert!(d <= 4, "{w}x{h} fast {fast} at {x},{y}: off by {d}");
            }
        }
        // With all the time in the world nothing is late.
        for _ in 0..40 {
            draw(&s, &mut r, &fill(&s), &Quality::default());
            assert!(!strain.too_much(&s.gl));
            unsafe { eframe::glow::HasContext::finish(&*s.gl) };
        }
    }
}

#[test]
fn zooming_shows_the_same_picture() {
    let Some(s) = Screen::open(200, 150) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    let f = |x: i32, y: i32| [(128.0 + 100.0 * (x as f32 * 0.2).sin()) as u8, (128.0 + 100.0 * (y as f32 * 0.13).sin()) as u8, (x + y) as u8 / 2 + 60];
    r.upload(&rgb_frame(200, 150, f)).unwrap();
    for scaler in [Filter::Bilinear, Filter::Bicubic, Filter::Lanczos] {
        let q = Quality { scaler, ..Default::default() };
        // The middle of the picture, once by moving a large picture and once by cropping.
        draw(&s, &mut r, &Placement { rect: [-200.0, -150.0, 600.0, 450.0], ..Default::default() }, &q);
        let a = s.pixels().to_vec();
        draw(&s, &mut r, &Placement { crop: [1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0], ..fill(&s) }, &q);
        for y in 10..140 {
            for x in 10..190 {
                let i = (y * 200 + x) * 4;
                let p: [u8; 3] = a[i..i + 3].try_into().unwrap();
                assert!(diff(s.at(x, y), p) <= 2, "{scaler:?} {x} {y}: {:?} {p:?}", s.at(x, y));
            }
        }
    }
}

fn pq(n: f64) -> f64 {
    let y = (n / 10000.0).powf(0.1593017578125);
    ((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y)).powf(78.84375)
}
fn pq_nits(e: f64) -> f64 {
    let p = e.powf(1.0 / 78.84375);
    10000.0 * ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
}

#[test]
fn hdr_is_mapped_as_specified() {
    let Some(s) = Screen::open(128, 32) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    // A ramp of greys from black to 1,000 nits in HDR10.
    let mut f = Frame::video(pix_fmt_by_name("p010le"), 128, 32).unwrap();
    let level = |x: usize| x as f64 / 127.0 * pq(1000.0);
    for i in 0..2 {
        let rows = 32 >> i;
        let (d, st) = f.plane_mut(i, rows).unwrap();
        for y in 0..rows {
            for x in 0..128 {
                let v = if i == 0 { (64.0 + 876.0 * level(x)).round() as u16 } else { 512 };
                d[y * st + x * 2..][..2].copy_from_slice(&(v << 6).to_le_bytes());
            }
        }
    }
    let raw = f.raw_mut();
    raw.color_trc = sys::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084;
    raw.color_primaries = sys::AVColorPrimaries::AVCOL_PRI_BT2020;
    raw.colorspace = sys::AVColorSpace::AVCOL_SPC_BT2020_NCL;
    r.upload(&f).unwrap();
    assert!(r.is_hdr());
    let white = 203.0;
    for tone_map in [ToneMap::Bt2390, ToneMap::Hable, ToneMap::Reinhard, ToneMap::Clip] {
        draw(&s, &mut r, &fill(&s), &Quality { tone_map, sdr_white: white as f32, ..Default::default() });
        let v: Vec<i32> = (0..128).map(|x| s.at(x, 16)[1] as i32).collect();
        assert!(v.windows(2).all(|w| w[1] >= w[0] - 1), "{tone_map:?} {v:?}");
        assert!(v[0] <= 1 && v[127] >= 252, "{tone_map:?} {v:?}");
        for x in 0..128 {
            let p = s.at(x, 16);
            assert!(diff(p, [p[1]; 3]) <= 2, "grey turned into {p:?}");
            let n = pq_nits(level(x));
            let want = match tone_map {
                ToneMap::Clip => n.min(white) / white,
                ToneMap::Bt2390 => {
                    // ITU-R BT.2390, section 5.4.1.
                    let (top, e) = (pq(1000.0), pq(n) / pq(1000.0));
                    let mx = pq(white) / top;
                    let ks = 1.5 * mx - 0.5;
                    let t = (e - ks) / (1.0 - ks);
                    let e = if e > ks { (2.0 * t.powi(3) - 3.0 * t.powi(2) + 1.0) * ks + (t.powi(3) - 2.0 * t.powi(2) + t) * (1.0 - ks) + (-2.0 * t.powi(3) + 3.0 * t.powi(2)) * mx } else { e };
                    pq_nits(e * top) / white
                }
                _ => continue,
            };
            let want = want.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0;
            assert!((v[x] as f64 - want).abs() <= 2.5, "{tone_map:?} at {n:.1} nits: {} instead of {want:.1}", v[x]);
        }
    }
}

#[test]
fn every_effect_draws() {
    let Some(s) = Screen::open(160, 120) else { return };
    vlcr::logging::init(log::LevelFilter::Warn);
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    let src = rgb_frame(320, 240, |x, y| blocks(x / 2, y / 2));
    let mut f = Scaler::default().convert(&src, pix_fmt_by_name("yuv420p10le"), 320, 240, SWS_BICUBIC).unwrap();
    let mut qs = vec![];
    let base = Quality::default();
    for look in Look::ALL {
        for distort in Distort::ALL {
            let mut q = base.clone();
            (q.fx.look, q.fx.distort) = (*look, *distort);
            qs.push(q);
        }
    }
    for k in 0..12 {
        let mut q = base.clone();
        match k {
            0 => q.fx.sharpen = 0.8,
            1 => q.fx.blur = 0.5,
            2 => q.fx.grain = 0.5,
            3 => q.fx.vignette = 0.7,
            4 => q.fx.hue = 90.0,
            5 => (q.fx.gamma, q.fx.saturation) = (1.4, 1.8),
            6 => q.fx.temperature = -0.5,
            7 => q.deband = true,
            8 => q.fx.stereo3d = Stereo3d::SbsAnaglyph,
            9 => q.fx.stereo3d = Stereo3d::TabAnaglyph,
            10 => (q.fx.brightness, q.fx.sharpen, q.deband) = (0.1, 0.4, true),
            _ => (q.fx.contrast, q.scaler) = (1.3, Filter::Bilinear),
        }
        qs.push(q);
    }
    for hdr in [None, Some(sys::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084), Some(sys::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67)] {
        if let Some(t) = hdr {
            f.raw_mut().color_trc = t;
            f.raw_mut().color_primaries = sys::AVColorPrimaries::AVCOL_PRI_BT2020;
        }
        r.upload(&f).unwrap();
        for q in qs.iter().skip(if hdr.is_some() { 84 } else { 0 }) {
            for p in [fill(&s), Placement { sphere: Some([30.0, 10.0, 0.0, 80.0]), ..fill(&s) }, Placement { rect: [0.0, 0.0, 320.0, 240.0], ..Default::default() }] {
                draw(&s, &mut r, &p, q);
                let lit = s.pixels().chunks(4).filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 60).count();
                assert!(lit > 160 * 120 / 20 || matches!(q.fx.look, Look::Edges | Look::Invert), "nothing drawn with {q:?} {p:?}");
            }
        }
    }
    let bad: Vec<String> = vlcr::logging::lines().iter().map(|l| format!("{l:?}")).filter(|l| l.contains("shader") || l.contains("cannot draw")).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn looking_around_a_sphere() {
    let Some(s) = Screen::open(160, 120) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    // Left, front, right, back and the poles in different colours.
    let f = |x: i32, y: i32| {
        if y < 40 {
            return [255, 255, 255];
        }
        if y >= 200 {
            return [100, 100, 100];
        }
        match x {
            60..180 => [255, 0, 0],
            180..300 => [0, 255, 0],
            300..420 => [0, 0, 255],
            _ => [255, 255, 0],
        }
    };
    r.upload(&rgb_frame(480, 240, f)).unwrap();
    for (yaw, pitch, want) in [(0.0, 0.0, [0, 255, 0]), (-90.0, 0.0, [255, 0, 0]), (90.0, 0.0, [0, 0, 255]), (180.0, 0.0, [255, 255, 0]), (0.0, 88.0, [255, 255, 255]), (0.0, -88.0, [100, 100, 100])] {
        draw(&s, &mut r, &Placement { sphere: Some([yaw, pitch, 0.0, 60.0]), ..fill(&s) }, &Quality::default());
        let got = s.at(80, 60);
        assert!(diff(got, want) <= 2, "yaw {yaw} pitch {pitch}: {got:?} instead of {want:?}");
    }
    // A little to the right of straight ahead there is still the front, then the right side.
    draw(&s, &mut r, &Placement { sphere: Some([45.0, 0.0, 0.0, 90.0]), ..fill(&s) }, &Quality::default());
    assert_eq!((s.at(20, 60), s.at(140, 60)), ([0, 255, 0], [0, 0, 255]));
}

#[test]
fn subtitles_lie_exactly_over_the_picture() {
    let Some(s) = Screen::open(64, 48) else { return };
    let mut r = Renderer::new(s.gl.clone()).unwrap();
    r.upload(&rgb_frame(64, 48, |_, _| [100, 100, 100])).unwrap();
    let rgba: Vec<u8> = (0..10 * 6).flat_map(|i| if i % 3 == 0 { [255, 0, 0, 255] } else if i % 3 == 1 { [0, 60, 0, 128] } else { [0; 4] }).collect();
    let img = Image { key: 1, rect: [20.0, 30.0, 10.0, 6.0], size: (10, 6), rgba: std::sync::Arc::new(rgba), opacity: 1.0, floor: Some(36.0) };
    draw(&s, &mut r, &fill(&s), &Quality::default());
    r.draw_images([0, 0, 64, 48], &[img.clone()], 0.0);
    for i in 0..60 {
        let got = s.at(20 + i % 10, 30 + i / 10);
        let want = [[255, 0, 0], [50, 110, 50], [100, 100, 100]][i % 3];
        assert!(diff(got, want) <= 1, "{i}: {got:?} instead of {want:?}");
    }
    assert_eq!((s.at(19, 30), s.at(30, 30)), ([100; 3], [100; 3]));
    // Lifted out of the way of the controls.
    draw(&s, &mut r, &fill(&s), &Quality::default());
    r.draw_images([0, 0, 64, 48], &[img.clone()], 10.0);
    assert!(diff(s.at(20, 20), [255, 0, 0]) <= 1 && s.at(20, 30) == [100; 3]);
    // A snapshot shows the same at its own size.
    let c = r.capture(64, 48, &fill(&s), &Quality::default(), 0.0, &[img], [0.0, 0.0, 64.0, 48.0]).unwrap();
    assert!(diff(c[(30 * 64 + 20) * 4..][..3].try_into().unwrap(), [255, 0, 0]) <= 1);
    assert_eq!(c[..4], [100, 100, 100, 255]);
}
