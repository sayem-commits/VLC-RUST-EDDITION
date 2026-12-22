//! Converts media to other formats, copies streams unchanged, or sends them to the network.

use crate::engine::info::{Kind, MediaInfo};
use crate::engine::pixfmt;
use crate::ff::{self, Decoder, DecoderOptions, Encoder, Frame, Input, Interrupt, MixOptions, Muxer, Packet, Resampler, VideoFilter, sys};
use crate::still;
use crate::video::color::Color;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::time::{Duration, Instant};
use sys::AVPixelFormat as P;
use sys::AVSampleFormat as S;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VCodec {
    H264,
    Hevc,
    Av1,
    Vp9,
    Vp8,
    Mpeg4,
    Mpeg2,
    Theora,
    Wmv,
    ProRes,
    Ffv1,
    Gif,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ACodec {
    Aac,
    Mp3,
    Opus,
    Vorbis,
    Flac,
    Alac,
    Pcm16,
    Pcm24,
    Ac3,
    Mp2,
    Wma,
}

impl VCodec {
    pub fn label(self) -> &'static str {
        match self {
            VCodec::H264 => "H.264",
            VCodec::Hevc => "H.265",
            VCodec::Av1 => "AV1",
            VCodec::Vp9 => "VP9",
            VCodec::Vp8 => "VP8",
            VCodec::Mpeg4 => "MPEG-4",
            VCodec::Mpeg2 => "MPEG-2",
            VCodec::Theora => "Theora",
            VCodec::Wmv => "WMV",
            VCodec::ProRes => "ProRes",
            VCodec::Ffv1 => "FFV1",
            VCodec::Gif => "GIF",
        }
    }
    /// Encoders to try, the best first. Hardware ones may turn out not to work on this computer.
    fn encoders(self) -> &'static [&'static str] {
        match self {
            VCodec::H264 => &["libx264", "h264_nvenc", "h264_qsv", "h264_amf", "h264_mf", "libopenh264"],
            VCodec::Hevc => &["libx265", "hevc_nvenc", "hevc_qsv", "hevc_amf", "hevc_mf", "libkvazaar"],
            VCodec::Av1 => &["libsvtav1", "av1_nvenc", "av1_qsv", "av1_amf", "libaom-av1"],
            VCodec::Vp9 => &["libvpx-vp9"],
            VCodec::Vp8 => &["libvpx"],
            VCodec::Mpeg4 => &["mpeg4"],
            VCodec::Mpeg2 => &["mpeg2video"],
            VCodec::Theora => &["libtheora"],
            VCodec::Wmv => &["wmv2"],
            VCodec::ProRes => &["prores_ks"],
            VCodec::Ffv1 => &["ffv1"],
            VCodec::Gif => &["gif"],
        }
    }
    pub fn available(self) -> bool {
        self.encoders().iter().any(|e| ff::has_encoder(e))
    }
}
impl ACodec {
    pub fn label(self) -> &'static str {
        match self {
            ACodec::Aac => "AAC",
            ACodec::Mp3 => "MP3",
            ACodec::Opus => "Opus",
            ACodec::Vorbis => "Vorbis",
            ACodec::Flac => "FLAC",
            ACodec::Alac => "ALAC",
            ACodec::Pcm16 => "PCM 16 bit",
            ACodec::Pcm24 => "PCM 24 bit",
            ACodec::Ac3 => "Dolby Digital",
            ACodec::Mp2 => "MP2",
            ACodec::Wma => "WMA",
        }
    }
    fn encoders(self) -> &'static [&'static str] {
        match self {
            ACodec::Aac => &["libfdk_aac", "aac"],
            ACodec::Mp3 => &["libmp3lame", "mp3_mf"],
            ACodec::Opus => &["libopus", "opus"],
            ACodec::Vorbis => &["libvorbis", "vorbis"],
            ACodec::Flac => &["flac"],
            ACodec::Alac => &["alac"],
            ACodec::Pcm16 => &["pcm_s16le"],
            ACodec::Pcm24 => &["pcm_s24le"],
            ACodec::Ac3 => &["ac3"],
            ACodec::Mp2 => &["mp2"],
            ACodec::Wma => &["wmav2"],
        }
    }
    pub fn lossless(self) -> bool {
        matches!(self, ACodec::Flac | ACodec::Alac | ACodec::Pcm16 | ACodec::Pcm24)
    }
    pub fn available(self) -> bool {
        self.encoders().iter().any(|e| ff::has_encoder(e))
    }
}

/// 0 is the smallest file, 3 the best picture.
pub type Level = usize;
pub const LEVELS: &[&str] = &["Small", "Balanced", "High", "Best"];

#[derive(Clone, PartialEq, Debug)]
pub enum VideoPlan {
    Copy,
    Encode {
        codec: VCodec,
        level: Level,
        /// Most lines the picture may have.
        height: Option<i32>,
        fps: Option<f64>,
        deinterlace: bool,
    },
}
#[derive(Clone, PartialEq, Debug)]
pub enum AudioPlan {
    Copy,
    Encode { codec: ACodec, kbps: i32, channels: Option<usize>, rate: Option<i32> },
}

pub struct Container {
    pub name: &'static str,
    pub ext: &'static str,
    /// FFmpeg's name for it.
    pub format: &'static str,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub input: String,
    pub input_options: Vec<(String, String)>,
    /// A file, or an address to send to.
    pub output: String,
    pub format: String,
    pub video: Option<VideoPlan>,
    pub audio: Option<AudioPlan>,
    /// Keep subtitles the new container can hold.
    pub subtitles: bool,
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Send no faster than it would play.
    pub live: bool,
}

#[derive(Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    speed: AtomicU64,
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
    interrupt: Arc<Interrupt>,
    pub encoder: parking_lot::Mutex<String>,
}
impl Progress {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
        self.interrupt.abort.store(true, Relaxed);
    }
    pub fn seconds(&self) -> (f64, Option<f64>) {
        let t = f64::from_bits(self.total.load(Relaxed));
        (f64::from_bits(self.done.load(Relaxed)), Some(t).filter(|t| *t > 0.0))
    }
    pub fn share(&self) -> Option<f32> {
        let (d, t) = self.seconds();
        t.map(|t| (d / t).clamp(0.0, 1.0) as f32)
    }
    /// How many times faster than playing it.
    pub fn speed(&self) -> f64 {
        f64::from_bits(self.speed.load(Relaxed))
    }
    pub fn left(&self) -> Option<f64> {
        let (d, t) = self.seconds();
        let s = self.speed();
        (s > 0.0).then(|| (t.unwrap_or(d) - d).max(0.0) / s).filter(|_| t.is_some())
    }
}

const TB: sys::AVRational = sys::AVRational { num: 1, den: 90000 };

struct Vid {
    dec: Decoder,
    filter: Option<VideoFilter>,
    enc: Option<Encoder>,
    codec: VCodec,
    level: Level,
    height: Option<i32>,
    fps: Option<f64>,
    deinterlace: bool,
    rotation: i32,
    source_fps: f64,
    last: i64,
    lut: Option<PathBuf>,
    /// The encoder that works here and the format it is given.
    with: Option<(&'static str, P)>,
    /// How much of the picture counts, if the encoder needs it larger.
    cut: Option<(i32, i32)>,
    /// Pictures have to be stored in the order they are shown in: AVI does not say when each is due.
    in_order: bool,
}
impl Drop for Vid {
    fn drop(&mut self) {
        if let Some(l) = &self.lut {
            let _ = std::fs::remove_file(l);
        }
    }
}

struct Aud {
    dec: Decoder,
    res: Option<Resampler>,
    /// Format the resampler was made for.
    from: (i32, i32, i32),
    enc: Option<Encoder>,
    codec: ACodec,
    kbps: i32,
    channels: Option<usize>,
    rate: Option<i32>,
    fifo: Vec<f32>,
    /// Samples handed to the encoder so far.
    sent: i64,
    /// Where they begin. Encoders put some silence in front, which AVI has no way to mention: without
    /// that much of the beginning everything after it is at the right place.
    head: i64,
    no_gap: bool,
    noise: u32,
}

enum What {
    Copy,
    Video(Box<Vid>),
    Audio(Box<Aud>),
}

struct Out {
    src: usize,
    tb_in: sys::AVRational,
    what: What,
    index: usize,
    last_dts: i64,
    done: bool,
    dropped: bool,
}

/// Packets that wait until the header can be written.
struct Sink {
    mux: Muxer,
    started: bool,
    wait: Vec<(Packet, usize, sys::AVRational)>,
}

impl Sink {
    fn put(&mut self, p: Packet, out: usize, outs_index: usize, tb: sys::AVRational) -> Result<(), String> {
        if self.started { self.mux.write(p, outs_index, tb).map_err(|e| e.to_string()) } else {
            self.wait.push((p, out, tb));
            Ok(())
        }
    }
}

fn says(what: &str) -> impl Fn(ff::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

pub fn run(plan: &Plan, pr: &Progress) -> Result<(), String> {
    let file = !plan.output.contains("://");
    let tmp = if file { format!("{}.part", plan.output) } else { plan.output.clone() };
    let r = job(plan, pr, &tmp);
    if file {
        match &r {
            Ok(()) => std::fs::rename(&tmp, &plan.output).map_err(|e| e.to_string())?,
            Err(_) => {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
    if pr.cancel.load(Relaxed) { Err("cancelled".into()) } else { r }
}

fn job(plan: &Plan, pr: &Progress, output: &str) -> Result<(), String> {
    let mut input = Input::open(&plan.input, None, &plan.input_options, pr.interrupt.clone()).map_err(says("the source cannot be opened"))?;
    input.find_streams().map_err(says("the source cannot be read"))?;
    let info = MediaInfo::read(&input, &plan.input);
    let from = plan.from.unwrap_or(0.0).max(0.0);
    let to = plan.to.or(info.duration).filter(|t| *t > from);
    pr.total.store(to.map_or(0.0, |t| t - from).to_bits(), Relaxed);
    let mut mux = Muxer::create(output, Some(&plan.format), pr.interrupt.clone()).map_err(says("this format cannot be written"))?;
    let global = mux.wants_global_header();

    let mut outs: Vec<Out> = vec![];
    let mut add = |src: usize, what: What| outs.push(Out { src, tb_in: input.stream(src).time_base, what, index: 0, last_dts: i64::MIN, done: false, dropped: false });
    let id_of = |i: usize| unsafe { (*input.stream(i).codecpar).codec_id };
    let best = |k: Kind, t| info.of(k).find(|s| Some(s.index) == input.best_stream(t, None)).or_else(|| info.of(k).next());
    if let Some(v) = &plan.video
        && let Some(s) = best(Kind::Video, sys::AVMediaType::AVMEDIA_TYPE_VIDEO)
    {
        match v {
            VideoPlan::Copy if mux.accepts(id_of(s.index)) => add(s.index, What::Copy),
            VideoPlan::Copy => return Err(format!("this format cannot hold {} video without converting it", crate::engine::info::codec_label(&s.codec))),
            VideoPlan::Encode { codec, level, height, fps, deinterlace } => {
                let dec = Decoder::open(input.stream(s.index), &DecoderOptions::default()).map_err(says("the picture cannot be decoded"))?;
                add(s.index, What::Video(Box::new(Vid { dec, filter: None, enc: None, codec: *codec, level: *level, height: *height, fps: *fps, deinterlace: *deinterlace, rotation: s.rotation, source_fps: s.fps, last: i64::MIN, lut: None, with: None, cut: None, in_order: plan.format == "avi" })));
            }
        }
    }
    if let Some(a) = &plan.audio {
        // Matroska and MP4 hold all languages; the others get the main one.
        let many = ["matroska", "mp4", "mov", "mpegts"].contains(&plan.format.as_str());
        let main = best(Kind::Audio, sys::AVMediaType::AVMEDIA_TYPE_AUDIO).map(|s| s.index);
        for s in info.of(Kind::Audio).filter(|s| many || Some(s.index) == main) {
            match a {
                AudioPlan::Copy if mux.accepts(id_of(s.index)) => add(s.index, What::Copy),
                AudioPlan::Copy => return Err(format!("this format cannot hold {} sound without converting it", crate::engine::info::codec_label(&s.codec))),
                AudioPlan::Encode { codec, kbps, channels, rate } => {
                    let dec = Decoder::open(input.stream(s.index), &DecoderOptions::default()).map_err(says("the sound cannot be decoded"))?;
                    add(s.index, What::Audio(Box::new(Aud { dec, res: None, from: (0, 0, 0), enc: None, codec: *codec, kbps: *kbps, channels: *channels, rate: *rate, fifo: vec![], sent: 0, head: 0, no_gap: plan.format == "avi", noise: 1 })));
                }
            }
        }
    }
    if outs.is_empty() {
        return Err("the source has nothing this format could hold".into());
    }
    if plan.subtitles {
        for s in info.of(Kind::Subtitle).filter(|s| mux.accepts(id_of(s.index)) && (plan.format != "mp4" || s.codec == "mov_text")) {
            outs.push(Out { src: s.index, tb_in: input.stream(s.index).time_base, what: What::Copy, index: 0, last_dts: i64::MIN, done: false, dropped: false });
        }
    }
    // Covers go along where players look for them.
    let cover = ["mp3", "ipod", "flac"].contains(&plan.format.as_str()).then(|| {
        input.streams().iter().position(|s| unsafe { (**s).disposition & sys::AV_DISPOSITION_ATTACHED_PIC != 0 && (**s).attached_pic.size > 0 })
    }).flatten();
    for i in 0..input.streams().len() {
        input.set_discard(i, !outs.iter().any(|o| o.src == i));
    }
    let copies_video = matches!(plan.video, Some(VideoPlan::Copy)) && info.has_video();
    if from > 0.0 {
        input.seek(info.start + from).map_err(says("this source cannot be entered in the middle"))?;
    }
    // Container time that becomes zero.
    let mut zero = if copies_video && from > 0.0 { None } else { Some(info.start + from) };
    let end = plan.to.map(|t| info.start + t);
    let meta: Vec<(String, String)> = info.metadata.iter().filter(|(k, _)| !["encoder", "major_brand", "minor_version", "compatible_brands", "creation_time"].contains(&k.to_lowercase().as_str())).cloned().collect();
    mux.set_metadata(&meta);
    if from == 0.0 && plan.to.is_none() {
        mux.set_chapters(&info.chapters.iter().map(|c| (c.start, c.end, c.title.clone())).collect::<Vec<_>>());
    }
    let mut sink = Sink { mux, started: false, wait: vec![] };
    let begun = Instant::now();
    let mut pkt = Packet::new();
    let mut errors = 0;
    let (mut eof, mut held) = (false, 0usize);
    let mut at = 0.0f64;
    let mut bridge = (input.format_flags() & sys::AVFMT_TS_DISCONT != 0).then(crate::engine::demux::Bridge::default);

    while !eof {
        if pr.cancel.load(Relaxed) {
            return Err("cancelled".into());
        }
        pkt.unref();
        match input.read(&mut pkt) {
            Ok(()) => errors = 0,
            Err(e) if e.is_again() => {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(e) if e.is_eof() => eof = true,
            Err(e) => {
                errors += 1;
                if errors > 50 || e.is_exit() {
                    return Err(format!("the source broke off: {e}"));
                }
                continue;
            }
        }
        if eof {
            for i in 0..outs.len() {
                finish(&mut outs, i, &mut sink, global, zero, end, pr)?;
            }
        } else if let Some(i) = outs.iter().position(|o| o.src == pkt.stream() && !o.done && !o.dropped) {
            let mut t = ff::ts_secs(if pkt.raw().dts != sys::AV_NOPTS_VALUE { pkt.raw().dts } else { pkt.raw().pts }, outs[i].tb_in);
            if let (Some(b), Some(x)) = (&mut bridge, t)
                && info.stream(outs[i].src).is_some_and(|s| s.kind != Some(Kind::Subtitle))
            {
                let by = b.over(outs[i].src, x);
                t = Some(x + by);
                let by = (by / ff::q2d(outs[i].tb_in)).round() as i64;
                let r = pkt.raw_mut();
                for t in [&mut r.pts, &mut r.dts] {
                    if *t != sys::AV_NOPTS_VALUE {
                        *t += by;
                    }
                }
            }
            if zero.is_none() {
                // A copied picture has to start with one that stands on its own.
                let is_video = info.stream(outs[i].src).is_some_and(|s| s.kind == Some(Kind::Video));
                if !(is_video && pkt.is_key()) {
                    continue;
                }
                zero = ff::ts_secs(pkt.raw().pts, outs[i].tb_in).or(t);
            }
            if let Some(t) = t {
                at = at.max(t - zero.unwrap());
                if end.is_some_and(|e| t >= e) {
                    if matches!(outs[i].what, What::Copy) {
                        outs[i].done = true;
                    } else if t > end.unwrap() + 1.0 {
                        finish(&mut outs, i, &mut sink, global, zero, end, pr)?;
                    }
                    if outs.iter().all(|o| o.done || o.dropped || info.stream(o.src).is_some_and(|s| s.kind == Some(Kind::Subtitle))) {
                        break;
                    }
                    if outs[i].done {
                        continue;
                    }
                }
            }
            step(&mut outs, i, Some(&pkt), &mut sink, global, zero.unwrap(), end, pr)?;
        }
        // The header needs to know every encoder.
        if !sink.started {
            held += 1;
            let ready = |o: &Out| match &o.what {
                What::Copy => true,
                What::Video(v) => v.enc.is_some(),
                What::Audio(a) => a.enc.is_some(),
            };
            if eof || held > 3000 && outs.iter().any(ready) {
                outs.iter_mut().filter(|o| !ready(o)).for_each(|o| o.dropped = true);
            }
            if outs.iter().all(|o| ready(o) || o.dropped) {
                if outs.iter().all(|o| o.dropped) {
                    return Err("nothing in the source could be decoded".into());
                }
                start(&mut outs, &mut sink, &input, &info, cover, plan)?;
            }
        }
        pr.done.store(at.max(0.0).to_bits(), Relaxed);
        pr.speed.store((at / begun.elapsed().as_secs_f64().max(0.05)).to_bits(), Relaxed);
        if plan.live {
            let ahead = at - begun.elapsed().as_secs_f64();
            if ahead > 0.3 {
                std::thread::sleep(Duration::from_secs_f64((ahead - 0.2).min(1.0)));
            }
        }
    }
    if !eof {
        for i in 0..outs.len() {
            finish(&mut outs, i, &mut sink, global, zero, end, pr)?;
        }
        if !sink.started {
            start(&mut outs, &mut sink, &input, &info, cover, plan)?;
        }
    }
    sink.mux.finish().map_err(says("the file could not be completed"))
}

fn start(outs: &mut [Out], sink: &mut Sink, input: &Input, info: &MediaInfo, cover: Option<usize>, plan: &Plan) -> Result<(), String> {
    for o in outs.iter_mut().filter(|o| !o.dropped) {
        let st = input.stream(o.src);
        let s = info.stream(o.src);
        let mut meta: Vec<(String, String)> = vec![];
        if let Some(s) = s {
            for (k, v) in [("language", &s.lang), ("title", &s.title)] {
                if !v.is_empty() {
                    meta.push((k.into(), v.clone()));
                }
            }
        }
        o.index = match &o.what {
            What::Copy => sink.mux.add_copy(st),
            What::Video(v) => sink.mux.add_encoder(v.enc.as_ref().unwrap(), &meta),
            What::Audio(a) => sink.mux.add_encoder(a.enc.as_ref().unwrap(), &meta),
        }
        .map_err(says("a stream could not be added"))?;
    }
    let art = cover.and_then(|c| sink.mux.add_copy(input.stream(c)).ok().map(|i| (c, i)));
    let options: &[(&str, &str)] = match plan.format.as_str() {
        "mp4" | "mov" | "ipod" if plan.output.contains("://") => &[("movflags", "+frag_keyframe+empty_moov+default_base_moof")],
        "mp4" | "mov" | "ipod" => &[("movflags", "+faststart")],
        "mp3" => &[("id3v2_version", "3")],
        _ => &[],
    };
    let options: Vec<_> = options.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    sink.mux.start(&options).map_err(says("the file cannot be begun"))?;
    sink.started = true;
    if let Some((c, i)) = art {
        let st = input.stream(c);
        if let Ok(p) = Packet::copy_of(&st.attached_pic) {
            let _ = sink.mux.write(p, i, st.time_base);
        }
    }
    for (p, o, tb) in std::mem::take(&mut sink.wait) {
        if !outs[o].dropped {
            sink.mux.write(p, outs[o].index, tb).map_err(says("the file cannot be written"))?;
        }
    }
    Ok(())
}

fn finish(outs: &mut [Out], i: usize, sink: &mut Sink, global: bool, zero: Option<f64>, end: Option<f64>, pr: &Progress) -> Result<(), String> {
    if !std::mem::replace(&mut outs[i].done, true) && !outs[i].dropped && !matches!(outs[i].what, What::Copy) {
        step(outs, i, None, sink, global, zero.unwrap_or(0.0), end, pr)?;
    }
    Ok(())
}

/// Takes one packet, or `None` at the end, through decoder, filter and encoder.
#[allow(clippy::too_many_arguments)]
fn step(outs: &mut [Out], i: usize, p: Option<&Packet>, sink: &mut Sink, global: bool, zero: f64, end: Option<f64>, pr: &Progress) -> Result<(), String> {
    let o = &mut outs[i];
    let tb = o.tb_in;
    let mut made: Vec<(Packet, sys::AVRational)> = vec![];
    match &mut o.what {
        What::Copy => {
            let mut q = p.unwrap().clone();
            let off = (zero / ff::q2d(tb)).round() as i64;
            let r = q.raw_mut();
            for t in [&mut r.pts, &mut r.dts] {
                if *t != sys::AV_NOPTS_VALUE {
                    *t -= off;
                }
            }
            if r.pts != sys::AV_NOPTS_VALUE && r.pts < 0 && r.dts < 0 {
                return Ok(());
            }
            // Containers insist on rising times; some sources repeat them.
            if r.dts != sys::AV_NOPTS_VALUE {
                if r.dts <= o.last_dts {
                    r.dts = o.last_dts + 1;
                    r.pts = r.pts.max(r.dts);
                }
                o.last_dts = r.dts;
            }
            made.push((q, tb));
        }
        What::Video(v) => {
            let _ = v.dec.send(p);
            loop {
                let f = match v.dec.receive() {
                    Ok(f) => Some(f),
                    Err(e) if e.is_eof() => None,
                    Err(_) => break,
                };
                let last = f.is_none();
                if let Some(mut f) = f {
                    if f.is_hw() {
                        f = f.download().map_err(says("the picture cannot be fetched"))?;
                    }
                    let ts = if f.raw().best_effort_timestamp != sys::AV_NOPTS_VALUE { f.raw().best_effort_timestamp } else { f.raw().pts };
                    let Some(t) = ff::ts_secs(ts, tb) else { continue };
                    if t < zero - 1e-4 || end.is_some_and(|e| t >= e - 1e-4) {
                        continue;
                    }
                    // The length counts too: without it, filters drop the last picture.
                    let len = f.raw().duration as f64 * ff::q2d(tb);
                    let len = if len > 0.0 { len } else { 1.0 / if v.source_fps > 0.0 { v.source_fps } else { 25.0 } };
                    f.raw_mut().duration = (len * TB.den as f64).round() as i64;
                    f.raw_mut().pts = ((t - zero) * TB.den as f64).round() as i64;
                    f.raw_mut().pict_type = sys::AVPictureType::AV_PICTURE_TYPE_NONE;
                    video_in(v, Some(f), global, &mut made, pr)?;
                } else {
                    video_in(v, None, global, &mut made, pr)?;
                }
                if last {
                    break;
                }
            }
        }
        What::Audio(a) => {
            let _ = a.dec.send(p);
            loop {
                match a.dec.receive() {
                    Ok(f) => {
                        let Some(t) = ff::ts_secs(f.raw().pts, tb) else { continue };
                        audio_in(a, &f, t - zero, end.map(|e| e - zero), global, &mut made, pr)?;
                    }
                    Err(e) if e.is_eof() => {
                        audio_out(a, true, &mut made)?;
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
    }
    let index = o.index;
    for (q, tb) in made {
        pr.bytes.fetch_add(q.size() as u64, Relaxed);
        sink.put(q, i, index, tb).map_err(|e| format!("the file cannot be written: {e}"))?;
    }
    Ok(())
}

// ---------------------------------------------------------------- picture

fn video_in(v: &mut Vid, f: Option<Frame>, global: bool, made: &mut Vec<(Packet, sys::AVRational)>, pr: &Progress) -> Result<(), String> {
    if let Some(f) = &f {
        if v.filter.as_ref().is_none_or(|x| (x.key.0, x.key.1, x.key.2) != (f.width(), f.height(), f.raw().format)) {
            // Let the old filter go first: the size may change in the middle.
            if let Some(mut old) = v.filter.take() {
                let _ = old.push(None);
                while let Some((g, t)) = old.pull() {
                    video_out(v, Some((g, t)), global, made, pr)?;
                }
            }
            let chain = chain(v, f)?;
            log::info!("converting with {chain}");
            v.filter = Some(VideoFilter::new(f, TB, &chain).map_err(says("the picture cannot be prepared"))?);
        }
        v.filter.as_mut().unwrap().push(Some(f)).map_err(says("the picture cannot be prepared"))?;
    } else if let Some(x) = &mut v.filter {
        let _ = x.push(None);
    }
    while let Some((g, t)) = v.filter.as_mut().and_then(|x| x.pull()) {
        video_out(v, Some((g, t)), global, made, pr)?;
    }
    if f.is_none() {
        video_out(v, None, global, made, pr)?;
    }
    Ok(())
}

fn video_out(v: &mut Vid, f: Option<(Frame, Option<f64>)>, global: bool, made: &mut Vec<(Packet, sys::AVRational)>, pr: &Progress) -> Result<(), String> {
    let send = match f {
        Some((mut g, t)) => {
            if v.enc.is_none() {
                let e = open_video(v, &g, global)?;
                *pr.encoder.lock() = ff::cstr(unsafe { (*e.raw().codec).name });
                v.enc = Some(e);
            }
            let e = v.enc.as_ref().unwrap();
            let pts = (t.unwrap_or(0.0) / ff::q2d(e.raw().time_base)).round() as i64;
            if pts <= v.last {
                return Ok(());
            }
            v.last = pts;
            g.raw_mut().pts = pts;
            Some(g)
        }
        None => None,
    };
    let Some(e) = &mut v.enc else { return Ok(()) };
    e.send(send.as_ref()).map_err(says("the picture cannot be encoded"))?;
    let tb = e.raw().time_base;
    while let Ok(p) = e.receive() {
        made.push((p, tb));
    }
    Ok(())
}

/// Codecs that want a steady rate, as their containers do.
fn steady(c: VCodec) -> bool {
    matches!(c, VCodec::Mpeg4 | VCodec::Mpeg2 | VCodec::Wmv | VCodec::Theora | VCodec::ProRes)
}

/// The rate as a fraction, close to what broadcasters use.
fn fraction(fps: f64) -> (i32, i32) {
    let near = [(24000, 1001), (24, 1), (25, 1), (30000, 1001), (30, 1), (50, 1), (60000, 1001), (60, 1)];
    let (n, d) = near.into_iter().min_by(|a, b| (a.0 as f64 / a.1 as f64 - fps).abs().total_cmp(&(b.0 as f64 / b.1 as f64 - fps).abs())).unwrap();
    if (n as f64 / d as f64 - fps).abs() < 0.02 { (n, d) } else { ((fps * 1000.0).round() as i32, 1000) }
}

fn rate_of(v: &Vid) -> (i32, i32) {
    let src = if (1.0..=240.0).contains(&v.source_fps) { v.source_fps } else { 25.0 };
    let (n, d) = fraction(v.fps.map_or(src, |f| f.min(src)));
    if v.codec == VCodec::Mpeg2 && d == 1000 {
        // MPEG-2 knows only a handful of rates.
        let f = n as f64 / 1000.0;
        return [(24, 1), (25, 1), (30, 1), (50, 1), (60, 1)].into_iter().find(|x| x.0 as f64 >= f).unwrap_or((60, 1));
    }
    (n, d)
}

fn chain(v: &mut Vid, f: &Frame) -> Result<String, String> {
    let mut c: Vec<String> = vec![];
    if v.deinterlace || f.is_interlaced() && !matches!(v.codec, VCodec::ProRes | VCodec::Ffv1) {
        c.push(format!("bwdif=mode=send_frame:deint={}", if v.deinterlace { "all" } else { "interlaced" }));
    }
    if v.fps.is_some() || steady(v.codec) {
        let (n, d) = rate_of(v);
        c.push(format!("fps={n}/{d}"));
    }
    match v.rotation {
        90 => c.push("transpose=clock".into()),
        180 => c.push("hflip,vflip".into()),
        270 => c.push("transpose=cclock".into()),
        _ => {}
    }
    let turned = v.rotation % 180 != 0;
    let r = f.raw();
    let (mut w, mut h) = if turned { (f.height(), f.width()) } else { (f.width(), f.height()) };
    let sar = if r.sample_aspect_ratio.num > 0 && r.sample_aspect_ratio.den > 0 { ff::q2d(r.sample_aspect_ratio) } else { 1.0 };
    let sar = if turned { 1.0 / sar } else { sar };
    let (ow, oh) = (w, h);
    let mut square = false;
    if v.codec == VCodec::Gif {
        w = (w as f64 * sar).round() as i32;
        square = true;
        let k = (480.0 / w as f64).min(1.0);
        (w, h) = ((w as f64 * k) as i32, (h as f64 * k) as i32);
    } else if let Some(m) = v.height.filter(|m| h.min(w) > *m && h.max(w) > *m) {
        // Upright videos count by their shorter side as well.
        let k = m as f64 / h.min(w) as f64;
        w = (w as f64 * sar * k).round() as i32;
        h = (h as f64 * k).round() as i32;
        square = true;
    }
    let even = !matches!(v.codec, VCodec::Gif | VCodec::Ffv1);
    if even {
        (w, h) = ((w + 1) & !1, (h + 1) & !1);
    }
    let plan = pixfmt::plan(f.pix_fmt());
    let color = plan.as_ref().map(|p| Color::of(f, p));
    let hdr = color.as_ref().is_some_and(|c| c.hdr());
    if v.with.is_none() && v.codec != VCodec::Gif {
        let deep = plan.as_ref().is_some_and(|p| p.depth > 8) && (hdr && v.codec == VCodec::Vp9 || matches!(v.codec, VCodec::Hevc | VCodec::Av1 | VCodec::ProRes | VCodec::Ffv1));
        v.with = Some(choose(v, w, h, f.pix_fmt(), deep)?);
    }
    let (name, fmt) = v.with.unwrap_or(("gif", P::AV_PIX_FMT_PAL8));
    let keeps_hdr = matches!(v.codec, VCodec::Hevc | VCodec::Av1 | VCodec::Vp9 | VCodec::ProRes | VCodec::Ffv1) && pixfmt::plan(fmt).is_some_and(|p| p.depth > 8);
    const SCALE: &str = "flags=lanczos+accurate_rnd+full_chroma_int";
    // The size may change in the middle of a source, but not in what is made of it.
    let open = v.enc.as_ref().map(|e| (v.cut.unwrap_or((e.raw().width, e.raw().height)), e.raw().sample_aspect_ratio));
    if let Some(((ew, eh), q)) = open {
        let es = if q.num > 0 && q.den > 0 { ff::q2d(q) } else { 1.0 };
        let wide = ow as f64 * sar / oh as f64 / es;
        let (pw, ph) = if wide > ew as f64 / eh as f64 { (ew, (ew as f64 / wide / 2.0).round() as i32 * 2) } else { ((eh as f64 * wide / 2.0).round() as i32 * 2, eh) };
        if (pw, ph) != (ow, oh) {
            c.push(format!("scale={pw}:{ph}:{SCALE}"));
        }
        if (pw, ph) != (ew, eh) {
            c.push(format!("pad={ew}:{eh}:(ow-iw)/4*2:(oh-ih)/4*2"));
        }
        c.push(format!("setsar={}/{}", q.num.max(1), q.den.max(1)));
        (w, h, square) = (ew, eh, false);
    } else if (w, h) != (ow, oh) {
        c.push(format!("scale={w}:{h}:{SCALE}"));
    }
    if hdr && !keeps_hdr {
        // A table made with the same arithmetic as the previews takes HDR to ordinary screens.
        let lut = still::tone_table(color.as_ref().unwrap(), 33);
        let p = std::env::temp_dir().join(format!("vlc-rust-{}-{}.cube", std::process::id(), crate::playlist::next_id()));
        std::fs::write(&p, lut).map_err(|e| e.to_string())?;
        let name = p.to_string_lossy().replace('\\', "/").replace(':', "\\:").replace('\'', "'\\''");
        c.push(format!("scale=in_color_matrix=bt2020:flags=bicubic,format=gbrp16le,lut3d=file='{name}':interp=tetrahedral,scale=out_color_matrix=bt709:out_range=tv,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv"));
        v.lut = Some(p);
    }
    if square {
        c.push("setsar=1".into());
    }
    if v.codec == VCodec::Gif {
        let fps = v.fps.unwrap_or(12.5).min(25.0);
        return Ok(format!("fps={fps}{}{},split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=sierra2_4a", if c.is_empty() { "" } else { "," }, c.join(",")));
    }
    c.push(format!("format={}", ff::pix_fmt_name(fmt)));
    let (dx, dy) = ((8 - w % 8) % 8, (8 - h % 8) % 8);
    if name == "libkvazaar" && (dx, dy) != (0, 0) {
        // It only takes whole blocks. What is added repeats the edge and is marked as not to be shown.
        c.push(format!("pad={}:{},fillborders=right={dx}:bottom={dy}:mode=smear", w + dx, h + dy));
        v.cut = Some((w, h));
    }
    Ok(c.join(","))
}

/// The first encoder that works on this computer. Many need a certain graphics card or driver, which
/// only shows when they are used.
fn choose(v: &Vid, w: i32, h: i32, src: P, deep: bool) -> Result<(&'static str, P), String> {
    let mut err = String::from("no encoder for this format");
    for name in v.codec.encoders().iter().copied().filter(|e| ff::has_encoder(e)) {
        let fmt = pick_format(name, src, deep, v.codec);
        let hardware = ["_nvenc", "_qsv", "_amf", "_mf"].iter().any(|e| name.ends_with(e));
        let r = if hardware { try_out(v, name, fmt, w, h) } else { Ok(()) };
        match r {
            Ok(()) => return Ok((name, fmt)),
            Err(e) => {
                log::info!("encoder {name} does not work here: {e}");
                err = format!("the picture cannot be encoded: {e}");
            }
        }
    }
    Err(err)
}

fn try_out(v: &Vid, name: &str, fmt: P, w: i32, h: i32) -> Result<(), ff::Error> {
    let mut f = Frame::video(fmt, w, h)?;
    let mut e = open_encoder(v, name, &f, false)?;
    for i in 0..3 {
        f.raw_mut().pts = i * 3600;
        e.send(Some(&f))?;
    }
    e.send(None)?;
    e.receive().map(|_| ())
}

fn pick_format(encoder: &str, src: P, deep: bool, codec: VCodec) -> P {
    let ok = ff::encoder_pix_fmts(encoder);
    let has = |f: &P| ok.is_empty() || ok.contains(f);
    let mut want = vec![];
    if codec == VCodec::Ffv1 {
        want.push(src);
    }
    if codec == VCodec::ProRes {
        want.push(P::AV_PIX_FMT_YUV422P10LE);
    }
    if deep {
        want.extend([P::AV_PIX_FMT_YUV420P10LE, P::AV_PIX_FMT_P010LE]);
    }
    want.extend([P::AV_PIX_FMT_YUV420P, P::AV_PIX_FMT_NV12]);
    want.into_iter().find(has).or_else(|| ok.iter().copied().find(|f| !ff::is_hw_format(*f))).unwrap_or(P::AV_PIX_FMT_YUV420P)
}

fn open_video(v: &Vid, g: &Frame, global: bool) -> Result<Encoder, String> {
    let mut e = open_encoder(v, v.with.map_or("gif", |w| w.0), g, global).map_err(says("the picture cannot be encoded"))?;
    if let Some((w, h)) = v.cut {
        e.cut_to(w, h).map_err(says("the picture cannot be encoded"))?;
    }
    Ok(e)
}

fn open_encoder(v: &Vid, name: &str, g: &Frame, global: bool) -> Result<Encoder, ff::Error> {
    let (n, d) = rate_of(v);
    let fps = n as f64 / d as f64;
    let (w, h) = (g.width(), g.height());
    let l = v.level.min(3);
    {
        let mut o: Vec<(&str, String)> = vec![];
        let mut bitrate = 0i64;
        let mut quality = None;
        // Bits per pixel that look about the same as the quality steps of the others.
        let bits = |k: f64| ((w as f64 * h as f64).powf(0.85) * fps.powf(0.75) * k) as i64;
        match name {
            "libx264" => o.extend([("crf", [27, 22, 18, 14][l].to_string()), ("preset", "medium".into())]),
            "libx265" => o.extend([("crf", [29, 25, 20, 16][l].to_string()), ("preset", "medium".into()), ("x265-params", "log-level=error".into())]),
            "libkvazaar" => {
                // Its code for AVX crashes on Windows: the compiler it is built with keeps values on the
                // stack in places such instructions do not accept.
                let plain = if cfg!(windows) { ",cpuid=0" } else { "" };
                o.push(("kvazaar-params", format!("preset=fast,qp={},period={}{plain}", [32, 28, 23, 18][l], (fps * 4.0 / 16.0).round().max(1.0) as i32 * 16)))
            }
            "libsvtav1" => o.extend([("crf", [42, 34, 27, 20][l].to_string()), ("preset", "7".into())]),
            "libaom-av1" => o.extend([("crf", [40, 32, 26, 20][l].to_string()), ("cpu-used", "6".into()), ("row-mt", "1".into())]),
            "libvpx-vp9" => o.extend([("crf", [38, 32, 26, 20][l].to_string()), ("row-mt", "1".into()), ("cpu-used", "3".into()), ("deadline", "good".into())]),
            "libvpx" => {
                o.extend([("crf", [18, 12, 8, 4][l].to_string()), ("cpu-used", "2".into())]);
                bitrate = bits([0.9, 1.6, 2.8, 5.0][l]);
            }
            "libtheora" => quality = Some([5, 7, 8, 10][l] * 118),
            "mpeg4" | "mpeg2video" | "wmv2" => {
                quality = Some([7, 4, 3, 2][l] * 118);
                o.push(("mbd", "rd".into()));
            }
            "prores_ks" => o.push(("profile", ["0", "2", "3", "3"][l].into())),
            "ffv1" => o.extend([("level", "3".into()), ("slicecrc", "1".into())]),
            "gif" => {}
            _ => bitrate = bits([1.0, 1.9, 3.4, 6.0][l] * if v.codec == VCodec::H264 { 1.0 } else { 0.62 }),
        }
        let o: Vec<(String, String)> = o.into_iter().map(|(a, b)| (a.to_string(), b)).collect();
        Encoder::open(name, &o, global, |c| {
            c.width = w;
            c.height = h;
            c.pix_fmt = g.pix_fmt();
            c.time_base = if steady(v.codec) { sys::AVRational { num: d, den: n } } else if v.codec == VCodec::Gif { sys::AVRational { num: 1, den: 100 } } else { TB };
            c.framerate = sys::AVRational { num: n, den: d };
            let r = g.raw();
            c.sample_aspect_ratio = r.sample_aspect_ratio;
            c.colorspace = r.colorspace;
            c.color_trc = r.color_trc;
            c.color_primaries = r.color_primaries;
            c.color_range = r.color_range;
            c.chroma_sample_location = r.chroma_location;
            // A key picture every few seconds, so that seeking stays quick.
            if !matches!(v.codec, VCodec::ProRes | VCodec::Ffv1 | VCodec::Gif) {
                c.gop_size = if v.codec == VCodec::Mpeg2 { 15 } else { (fps * 4.0).round() as i32 };
            }
            if v.in_order {
                c.max_b_frames = 0;
            } else if matches!(v.codec, VCodec::Mpeg4 | VCodec::Mpeg2) {
                c.max_b_frames = 2;
            }
            c.bit_rate = bitrate;
            if let Some(q) = quality {
                c.flags |= sys::AV_CODEC_FLAG_QSCALE as i32;
                c.global_quality = q;
            }
            c.thread_count = 0;
        })
    }
}

// ---------------------------------------------------------------- sound

fn audio_in(a: &mut Aud, f: &Frame, t: f64, end: Option<f64>, global: bool, made: &mut Vec<(Packet, sys::AVRational)>, pr: &Progress) -> Result<(), String> {
    let r = f.raw();
    let key = (r.format, r.sample_rate, r.ch_layout.nb_channels);
    if a.enc.is_none() {
        let e = open_audio(a, f, global)?;
        let mut n = pr.encoder.lock();
        if n.is_empty() {
            *n = ff::cstr(unsafe { (*e.raw().codec).name });
        }
        drop(n);
        if a.no_gap {
            a.head = e.raw().initial_padding as i64;
            a.sent = a.head;
        }
        a.enc = Some(e);
    }
    let (rate, ch) = {
        let c = a.enc.as_ref().unwrap().raw();
        (c.sample_rate, c.ch_layout.nb_channels as usize)
    };
    if a.res.is_none() || a.from != key {
        if let Some(mut r) = a.res.take() {
            let _ = r.convert(None, &mut a.fifo);
        }
        a.from = key;
        // Folding surround down must not clip: there is no limiter behind this one.
        let mix = MixOptions { normalize: true, ..Default::default() };
        a.res = Some(Resampler::new(&r.ch_layout, unsafe { std::mem::transmute::<i32, S>(r.format) }, r.sample_rate, rate, ch, mix).map_err(says("the sound cannot be converted"))?);
    }
    // Keep to the clock of the source: fill gaps, drop overlaps.
    let res = a.res.as_mut().unwrap();
    let have = a.sent + (a.fifo.len() / ch) as i64 + (res.delay() * rate as f64).round() as i64;
    let want = (t * rate as f64).round() as i64;
    let mut skip = 0usize;
    let off = want - have;
    if off > rate as i64 / 25 && off < rate as i64 * 600 {
        a.fifo.resize(a.fifo.len() + off as usize * ch, 0.0);
    } else if off < -(rate as i64 / 25) || have == a.head && off < 0 || a.sent == a.head && a.fifo.is_empty() && off < -2 {
        skip = (-off) as usize;
    }
    let before = a.fifo.len();
    res.convert(Some(f), &mut a.fifo).map_err(says("the sound cannot be converted"))?;
    if skip > 0 {
        let n = (skip * ch).min(a.fifo.len() - before);
        a.fifo.drain(before..before + n);
    }
    if let Some(e) = end {
        let most = ((e * rate as f64).round() as i64 - a.sent).max(0) as usize * ch;
        a.fifo.truncate(most);
    }
    audio_out(a, false, made)
}

fn audio_out(a: &mut Aud, last: bool, made: &mut Vec<(Packet, sys::AVRational)>) -> Result<(), String> {
    let Some(e) = &mut a.enc else { return Ok(()) };
    if last && let Some(r) = &mut a.res {
        let _ = r.convert(None, &mut a.fifo);
    }
    let (fmt, rate, ch, size) = {
        let c = e.raw();
        (c.sample_fmt, c.sample_rate, c.ch_layout.nb_channels as usize, c.frame_size)
    };
    let size = if size > 0 { size as usize } else { 4096 };
    let mut used = 0;
    loop {
        let left = a.fifo.len() / ch - used;
        if left < size && !(last && left > 0) {
            break;
        }
        let n = left.min(size);
        let mut f = Frame::audio(fmt, rate, ch as i32, n as i32).map_err(|e| e.to_string())?;
        f.raw_mut().ch_layout = unsafe { std::ptr::read(&e.raw().ch_layout) };
        store(&mut f, &a.fifo[used * ch..(used + n) * ch], ch, fmt, &mut a.noise);
        f.raw_mut().pts = a.sent;
        e.send(Some(&f)).map_err(says("the sound cannot be encoded"))?;
        a.sent += n as i64;
        used += n;
        while let Ok(p) = e.receive() {
            made.push((p, e.raw().time_base));
        }
    }
    a.fifo.drain(..used * ch);
    if last {
        let _ = e.send(None);
        while let Ok(p) = e.receive() {
            made.push((p, e.raw().time_base));
        }
    }
    Ok(())
}

/// Writes samples in the format an encoder wants, with noise shaping out what rounding would do.
fn store(f: &mut Frame, x: &[f32], ch: usize, fmt: S, seed: &mut u32) {
    let n = x.len() / ch;
    let mut rnd = || {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (*seed >> 8) as f32 / (1 << 24) as f32
    };
    let planar = matches!(fmt, S::AV_SAMPLE_FMT_FLTP | S::AV_SAMPLE_FMT_S16P | S::AV_SAMPLE_FMT_S32P | S::AV_SAMPLE_FMT_DBLP);
    let planes = f.raw().extended_data;
    // Triangular noise hides the steps of 16 bits; whole numbers pass untouched.
    let exact16 = x.iter().all(|v| (v * 32768.0).fract() == 0.0);
    for i in 0..n {
        for c in 0..ch {
            let v = x[i * ch + c];
            unsafe {
                let (p, k) = if planar { (*planes.add(c), i) } else { (*planes, i * ch + c) };
                match fmt {
                    S::AV_SAMPLE_FMT_FLT | S::AV_SAMPLE_FMT_FLTP => *(p as *mut f32).add(k) = v,
                    S::AV_SAMPLE_FMT_DBL | S::AV_SAMPLE_FMT_DBLP => *(p as *mut f64).add(k) = v as f64,
                    S::AV_SAMPLE_FMT_S32 | S::AV_SAMPLE_FMT_S32P => *(p as *mut i32).add(k) = (v as f64 * 2147483648.0).round().clamp(-2147483648.0, 2147483647.0) as i32,
                    _ => {
                        let d = if exact16 { 0.0 } else { rnd() - rnd() };
                        *(p as *mut i16).add(k) = (v * 32768.0 + d).round().clamp(-32768.0, 32767.0) as i16;
                    }
                }
            }
        }
    }
}

fn open_audio(a: &Aud, f: &Frame, global: bool) -> Result<Encoder, String> {
    let src = f.raw();
    let mut err = String::from("no encoder for this format");
    for name in a.codec.encoders().iter().filter(|e| ff::has_encoder(e)) {
        let rates = ff::encoder_rates(name);
        let want = a.rate.unwrap_or(src.sample_rate);
        // The same rate if possible, else the next higher one.
        let rate = if rates.is_empty() || rates.contains(&want) { want } else { rates.iter().copied().filter(|r| *r >= want).min().or(rates.iter().copied().max()).unwrap_or(48000) };
        let most = match a.codec {
            ACodec::Mp3 | ACodec::Mp2 | ACodec::Wma => 2,
            ACodec::Ac3 => 6,
            _ => 8,
        };
        let ch = a.channels.unwrap_or(src.ch_layout.nb_channels as usize).min(src.ch_layout.nb_channels as usize).clamp(1, most);
        let fmts = ff::encoder_sample_fmts(name);
        let deep = !matches!(unsafe { std::mem::transmute::<i32, S>(src.format) }, S::AV_SAMPLE_FMT_U8 | S::AV_SAMPLE_FMT_U8P | S::AV_SAMPLE_FMT_S16 | S::AV_SAMPLE_FMT_S16P);
        let order: &[S] = if a.codec.lossless() && !deep || a.codec == ACodec::Pcm16 {
            &[S::AV_SAMPLE_FMT_S16, S::AV_SAMPLE_FMT_S16P, S::AV_SAMPLE_FMT_S32, S::AV_SAMPLE_FMT_S32P]
        } else {
            &[S::AV_SAMPLE_FMT_FLTP, S::AV_SAMPLE_FMT_FLT, S::AV_SAMPLE_FMT_S32, S::AV_SAMPLE_FMT_S32P, S::AV_SAMPLE_FMT_S16, S::AV_SAMPLE_FMT_S16P]
        };
        let Some(fmt) = order.iter().copied().find(|f| fmts.is_empty() || fmts.contains(f)) else { continue };
        let kbps = a.kbps.max(32) as i64 * if ch > 2 { ch as i64 / 2 } else { 1 };
        let mut o: Vec<(String, String)> = vec![];
        if *name == "libopus" {
            o.push(("application".into(), "audio".into()));
        }
        if *name == "flac" {
            o.push(("compression_level".into(), "8".into()));
        }
        let r = Encoder::open(name, &o, global, |c| {
            c.sample_rate = rate;
            c.sample_fmt = fmt;
            c.time_base = sys::AVRational { num: 1, den: rate };
            unsafe {
                if ch == src.ch_layout.nb_channels as usize {
                    let _ = sys::av_channel_layout_copy(&mut c.ch_layout, &src.ch_layout);
                }
                if ch != src.ch_layout.nb_channels as usize || c.ch_layout.order == sys::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
                    sys::av_channel_layout_default(&mut c.ch_layout, ch as i32);
                }
            }
            if !a.codec.lossless() {
                c.bit_rate = kbps * 1000;
            } else if deep && matches!(fmt, S::AV_SAMPLE_FMT_S32 | S::AV_SAMPLE_FMT_S32P) {
                c.bits_per_raw_sample = 24;
            }
        });
        match r {
            Ok(e) => return Ok(e),
            Err(e) => {
                log::info!("encoder {name} does not work here: {e}");
                err = format!("the sound cannot be encoded: {e}");
            }
        }
    }
    Err(err)
}
