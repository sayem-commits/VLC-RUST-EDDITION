//! Converts numbered media and checks what comes out.

mod common;
use common::*;
use std::path::{Path, PathBuf};
use vlcr::convert::{ACodec, AudioPlan, Plan, Progress, VCodec, VideoPlan, run};
use vlcr::ff::{self, Decoder, DecoderOptions, Input, MixOptions, Packet, Resampler};

fn plan(input: &Path, name: &str, format: &str, video: Option<VideoPlan>, audio: Option<AudioPlan>) -> Plan {
    Plan { input: input.to_string_lossy().into_owned(), input_options: vec![], output: dir().join(name).to_string_lossy().into_owned(), format: format.into(), video, audio, subtitles: true, from: None, to: None, live: false }
}
fn encode(codec: VCodec) -> Option<VideoPlan> {
    Some(VideoPlan::Encode { codec, level: 2, height: None, fps: None, deinterlace: false })
}
fn sound(codec: ACodec) -> Option<AudioPlan> {
    Some(AudioPlan::Encode { codec, kbps: 256, channels: None, rate: None })
}

struct Got {
    /// Number and time of every picture.
    pictures: Vec<(u32, f64)>,
    sound: Vec<f32>,
    sound_start: f64,
    rate: i32,
    size: (i32, i32),
    duration: f64,
}

/// Decodes a file completely.
fn read(p: &Path) -> Got {
    let mut i = Input::open(&p.to_string_lossy(), None, &[], Default::default()).unwrap();
    i.find_streams().unwrap();
    let info = vlcr::engine::MediaInfo::read(&i, "");
    let mut g = Got { pictures: vec![], sound: vec![], sound_start: f64::NAN, rate: 0, size: (0, 0), duration: info.duration.unwrap_or(0.0) };
    let mut decs: Vec<Option<Decoder>> = (0..i.streams().len()).map(|k| Decoder::open(i.stream(k), &DecoderOptions::default()).ok()).collect();
    let mut rs: Option<Resampler> = None;
    let mut p = Packet::new();
    loop {
        p.unref();
        let end = i.read(&mut p).is_err();
        for k in 0..decs.len() {
            if !end && k != p.stream() {
                continue;
            }
            let tb = i.stream(k).time_base;
            let Some(d) = &mut decs[k] else { continue };
            let _ = d.send(if end { None } else { Some(&p) });
            while let Ok(f) = d.receive() {
                let t = ff::ts_secs(f.raw().best_effort_timestamp, tb).unwrap_or(f64::NAN) - info.start;
                if f.width() > 0 {
                    g.size = (f.width(), f.height());
                    let px = ff::Scaler::default().rgba(&f, W, H).unwrap();
                    let n = (0..16).map(|b| ((px[(((b / 8 * 88 + 44) * W + b % 8 * 40 + 20) * 4) as usize] > 125) as u32) << b).sum();
                    g.pictures.push((n, t));
                } else {
                    let r = f.raw();
                    if g.sound.is_empty() {
                        g.sound_start = t;
                        g.rate = r.sample_rate;
                    }
                    let rs = rs.get_or_insert_with(|| Resampler::new(&r.ch_layout, ff::sample_fmt_from(r.format), r.sample_rate, r.sample_rate, r.ch_layout.nb_channels as usize, MixOptions::default()).unwrap());
                    rs.convert(Some(&f), &mut g.sound).unwrap();
                }
            }
        }
        if end {
            return g;
        }
    }
}

fn check(name: &str, p: &Plan, spec: &Spec) -> Got {
    let pr = Progress::default();
    run(p, &pr).unwrap_or_else(|e| panic!("{name}: {e}"));
    let g = read(&PathBuf::from(&p.output));
    let fps = spec.fps.0 as f64 / spec.fps.1 as f64;
    if p.video.is_some() {
        let want: Vec<u32> = (0..(spec.secs * fps).round() as u32).collect();
        assert_eq!(g.pictures.iter().map(|x| x.0).collect::<Vec<_>>(), want, "{name}");
        // Some sound encoders need a run-up before the first picture.
        let first = g.pictures[0].1;
        assert!(first < 0.05, "{name}: the first picture comes at {first:.4} s");
        let worst = g.pictures.iter().map(|(n, t)| (t - first - *n as f64 / fps).abs()).fold(0.0, f64::max);
        assert!(worst < 0.002, "{name}: a picture is {worst:.4} s off");
    }
    g
}

/// How well `b` follows `a`, in dB of the difference below the signal, at the best shift.
fn likeness(a: &[f32], b: &[f32]) -> (f64, i64) {
    let e = |s: i64| -> f64 {
        let (mut d, mut p) = (0.0f64, 0.0f64);
        for i in (20000..a.len().min(b.len()) as i64 - 20000).step_by(7) {
            let (x, y) = (a[i as usize] as f64, b[(i + s) as usize] as f64);
            d += (x - y) * (x - y);
            p += x * x;
        }
        10.0 * (p / d.max(1e-30)).log10()
    };
    (-3000..3000).step_by(2).map(|s| (e(s), s)).max_by(|a, b| a.0.total_cmp(&b.0)).unwrap()
}

/// A sweep in both channels, in 24 bit.
fn sweep(name: &str, secs: f64) -> (PathBuf, Vec<f32>) {
    let n = (secs * 48000.0) as usize;
    let mut x = vec![0f32; n * 2];
    for i in 0..n {
        let t = i as f64 / 48000.0;
        let f = 100.0 * (t / secs * 4.0).exp();
        let v = (std::f64::consts::TAU * 100.0 * secs / 4.0 * ((t / secs * 4.0).exp() - 1.0)).sin() * 0.4 * (1.0 + 0.0 * f);
        x[i * 2] = v as f32;
        x[i * 2 + 1] = (v * 0.5) as f32;
    }
    let p = dir().join(name);
    let mut d = Vec::new();
    d.extend(b"RIFF\0\0\0\0WAVEfmt ");
    d.extend(16u32.to_le_bytes());
    d.extend([3u8, 0, 2, 0]);
    d.extend(48000u32.to_le_bytes());
    d.extend((48000u32 * 8).to_le_bytes());
    d.extend([8u8, 0, 32, 0]);
    d.extend(b"data");
    d.extend((n as u32 * 8).to_le_bytes());
    x.iter().for_each(|v| d.extend(v.to_le_bytes()));
    std::fs::write(&p, d).unwrap();
    (p, x)
}

#[test]
fn every_format_keeps_every_picture() {
    let spec = Spec { secs: 3.0, tone_at: Some(1.0), ..Default::default() };
    let f = make("conv.mkv", &spec);
    for (codec, ext, format, a) in [
        (VCodec::H264, "mp4", "mp4", ACodec::Aac),
        (VCodec::Hevc, "mp4", "mp4", ACodec::Aac),
        (VCodec::Vp9, "webm", "webm", ACodec::Opus),
        (VCodec::Av1, "mkv", "matroska", ACodec::Opus),
        (VCodec::Mpeg4, "avi", "avi", ACodec::Mp3),
        (VCodec::Mpeg4, "avi", "avi", ACodec::Ac3),
        (VCodec::H264, "avi", "avi", ACodec::Aac),
        (VCodec::Mpeg2, "ts", "mpegts", ACodec::Ac3),
        (VCodec::Wmv, "wmv", "asf", ACodec::Wma),
        (VCodec::ProRes, "mov", "mov", ACodec::Pcm24),
        (VCodec::Ffv1, "mkv", "matroska", ACodec::Flac),
        (VCodec::Theora, "ogv", "ogg", ACodec::Vorbis),
    ] {
        if !codec.available() || !a.available() {
            eprintln!("no encoder for {} with {}", codec.label(), a.label());
            continue;
        }
        let g = check(codec.label(), &plan(&f, &format!("conv-{}.{ext}", codec.label()), format, encode(codec), sound(a)), &spec);
        assert!((g.duration - 3.0).abs() < 0.1, "{}: {} s", codec.label(), g.duration);
        // The tone begins together with picture 25.
        let ch = 2;
        let on = g.sound.chunks_exact(ch).position(|c| c[0].abs() > 0.12).expect("the tone is gone") as f64 / g.rate as f64 + g.sound_start;
        let off = on - g.pictures[25].1;
        eprintln!("{} + {}: sound and picture {:.1} ms apart", codec.label(), a.label(), off * 1000.0);
        assert!(off.abs() < 0.006, "{}: {off}", codec.label());
    }
}

#[test]
fn copying_changes_nothing() {
    let spec = Spec { secs: 4.0, fps: (30000, 1001), b_frames: 2, ..Default::default() };
    let f = make("copy.mkv", &spec);
    let g = check("copy", &plan(&f, "copied.mkv", "matroska", Some(VideoPlan::Copy), Some(AudioPlan::Copy)), &spec);
    let got: Vec<i64> = g.sound.chunks_exact(2).map(|c| decode(c).unwrap()).collect();
    assert_eq!(got, (0..got.len() as i64).collect::<Vec<_>>());
    assert_eq!(got.len(), 4 * 48000);
}

#[test]
fn a_piece_out_of_the_middle() {
    let spec = Spec { secs: 8.0, ..Default::default() };
    let f = make("piece.mkv", &spec);
    let mut p = plan(&f, "piece-out.mkv", "matroska", encode(VCodec::Ffv1), sound(ACodec::Flac));
    (p.from, p.to) = (Some(2.52), Some(5.0));
    run(&p, &Progress::default()).unwrap();
    let g = read(Path::new(&p.output));
    assert_eq!(g.pictures.iter().map(|x| x.0).collect::<Vec<_>>(), (63..125).collect::<Vec<_>>());
    assert!(g.pictures[0].1.abs() < 0.002);
    let first = decode(&g.sound[..2]).unwrap();
    // Matroska rounds its times to thousandths of a second.
    assert!((first - (2.52 * 48000.0) as i64).abs() <= 48, "{first}");
    let got: Vec<i64> = g.sound.chunks_exact(2).map(|c| decode(c).unwrap()).collect();
    assert!(got.windows(2).all(|w| w[1] == w[0] + 1), "no sample is lost or repeated");
    assert!((got.len() as f64 / 48000.0 - 2.48).abs() < 0.001, "{}", got.len());

    // Without encoding it can only begin with a key picture.
    let mut p = plan(&f, "piece-copy.mkv", "matroska", Some(VideoPlan::Copy), Some(AudioPlan::Copy));
    (p.from, p.to) = (Some(3.0), Some(6.0));
    run(&p, &Progress::default()).unwrap();
    let g = read(Path::new(&p.output));
    assert_eq!(g.pictures[0].0, 50);
    assert_eq!(g.pictures.last().unwrap().0, 149);
    let s = decode(&g.sound[..2]).unwrap() as f64 / 48000.0;
    assert!((s - 2.0 - g.sound_start).abs() < 0.001, "sound and picture stay together: {s} {}", g.sound_start);
}

#[test]
fn sizes_and_rates() {
    let spec = Spec { secs: 2.0, fps: (50, 1), ..Default::default() };
    let f = make("sizes.mkv", &spec);
    let mut p = plan(&f, "sizes.avi", "avi", None, None);
    p.video = Some(VideoPlan::Encode { codec: VCodec::Mpeg4, level: 3, height: Some(88), fps: Some(25.0), deinterlace: false });
    run(&p, &Progress::default()).unwrap();
    let g = read(Path::new(&p.output));
    assert_eq!(g.size, (160, 88));
    assert_eq!(g.pictures.len(), 50);
    assert!(g.pictures.iter().enumerate().all(|(i, p)| (p.0 as i32 - 2 * i as i32).abs() <= 1), "{:?}", g.pictures);
}

#[test]
fn sound_formats() {
    let (f, x) = sweep("sweep.wav", 4.0);
    for (codec, ext, format, least) in [
        (ACodec::Flac, "flac", "flac", 130.0),
        (ACodec::Alac, "m4a", "ipod", 130.0),
        (ACodec::Pcm24, "wav", "wav", 130.0),
        (ACodec::Pcm16, "wav", "wav", 80.0),
        (ACodec::Aac, "m4a", "ipod", 25.0),
        (ACodec::Mp3, "mp3", "mp3", 25.0),
        (ACodec::Opus, "opus", "opus", 20.0),
        (ACodec::Vorbis, "ogg", "ogg", 12.0),
        (ACodec::Ac3, "ac3", "ac3", 20.0),
    ] {
        if !codec.available() {
            eprintln!("no encoder for {}", codec.label());
            continue;
        }
        let p = plan(&f, &format!("sweep-{}.{ext}", codec.label().replace(' ', "")), format, None, sound(codec));
        run(&p, &Progress::default()).unwrap_or_else(|e| panic!("{}: {e}", codec.label()));
        let g = read(Path::new(&p.output));
        assert_eq!(g.rate, 48000);
        let (db, shift) = likeness(&x, &g.sound);
        eprintln!("{}: differs by {db:.1} dB, shifted by {} samples", codec.label(), shift / 2);
        assert!(db > least, "{}: only {db:.1} dB", codec.label());
        let secs = g.sound.len() as f64 / 2.0 / 48000.0;
        assert!((secs - 4.0).abs() < 0.08, "{}: {secs} s", codec.label());
        if codec.lossless() {
            assert_eq!((shift, g.sound.len()), (0, x.len()), "{}", codec.label());
        }
    }
}

#[test]
fn problems_are_told() {
    let f = make("prob.mkv", &Spec { secs: 1.0, ..Default::default() });
    // WebM cannot hold MPEG-4 as it is.
    let e = run(&plan(&f, "prob.webm", "webm", Some(VideoPlan::Copy), None), &Progress::default()).unwrap_err();
    assert!(e.contains("cannot hold MPEG-4"), "{e}");
    let e = run(&plan(&dir().join("missing.mkv"), "prob2.mkv", "matroska", Some(VideoPlan::Copy), None), &Progress::default()).unwrap_err();
    assert!(e.contains("cannot be opened"), "{e}");
    let pr = Progress::default();
    pr.cancel();
    assert_eq!(run(&plan(&f, "prob3.mkv", "matroska", Some(VideoPlan::Copy), None), &pr).unwrap_err(), "cancelled");
    assert!(!dir().join("prob3.mkv").exists() && !dir().join("prob3.mkv.part").exists(), "nothing half-done is left");
}

/// A still in PQ, as on HDR discs: black, 10, 203 and 1000 nits from left to right.
fn hdr_file(name: &str) -> PathBuf {
    use vlcr::ff::{Encoder, Frame, Muxer, sys};
    let p = dir().join(name);
    let mut m = Muxer::create(&p.to_string_lossy(), None, Default::default()).unwrap();
    let props = |c: &mut sys::AVColorSpace, t: &mut sys::AVColorTransferCharacteristic, q: &mut sys::AVColorPrimaries, r: &mut sys::AVColorRange| {
        *c = sys::AVColorSpace::AVCOL_SPC_BT2020_NCL;
        *t = sys::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084;
        *q = sys::AVColorPrimaries::AVCOL_PRI_BT2020;
        *r = sys::AVColorRange::AVCOL_RANGE_MPEG;
    };
    let fmt = sys::AVPixelFormat::AV_PIX_FMT_YUV420P10LE;
    let mut e = Encoder::open("ffv1", &[], m.wants_global_header(), |x| {
        (x.width, x.height, x.pix_fmt) = (W, H, fmt);
        x.time_base = sys::AVRational { num: 1, den: 25 };
        x.framerate = sys::AVRational { num: 25, den: 1 };
        props(&mut x.colorspace, &mut x.color_trc, &mut x.color_primaries, &mut x.color_range);
    })
    .unwrap();
    let i = m.add_encoder(&e, &[]).unwrap();
    m.start(&[]).unwrap();
    let pq = |n: f64| {
        let y = (n / 10000.0).powf(0.1593017578125);
        ((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y)).powf(78.84375)
    };
    let mut f = Frame::video(fmt, W, H).unwrap();
    let r = f.raw_mut();
    props(&mut r.colorspace, &mut r.color_trc, &mut r.color_primaries, &mut r.color_range);
    unsafe {
        for y in 0..H as isize {
            for x in 0..W as isize {
                let v = 64.0 + 876.0 * [0.0, pq(10.0), pq(203.0), pq(1000.0)][(x / 80) as usize];
                *(r.data[0].offset(y * r.linesize[0] as isize) as *mut u16).offset(x) = v.round() as u16;
            }
        }
        for k in 1..3 {
            for y in 0..H as isize / 2 {
                for x in 0..W as isize / 2 {
                    *(r.data[k].offset(y * r.linesize[k] as isize) as *mut u16).offset(x) = 512;
                }
            }
        }
    }
    for n in 0..5 {
        f.raw_mut().pts = n;
        e.send(Some(&f)).unwrap();
        while let Ok(p) = e.receive() {
            m.write(p, i, e.raw().time_base).unwrap();
        }
    }
    e.send(None).unwrap();
    while let Ok(p) = e.receive() {
        m.write(p, i, e.raw().time_base).unwrap();
    }
    m.finish().unwrap();
    p
}

#[test]
fn hdr_becomes_watchable_everywhere() {
    if !VCodec::H264.available() {
        return;
    }
    let f = hdr_file("hdr.mkv");
    let p = plan(&f, "hdr-out.mp4", "mp4", encode(VCodec::H264), None);
    run(&p, &Progress::default()).unwrap();
    let mut s = vlcr::still::Stills::open(&p.output, &[]).unwrap();
    let v = s.info.of(vlcr::engine::Kind::Video).next().unwrap().clone();
    assert_eq!((v.pix_fmt.as_str(), v.hdr), ("yuv420p", ""), "{v:?}");
    let px = s.at(0.0, W).unwrap();
    let at = |x: usize| px.rgba[(88 * W as usize + x) * 4 + 1];
    let got = [at(40), at(120), at(200), at(280)];
    // 203 nits is what white is supposed to look like; brighter things still differ from it.
    assert!(got[0] < 4 && (40..90).contains(&got[1]) && (215..245).contains(&got[2]) && got[3] > got[2] + 8, "{got:?}");
    // The preview made from the source itself looks the same.
    let mut s = vlcr::still::Stills::open(&f.to_string_lossy(), &[]).unwrap();
    let q = s.at(0.0, W).unwrap();
    for x in [40, 120, 200, 280] {
        assert!(q.rgba[(88 * W as usize + x) * 4 + 1].abs_diff(at(x)) < 6, "{} {}", q.rgba[(88 * W as usize + x) * 4 + 1], at(x));
    }
}

#[test]
fn moving_pictures_as_gif() {
    let f = make("gif.mkv", &Spec { secs: 2.0, ..Default::default() });
    let mut p = plan(&f, "out.gif", "gif", None, None);
    p.video = Some(VideoPlan::Encode { codec: VCodec::Gif, level: 1, height: None, fps: Some(12.5), deinterlace: false });
    run(&p, &Progress::default()).unwrap();
    let g = read(Path::new(&p.output));
    assert_eq!(g.size, (W, H));
    assert_eq!(g.pictures.len(), 25);
    assert!(g.pictures.iter().enumerate().all(|(i, x)| (x.0 as i32 - 2 * i as i32).abs() <= 1), "{:?}", g.pictures);
}

#[test]
fn over_the_network() {
    let f = make("net.mkv", &Spec { secs: 4.0, gop: 5, ..Default::default() });
    let port = 20000 + (std::process::id() % 20000) as u16;
    let mut p = plan(&f, "", "mpegts", encode(VCodec::Mpeg2), sound(ACodec::Ac3));
    p.output = format!("udp://127.0.0.1:{port}?pkt_size=1316");
    p.live = true;
    let t = std::thread::spawn(move || {
        let begun = std::time::Instant::now();
        run(&p, &Progress::default()).unwrap();
        begun.elapsed().as_secs_f64()
    });
    let mut r = Rig::new("net");
    r.p.open(vlcr::engine::Source { url: format!("udp://127.0.0.1:{port}"), ..Default::default() }, None);
    let ok = r.run(12.0, |r| r.shown.len() > 40);
    assert!(ok, "only {} pictures came through", r.shown.len());
    let n = r.numbers();
    let good = n.windows(2).filter(|w| w[1] == w[0] + 1).count();
    assert!(good + 3 >= n.len() - 1, "{n:?}");
    let secs = t.join().unwrap();
    assert!((3.0..5.5).contains(&secs), "sent in {secs} s: as fast as it plays");
}

#[test]
fn recordings_that_were_joined() {
    // The second part is wider: 320 × 88 instead of 320 × 176, so it gets bars above and below.
    let f = joined("joined.ts", (320, 88));
    let p = plan(&f, "joined.mkv", "matroska", encode(VCodec::Ffv1), sound(ACodec::Flac));
    run(&p, &Progress::default()).unwrap();
    let g = read(Path::new(&p.output));
    assert_eq!(g.size, (W, H));
    assert!((g.duration - 6.0).abs() < 0.2, "{} s", g.duration);
    // The last pictures of the first part may be lost to the decoder at the seam.
    assert!(g.pictures.len() >= 146 && g.pictures.last().unwrap().0 == 149, "{:?}", g.pictures);
    assert!(g.pictures.iter().all(|(n, t)| (t - *n as f64 / 25.0).abs() < 0.03), "{:?}", g.pictures);
    let mut s = vlcr::still::Stills::open(&p.output, &[]).unwrap();
    for (t, bars) in [(1.0, false), (5.0, true)] {
        let px = s.at(t, W).unwrap();
        assert_eq!(px.rgba[(20 * W as usize + 20) * 4] < 20, bars, "at {t} s");
    }
}

#[test]
fn odd_sizes_stay_as_they_are() {
    if !VCodec::Hevc.available() {
        return;
    }
    let spec = Spec { size: (326, 182), secs: 1.0, audio: None, ..Default::default() };
    let f = make("odd.mkv", &spec);
    for (ext, format) in [("mp4", "mp4"), ("mkv", "matroska"), ("ts", "mpegts")] {
        let g = check(ext, &plan(&f, &format!("odd-out.{ext}"), format, encode(VCodec::Hevc), None), &spec);
        assert_eq!(g.size, (326, 182), "{ext}");
        let s = vlcr::still::Stills::open(&dir().join(format!("odd-out.{ext}")).to_string_lossy(), &[]).unwrap();
        let v = s.info.of(vlcr::engine::Kind::Video).next().unwrap();
        assert_eq!((v.width, v.height), (326, 182), "{ext}");
    }
}
