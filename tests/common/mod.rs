//! Test media in which every picture and every sample carries its own number.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vlcr::engine::{Event, Player, Source, VideoFrame};
use vlcr::ff::{Encoder, Frame, Muxer, sys};
use vlcr::settings::Settings;

pub const W: i32 = 320;
pub const H: i32 = 176;
pub const RATE: i32 = 48000;

pub struct Spec {
    pub size: (i32, i32),
    pub fps: (i32, i32),
    pub secs: f64,
    pub video: Option<&'static str>,
    pub audio: Option<&'static str>,
    pub gop: i32,
    pub b_frames: i32,
    /// Number of the first sample, so that consecutive files can be told apart.
    pub first_sample: i64,
    pub first_picture: u32,
    /// Silence with a short tone at this second, instead of numbered samples.
    pub tone_at: Option<f64>,
    pub float: bool,
    pub rate: i32,
    /// Kind of file, if its name does not tell.
    pub format: Option<&'static str>,
}

impl Default for Spec {
    fn default() -> Self {
        Spec { size: (W, H), fps: (25, 1), secs: 6.0, video: Some("mpeg4"), audio: Some("pcm_s16le"), gop: 50, b_frames: 0, first_sample: 0, first_picture: 0, tone_at: None, float: false, rate: RATE, format: None }
    }
}

impl Spec {
    /// For sound encoders that take planar floating point.
    pub fn with_float(mut self) -> Spec {
        self.float = true;
        self
    }
}

pub fn dir() -> PathBuf {
    vlcr::app::system::tell_crashes();
    let d = std::env::temp_dir().join(format!("vlcr-play-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Paints `n` as 16 blocks, black for 0 and white for 1.
pub fn paint(f: &mut Frame, n: u32) {
    let r = f.raw_mut();
    let (w, h) = (r.width, r.height);
    for y in 0..h {
        for x in 0..w {
            let bit = (x * 8 / w) + 8 * (y * 2 / h);
            unsafe { *r.data[0].offset((y * r.linesize[0] + x) as isize) = if n >> bit & 1 == 1 { 210 } else { 40 } };
        }
    }
    for p in 1..3 {
        for y in 0..h / 2 {
            for x in 0..w / 2 {
                unsafe { *r.data[p].offset((y * r.linesize[p] + x) as isize) = 128 };
            }
        }
    }
}

pub fn number(f: &Frame) -> u32 {
    let r = f.raw();
    (0..16)
        .map(|b| {
            let (x, y) = ((b % 8 * 2 + 1) * r.width / 16, (b / 8 * 2 + 1) * r.height / 4);
            let v = unsafe { *r.data[0].offset((y * r.linesize[0] + x) as isize) };
            ((v > 125) as u32) << b
        })
        .sum()
}

/// Sample `i` as two channels that together hold its number.
pub fn code(i: i64) -> [i16; 2] {
    [(i >> 9) as i16, (i & 511) as i16]
}
pub fn decode(f: &[f32]) -> Option<i64> {
    let (a, b) = (f[0] * 32768.0, f[1] * 32768.0);
    (a.fract() == 0.0 && b.fract() == 0.0 && (0.0..512.0).contains(&b)).then(|| ((a as i64) << 9) + b as i64)
}

pub fn make(name: &str, s: &Spec) -> PathBuf {
    let path = dir().join(name);
    let mut m = Muxer::create(&path.to_string_lossy(), s.format, Arc::default()).unwrap();
    let gh = m.wants_global_header();
    let mut v = s.video.map(|c| {
        Encoder::open(c, &[], gh, |x| {
            (x.width, x.height) = s.size;
            x.pix_fmt = sys::AVPixelFormat::AV_PIX_FMT_YUV420P;
            x.time_base = sys::AVRational { num: s.fps.1, den: s.fps.0 };
            x.framerate = sys::AVRational { num: s.fps.0, den: s.fps.1 };
            x.gop_size = s.gop;
            x.max_b_frames = s.b_frames;
            x.bit_rate = 4_000_000;
        })
        .unwrap()
    });
    let mut a = s.audio.map(|c| {
        Encoder::open(c, &[], gh, |x| unsafe {
            x.sample_rate = s.rate;
            x.sample_fmt = if s.float { sys::AVSampleFormat::AV_SAMPLE_FMT_FLTP } else { sys::AVSampleFormat::AV_SAMPLE_FMT_S16 };
            sys::av_channel_layout_default(&mut x.ch_layout, 2);
            x.time_base = sys::AVRational { num: 1, den: s.rate };
        })
        .unwrap()
    });
    let vi = v.as_ref().map(|e| m.add_encoder(e, &[]).unwrap());
    let ai = a.as_ref().map(|e| m.add_encoder(e, &[]).unwrap());
    m.start(&[]).unwrap();
    let fps = s.fps.0 as f64 / s.fps.1 as f64;
    let (frames, samples) = ((s.secs * fps).round() as i64, (s.secs * s.rate as f64) as i64);
    let block = a.as_ref().map_or(1024, |e| if e.raw().frame_size > 0 { e.raw().frame_size } else { 1024 }) as i64;
    let (mut n, mut at) = (0, 0);
    let pump = |e: &mut Encoder, i: usize, m: &mut Muxer| {
        let tb = e.raw().time_base;
        while let Ok(p) = e.receive() {
            m.write(p, i, tb).unwrap();
        }
    };
    while n < frames || at < samples {
        if let (Some(e), true) = (&mut v, n < frames && (n as f64 / fps <= at as f64 / s.rate as f64 || at >= samples || a.is_none())) {
            let mut f = Frame::video(sys::AVPixelFormat::AV_PIX_FMT_YUV420P, s.size.0, s.size.1).unwrap();
            paint(&mut f, n as u32 + s.first_picture);
            f.raw_mut().pts = n;
            e.send(Some(&f)).unwrap();
            pump(e, vi.unwrap(), &mut m);
            n += 1;
        } else if let (Some(e), true) = (&mut a, at < samples) {
            let k = block.min(samples - at);
            let fmt = if s.float { sys::AVSampleFormat::AV_SAMPLE_FMT_FLTP } else { sys::AVSampleFormat::AV_SAMPLE_FMT_S16 };
            let mut f = Frame::audio(fmt, s.rate, 2, k as i32).unwrap();
            f.raw_mut().pts = at;
            let mut whole = vec![0i16; k as usize * 2];
            let d = &mut whole[..];
            for i in 0..k {
                let v = match s.tone_at {
                    None => code(at + i + s.first_sample),
                    Some(t) => {
                        let u = (at + i) as f64 / s.rate as f64 - t;
                        [if (0.0..0.02).contains(&u) { ((u * 1000.0 * std::f64::consts::TAU).sin() * 16000.0) as i16 } else { 0 }; 2]
                    }
                };
                d[i as usize * 2..][..2].copy_from_slice(&v);
            }
            unsafe {
                if s.float {
                    for (i, v) in whole.iter().enumerate() {
                        *(f.raw_mut().data[i % 2] as *mut f32).add(i / 2) = *v as f32 / 32768.0;
                    }
                } else {
                    std::ptr::copy_nonoverlapping(whole.as_ptr(), f.raw_mut().data[0] as *mut i16, whole.len());
                }
            }
            e.send(Some(&f)).unwrap();
            pump(e, ai.unwrap(), &mut m);
            at += k;
        } else if v.is_none() {
            n = frames;
        } else {
            at = samples;
        }
    }
    for (e, i) in [(v.as_mut(), vi), (a.as_mut(), ai)] {
        if let Some(e) = e {
            e.send(None).unwrap();
            pump(e, i.unwrap(), &mut m);
        }
    }
    m.finish().unwrap();
    path
}

/// Two recordings in one file: the clock starts again in the middle, and the picture has another size.
pub fn joined(name: &str, size: (i32, i32)) -> PathBuf {
    let a = Spec { secs: 3.0, video: Some("mpeg2video"), audio: Some("mp2"), ..Default::default() };
    let b = Spec { size, first_picture: 75, ..Spec { secs: 3.0, video: Some("mpeg2video"), audio: Some("mp2"), ..Default::default() } };
    let mut d = std::fs::read(make(&format!("a-{name}"), &a)).unwrap();
    d.extend(std::fs::read(make(&format!("b-{name}"), &b)).unwrap());
    let p = dir().join(name);
    std::fs::write(&p, d).unwrap();
    p
}

fn put(b: &mut Vec<u8>, at: usize, d: &[u8]) {
    b.resize(b.len().max(at + d.len()), 0);
    b[at..at + d.len()].copy_from_slice(d);
}

/// A DVD with a warning of one second as its first title, and a film of 5 seconds as its second. The
/// two halves of the film lie in the wrong order on the disc, and each has a clock of its own.
pub fn dvd(name: &str) -> PathBuf {
    let v = dir().join(name).join("VIDEO_TS");
    std::fs::create_dir_all(&v).unwrap();
    let mut vob = vec![];
    let mut cells = vec![];
    for (i, (secs, first)) in [(1.0, 1000), (3.0, 50), (2.0, 0)].iter().enumerate() {
        let s = Spec { video: Some("mpeg2video"), audio: Some("pcm_dvd"), secs: *secs, first_picture: *first, first_sample: *first as i64 * 1920, gop: 10, format: Some("dvd"), ..Default::default() };
        let mut d = std::fs::read(make(&format!("{name}-{i}.vob"), &s)).unwrap();
        assert_eq!(d.len() % 2048, 0);
        // The disc says at certain places what time it is; FFmpeg leaves that empty.
        let pts = |s: &[u8]| (s[17] == 0xE0 && s[21] & 0x80 != 0).then(|| (s[23] as u32 >> 1 & 7) << 30 | (s[24] as u32) << 22 | (s[25] as u32 >> 1) << 15 | (s[26] as u32) << 7 | s[27] as u32 >> 1);
        let times: Vec<Option<u32>> = d.chunks(2048).map(pts).collect();
        let mut marks = 0;
        for (k, s) in d.chunks_mut(2048).enumerate() {
            if s[0x26..0x2A] == [0, 0, 1, 0xBF] {
                s[0x39..0x3D].copy_from_slice(&times[k..].iter().flatten().next().unwrap().to_be_bytes());
                marks += 1;
            }
        }
        assert!(marks >= *secs as usize);
        cells.push((vob.len() as u32 / 2048, (vob.len() + d.len()) as u32 / 2048 - 1));
        vob.extend(d);
    }
    // In two files, as on a disc with more than 1 GB.
    let half = vob.len() / 4096 * 2048;
    std::fs::write(v.join("VTS_01_1.VOB"), &vob[..half]).unwrap();
    std::fs::write(v.join("VTS_01_2.VOB"), &vob[half..]).unwrap();

    let mut main = b"DVDVIDEO-VMG".to_vec();
    put(&mut main, 0xC4, &1u32.to_be_bytes());
    put(&mut main, 2048, &[0, 2, 0, 0, 0, 0, 0, 31]);
    put(&mut main, 2056, &[0, 1, 0, 1, 0, 0, 1, 1, 0, 0, 0, 0, 0, 1, 0, 2, 0, 0, 1, 2, 0, 0, 0, 0]);
    main.resize(4096, 0);
    std::fs::write(v.join("VIDEO_TS.IFO"), main).unwrap();

    let mut b = b"DVDVIDEO-VTS".to_vec();
    put(&mut b, 0xC8, &1u32.to_be_bytes());
    put(&mut b, 0xCC, &2u32.to_be_bytes());
    // PAL, 16:9; one sound track of plain samples in English, two subtitle tracks.
    put(&mut b, 0x200, &[0x5C, 0, 0, 1, 0x80, 1]);
    put(&mut b, 0x206, b"en");
    put(&mut b, 0x255, &[2, 1, 0]);
    put(&mut b, 0x258, b"bn");
    put(&mut b, 0x25E, b"de");
    // Chapters: one for the warning, two for the film.
    put(&mut b, 2048, &[0, 2, 0, 0, 0, 0, 0, 27, 0, 0, 0, 16, 0, 0, 0, 20]);
    put(&mut b, 2064, &[0, 1, 0, 1, 0, 2, 0, 1, 0, 2, 0, 2]);
    put(&mut b, 4096, &[0, 2, 0, 0, 0, 0, 0, 0]);
    let time = |s: u8| [0, 0, s, 0x40];
    for (i, (secs, list)) in [(1u8, vec![0usize]), (5, vec![2, 1])].iter().enumerate() {
        let at = 32 + i * 1024;
        put(&mut b, 4096 + 8 + i * 8 + 4, &(at as u32).to_be_bytes());
        let c = 4096 + at;
        put(&mut b, c, &[0, 0, list.len() as u8, list.len() as u8]);
        put(&mut b, c + 4, &time(*secs));
        put(&mut b, c + 0x0C, &[0x80, 0]);
        put(&mut b, c + 0x1C, &[0x80, 0, 0, 0, 0x80 | 1, 3, 0, 0]);
        put(&mut b, c + 0xA4, &[0, 235, 128, 128, 0, 16, 128, 128]);
        put(&mut b, c + 0xE6, &[0, 0xF0, 1, 0]);
        for (k, n) in list.iter().enumerate() {
            put(&mut b, c + 0xF0 + k, &[k as u8 + 1]);
            let mut e = vec![if k > 0 { 2 } else { 0 }, 0, 0, 0];
            e.extend(time([1, 3, 2][*n]));
            e.extend(cells[*n].0.to_be_bytes());
            e.extend([0; 8]);
            e.extend(cells[*n].1.to_be_bytes());
            put(&mut b, c + 0x100 + k * 24, &e);
        }
    }
    b.resize(4 * 2048, 0);
    std::fs::write(v.join("VTS_01_0.IFO"), b).unwrap();
    v.parent().unwrap().to_path_buf()
}

/// The same DVD as an image.
pub fn image_of(disc: &Path) -> PathBuf {
    let entry = |name: &[u8], first: u32, size: usize| {
        let mut e = vec![0; 33];
        e[2..6].copy_from_slice(&first.to_le_bytes());
        e[10..14].copy_from_slice(&(size as u32).to_le_bytes());
        e[32] = name.len() as u8;
        e.extend(name);
        e.resize(e.len().next_multiple_of(2), 0);
        e[0] = e.len() as u8;
        e
    };
    let mut img = vec![0; 16 * 2048];
    put(&mut img, 16 * 2048, b"\x01CD001");
    put(&mut img, 16 * 2048 + 156, &entry(&[0], 18, 2048));
    put(&mut img, 18 * 2048, &[entry(&[0], 18, 2048), entry(&[1], 18, 2048), entry(b"VIDEO_TS", 19, 2048)].concat());
    let (mut at, mut names) = (20, vec![]);
    for f in std::fs::read_dir(disc.join("VIDEO_TS")).unwrap().flatten() {
        let b = std::fs::read(f.path()).unwrap();
        names.extend(entry(format!("{};1", f.file_name().to_string_lossy()).as_bytes(), at, b.len()));
        put(&mut img, at as usize * 2048, &b);
        at += b.len().div_ceil(2048) as u32;
    }
    put(&mut img, 19 * 2048, &names);
    img.resize(img.len().next_multiple_of(2048), 0);
    let p = disc.with_extension("iso");
    std::fs::write(&p, img).unwrap();
    p
}

/// Plays without a screen or a sound card, keeping what would have come out.
pub struct Rig {
    pub p: Player,
    pub wav: PathBuf,
    pub shown: Vec<(Instant, u32, f64)>,
    pub events: Vec<Event>,
    /// Difference between the picture's time and the clock when it was shown.
    pub off: Vec<f64>,
}

impl Rig {
    pub fn new(tag: &str) -> Rig {
        Self::with(tag, Settings::default())
    }
    pub fn with(tag: &str, mut s: Settings) -> Rig {
        vlcr::logging::init(log::LevelFilter::Info);
        let wav = dir().join(format!("{tag}.wav"));
        s.audio_device = Some(format!("file:{}", wav.display()));
        s.hw_decoding = false;
        let p = Player::new(Arc::new(s), Arc::new(|| {}));
        Rig { p, wav, shown: vec![], events: vec![], off: vec![] }
    }
    pub fn open(&mut self, f: &Path) {
        self.p.open(source(f), None);
    }
    /// Runs until `done` or for `secs`; returns whether it was done in time.
    pub fn run(&mut self, secs: f64, mut done: impl FnMut(&mut Rig) -> bool) -> bool {
        let t0 = Instant::now();
        while t0.elapsed().as_secs_f64() < secs {
            let ev = self.p.tick();
            self.events.extend(ev);
            if let (Some(f), _) = self.p.frame(0.0, 0.0) {
                self.note(f);
            }
            if done(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }
    fn note(&mut self, f: VideoFrame) {
        let c = &self.p.session().unwrap().clock;
        if c.running() {
            self.off.push(c.now() - f.pts);
        }
        self.shown.push((Instant::now(), number(&f.frame), f.pts));
    }
    pub fn numbers(&self) -> Vec<u32> {
        self.shown.iter().map(|x| x.1).collect()
    }
    pub fn ended(&self) -> bool {
        self.events.contains(&Event::Ended)
    }
    /// Closes the sound file and reads it back as frames.
    pub fn sound(&mut self, channels: usize) -> Vec<Vec<f32>> {
        self.p.stop();
        std::thread::sleep(Duration::from_millis(100));
        let d = std::fs::read(&self.wav).unwrap();
        d[44..].chunks_exact(4 * channels).map(|c| c.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()).collect()
    }
}

pub fn source(f: &Path) -> Source {
    Source { url: f.to_string_lossy().into_owned(), ..Default::default() }
}

/// Stretches of consecutively numbered samples, as (first, last).
pub fn runs(sound: &[Vec<f32>]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = vec![];
    for f in sound {
        let Some(i) = decode(f).filter(|i| *i > 0) else { continue };
        match out.last_mut() {
            Some(r) if r.1 + 1 == i => r.1 = i,
            _ => out.push((i, i)),
        }
    }
    // Faded samples decode to nonsense that never lasts.
    out.retain(|r| r.1 - r.0 > 100);
    out
}
