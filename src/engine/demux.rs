//! Opens the source, reads packets and hands them to the decoders.

use super::info::{Kind, MediaInfo, is_network, language_rank};
use super::queue::{Flush, Item, Opened};
use super::session::{Order, Selection, Session, Source, State, fresh};
use crate::ff::{self, Decoder, DecoderOptions, Input, Muxer, Packet, sys};
use crate::settings::{Passthrough, Settings};
use crate::subtitle::{self, Track, TrackId};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 192 << 20;

struct Demux {
    s: Arc<Session>,
    input: Input,
    info: Arc<MediaInfo>,
    /// Recent packets of the audio tracks not playing, so that switching to them is instant.
    aux: HashMap<usize, VecDeque<(Packet, f64)>>,
    bridge: Bridge,
    last: HashMap<usize, f64>,
    rec: Option<Recorder>,
    past: Past,
    rate_at: Instant,
    rate_bytes: u64,
    no_hw: bool,
}

/// Leads over jumps in the timestamps of broadcast streams and of recordings that were joined.
#[derive(Default)]
pub(crate) struct Bridge {
    shift: HashMap<usize, f64>,
    last: HashMap<usize, f64>,
}

impl Bridge {
    /// What to add to time `t` of stream `i`, so that it follows the times before it.
    pub fn over(&mut self, i: usize, t: f64) -> f64 {
        let mut s = self.shift.get(&i).copied().unwrap_or(0.0);
        if let Some(l) = self.last.get(&i) {
            let by = t + s - l;
            if !(-0.5..10.0).contains(&by) {
                // Another stream may have made the same jump already.
                let mine = s - by;
                s = self.shift.values().copied().find(|x| (x - mine).abs() < 1.5).unwrap_or(mine);
                log::info!("timestamps jump by {by:.1} s");
                self.shift.insert(i, s);
            }
        }
        self.last.insert(i, t + s);
        s
    }
}

pub fn run(s: Arc<Session>) {
    match open(&s) {
        Ok(d) => d.play(),
        Err(e) => {
            if !s.stopped() {
                log::warn!("cannot open {}: {e}", s.source.url);
                *s.state.lock() = State::Failed(e);
            }
            s.notify();
        }
    }
}

/// Turns discs and folders into something FFmpeg can open.
pub fn resolve(src: &Source) -> Result<Source, String> {
    let mut out = src.clone();
    if src.format.is_some() {
        return Ok(out);
    }
    let (scheme, rest) = src.url.split_once("://").map_or(("", src.url.as_str()), |(a, b)| (a, b));
    let path = PathBuf::from(if matches!(scheme, "dvd" | "bluray") { rest } else { &src.url });
    let vts = if path.join("VIDEO_TS").is_dir() { path.join("VIDEO_TS") } else { path.clone() };
    let is_iso = crate::playlist::ext_of(&path) == "iso";
    // An image of a Blu-ray has nothing a DVD has.
    let blu = is_iso && ff::has_protocol("bluray") && super::dvd::titles(&path).is_empty();
    if scheme == "bluray" || blu || path.join("BDMV").is_dir() {
        if ff::has_protocol("bluray") {
            out.url = format!("bluray:{}", path.display());
        } else {
            // Without the disc library, play the longest stream: that is the film.
            let big = std::fs::read_dir(path.join("BDMV/STREAM")).into_iter().flatten().flatten().filter(|e| crate::playlist::ext_of(&e.path()) == "m2ts");
            let big = big.max_by_key(|e| e.metadata().map(|m| m.len()).unwrap_or(0)).ok_or("no playable stream on this Blu-ray")?;
            out.url = big.path().to_string_lossy().into_owned();
        }
    } else if scheme == "dvd" || vts.join("VIDEO_TS.IFO").exists() || vts.join("video_ts.ifo").exists() || is_iso {
        if super::dvd::titles(&path).is_empty() {
            // Without its tables: the largest film there is.
            out.url = largest_title(&vts).ok_or(if is_iso || scheme == "dvd" { "there is no DVD in there" } else { "no title found on this DVD" })?;
        } else {
            out.url = path.to_string_lossy().into_owned();
        }
    } else if path.is_dir() {
        return Err("this folder holds no disc".into());
    }
    Ok(out)
}

/// The VOB files of the title set with the most data, joined.
fn largest_title(dir: &Path) -> Option<String> {
    let mut sets: HashMap<String, (u64, Vec<PathBuf>)> = HashMap::new();
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let n = e.file_name().to_string_lossy().to_uppercase();
        if n.starts_with("VTS_") && n.ends_with(".VOB") && !n.ends_with("_0.VOB") {
            let s = sets.entry(n[..6].to_string()).or_default();
            s.0 += e.metadata().map(|m| m.len()).unwrap_or(0);
            s.1.push(e.path());
        }
    }
    let mut v = sets.into_values().max_by_key(|s| s.0)?.1;
    v.sort();
    Some(format!("concat:{}", v.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("|")))
}

pub fn input_options(url: &str, set: &Settings, extra: &[(String, String)]) -> Vec<(String, String)> {
    let mut o: Vec<(String, String)> = vec![];
    let mut add = |k: &str, v: String| o.push((k.into(), v));
    let scheme = url.split("://").next().unwrap_or("").to_lowercase();
    if scheme.starts_with("http") {
        add("reconnect", "1".into());
        add("reconnect_streamed", "1".into());
        add("reconnect_delay_max", "5".into());
        add("icy", "1".into());
        let ua = if set.user_agent.is_empty() { format!("VLC/3.0.21 LibVLC/3.0.21 VLC-Rust/{}", env!("CARGO_PKG_VERSION")) } else { set.user_agent.clone() };
        add("user_agent", ua);
        if !set.http_proxy.is_empty() {
            add("http_proxy", set.http_proxy.clone());
        }
    }
    if scheme.starts_with("rtsp") && set.rtsp_tcp {
        add("rtsp_transport", "tcp".into());
    }
    if matches!(scheme.as_str(), "udp" | "rtp") {
        add("buffer_size", (4 << 20).to_string());
        add("fifo_size", "50000".into());
    }
    if url.contains("|") || scheme == "concat" || url.starts_with("concat:") {
        add("protocol_whitelist", "file,concat,crypto,data".into());
    }
    o.retain(|(k, _)| !extra.iter().any(|(e, _)| e == k));
    o.extend_from_slice(extra);
    o
}

fn open(s: &Arc<Session>) -> Result<Demux, String> {
    let set = s.settings.lock().clone();
    let src = resolve(&s.source)?;
    let net = is_network(&src.url);
    let opts = input_options(&src.url, &set, &src.options);
    s.interrupt.arm(net.then(|| Duration::from_secs(30)));
    let mut input = Input::open(&src.url, src.format.as_deref(), &opts, s.interrupt.clone()).map_err(|e| describe(e, net))?;
    input.find_streams().map_err(|e| describe(e, net))?;
    s.interrupt.arm(None);
    let mut info = MediaInfo::read(&input, &src.url);
    if src.format.is_some() {
        info.network = true;
        info.seekable = false;
    }
    if input.dvd.is_some() {
        info.titles = super::dvd::titles(Path::new(&src.url));
        info.on_title = super::dvd::wanted(&info.titles, &src.options).unwrap_or(1);
    }
    info.url = s.source.url.clone();
    if !info.has_video() && !info.has_audio() {
        return Err("there is nothing to play in this file".into());
    }
    let info = Arc::new(info);
    let _ = s.info.set(info.clone());

    let sel = Selection { video: pick_video(&input, &info), audio: pick_audio(&input, &info, &set) };
    *s.sel.lock() = sel;
    for i in 0..input.streams().len() {
        let st = info.stream(i);
        let use_it = match st.and_then(|x| x.kind) {
            Some(Kind::Video) => sel.video == Some(i),
            Some(_) => true,
            None => false,
        };
        input.set_discard(i, !use_it);
    }
    {
        let mut subs = s.subs.lock();
        for (n, st) in info.of(Kind::Subtitle).enumerate() {
            if let Some(t) = Track::from_stream(input.stream(st.index), st, TrackId::Stream(st.index), n + 1) {
                subs.add(t);
            }
        }
        if set.subs_enabled {
            let id = pick_subtitle(&subs.tracks, &set);
            subs.select(id, false);
        }
    }
    let mut d = Demux {
        s: s.clone(),
        input,
        info: info.clone(),
        aux: HashMap::new(),
        bridge: Bridge::default(),
        last: HashMap::new(),
        rec: None,
        past: Past::default(),
        rate_at: Instant::now(),
        rate_bytes: 0,
        no_hw: false,
    };
    // Decoders first: a file whose picture cannot be decoded should still give sound, and vice versa.
    if let Some(i) = sel.video
        && let Err(e) = d.open_decoder(Kind::Video, i)
    {
        s.notice(format!("Cannot decode the video ({}): {e}", info.stream(i).map_or("", |x| &x.codec)));
        s.sel.lock().video = None;
    }
    if let Some(i) = sel.audio
        && let Err(e) = d.open_decoder(Kind::Audio, i)
    {
        s.notice(format!("Cannot decode the audio ({}): {e}", info.stream(i).map_or("", |x| &x.codec)));
        s.sel.lock().audio = None;
    }
    let sel = s.selection();
    if sel == Selection::default() {
        return Err("no decoder for this kind of file".into());
    }
    spawn("video", s, super::picture::run);
    spawn("audio", s, super::sound::run);
    // Start at the beginning or where the user left off.
    let from = {
        let mut c = s.ctl.lock();
        let t = c.seek.take().map(|x| x.0).or(s.source.start).unwrap_or(0.0);
        let e = fresh();
        s.serial.store(e, Release);
        s.epoch.store(e, Release);
        s.clock.jump(t, e, sel.video.is_some(), sel.audio.is_some());
        t
    };
    if from > 0.0 {
        d.seek(from, true, s.serial(), s.epoch());
    } else {
        let f = Flush { serial: s.serial(), epoch: s.epoch(), target: 0.0, precise: true };
        s.vq.push(Item::Flush(f));
        s.aq.push(Item::Flush(f));
    }
    if info.network && set.network_caching_ms > 0 {
        s.clock.set_buffering(true);
    }
    *s.state.lock() = State::Ready;
    s.notify();
    if set.subs_autoload && !info.network {
        let s2 = s.clone();
        let _ = std::thread::Builder::new().name("subtitles".into()).spawn(move || load_sidecars(&s2));
    }
    Ok(d)
}

fn describe(e: ff::Error, net: bool) -> String {
    match e {
        e if e.is_exit() && net => "the server did not answer in time".into(),
        e => e.to_string(),
    }
}

/// Runs a part of the player on a thread of its own. Should it ever trip over something it did
/// not expect, the user hears about it, and the window goes on working.
pub(super) fn spawn(name: &str, s: &Arc<Session>, f: fn(Arc<Session>)) {
    let s = s.clone();
    let what = name.to_string();
    let run = move || {
        let s2 = s.clone();
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || f(s2))).is_err() {
            log::error!("the {what} thread failed");
            *s.state.lock() = State::Failed(format!("something went wrong inside the player ({what})"));
            s.stop();
            s.notify();
        }
    };
    std::thread::Builder::new().name(name.into()).spawn(run).expect("cannot start a thread");
}

fn pick_video(input: &Input, info: &MediaInfo) -> Option<usize> {
    input.best_stream(sys::AVMediaType::AVMEDIA_TYPE_VIDEO, None).filter(|i| info.stream(*i).is_some()).or_else(|| info.of(Kind::Video).next().map(|s| s.index))
}

fn pick_audio(input: &Input, info: &MediaInfo, set: &Settings) -> Option<usize> {
    let best = info
        .of(Kind::Audio)
        .filter(|a| !a.commentary)
        .filter_map(|a| language_rank(&a.lang, &set.audio_languages).map(|r| (r, !a.default, std::cmp::Reverse(a.channels), a.index)))
        .min();
    if let Some((.., i)) = best {
        return Some(i);
    }
    let flagged: Vec<_> = info.of(Kind::Audio).filter(|a| a.default).collect();
    if flagged.len() == 1 {
        return Some(flagged[0].index);
    }
    input.best_stream(sys::AVMediaType::AVMEDIA_TYPE_AUDIO, None).or_else(|| info.of(Kind::Audio).next().map(|s| s.index))
}

fn pick_subtitle(tracks: &[Track], set: &Settings) -> Option<TrackId> {
    let by_lang = tracks.iter().filter_map(|t| language_rank(&t.lang, &set.sub_languages).map(|r| (r, t.forced, t))).min_by_key(|x| (x.0, x.1));
    if let Some((.., t)) = by_lang {
        return Some(t.id.clone());
    }
    tracks.iter().find(|t| t.default || t.forced).map(|t| t.id.clone())
}

fn load_sidecars(s: &Arc<Session>) {
    let Some(p) = crate::playlist::path_from_url(&s.source.url) else { return };
    let set = s.settings.lock().clone();
    for f in subtitle::sidecars(&p) {
        if s.stopped() {
            return;
        }
        match subtitle::load_file(&f, &set.sub_encoding) {
            Ok(tracks) => {
                let mut subs = s.subs.lock();
                for t in tracks {
                    subs.add(t);
                }
            }
            Err(e) => log::info!("{}: {e}", f.display()),
        }
    }
    let mut subs = s.subs.lock();
    let has_files = subs.tracks.iter().any(|t| matches!(t.id, TrackId::File(..)));
    if set.subs_enabled && has_files {
        // A file put next to the video is there to be used, unless a preferred language is already on.
        let cur = subs.active.clone().and_then(|id| subs.track(&id).map(|t| (language_rank(&t.lang, &set.sub_languages).is_some(), t.forced)));
        if !cur.is_some_and(|(wanted, forced)| wanted && !forced) {
            let files: Vec<&Track> = subs.tracks.iter().filter(|t| matches!(t.id, TrackId::File(..))).collect();
            let best = files.iter().filter_map(|t| language_rank(&t.lang, &set.sub_languages).map(|r| (r, t.id.clone()))).min_by_key(|x| x.0).map(|x| x.1);
            let id = best.unwrap_or_else(|| files[0].id.clone());
            subs.select(Some(id), false);
        }
    }
    drop(subs);
    s.notify();
}

/// Hardware decoders to try, best first.
pub fn hw_order(set: &Settings) -> Vec<String> {
    if !set.hw_decoding {
        return vec![];
    }
    if !set.hw_device.is_empty() {
        return vec![set.hw_device.clone()];
    }
    let have = ff::hw_device_types();
    let want: &[&str] = if cfg!(windows) {
        &["d3d11va", "dxva2", "cuda"]
    } else {
        &["vaapi", "cuda", "vdpau", "vulkan"]
    };
    want.iter().filter(|w| have.iter().any(|h| h == *w)).map(|w| w.to_string()).collect()
}

impl Demux {
    fn open_decoder(&mut self, k: Kind, i: usize) -> Result<(), String> {
        let set = self.s.settings.lock().clone();
        let st = self.input.stream(i);
        let info = self.info.stream(i);
        let small = info.is_some_and(|x| (x.width as i64 * x.height as i64) < 640 * 480);
        let o = DecoderOptions {
            threads: set.decoder_threads,
            // Copying from the graphics card costs more than decoding a small picture.
            hw: if k == Kind::Video && !self.no_hw && !small && !self.info.is_image { hw_order(&set) } else { vec![] },
            skip_loop_filter: set.skip_loop_filter,
            ..Default::default()
        };
        let dec = Decoder::open(st, &o).map_err(|e| e.to_string())?;
        let pass = k == Kind::Audio && set.passthrough != Passthrough::Off;
        let bursts = if pass { ff::Bursts::open(st, set.passthrough == Passthrough::Hdmi).ok() } else { None };
        if k == Kind::Audio {
            self.s.coded.store(bursts.is_some(), Release);
        }
        let o = Opened { dec, time_base: st.time_base, fps: info.map_or(0.0, |x| x.fps), bursts };
        let q = if k == Kind::Video { &self.s.vq } else { &self.s.aq };
        q.push(Item::Open(Box::new(o)));
        Ok(())
    }

    fn play(mut self) {
        let mut pkt = Packet::new();
        let mut errors = 0;
        while !self.s.stopped() {
            self.commands();
            if self.s.eof.load(Acquire) || self.rested() {
                self.s.full.store(true, Release);
                self.s.check_buffering();
                let mut c = self.s.ctl.lock();
                if c.seek.is_none() && c.orders.is_empty() && !self.s.stopped() {
                    self.s.wake.wait_for(&mut c, Duration::from_millis(10));
                }
                continue;
            }
            self.s.full.store(false, Release);
            pkt.unref();
            let net = self.info.network;
            self.s.interrupt.arm(net.then(|| Duration::from_secs(60)));
            match self.input.read(&mut pkt) {
                Ok(()) => {
                    errors = 0;
                    if self.info.network && let Some(m) = self.input.new_metadata() {
                        self.announce(&m);
                    }
                    self.route(std::mem::take(&mut pkt));
                    self.s.check_buffering();
                }
                Err(e) if e.is_again() => std::thread::sleep(Duration::from_millis(5)),
                Err(_) if self.s.stopped() => break,
                Err(e) => {
                    let at_end = e.is_eof() || unsafe { self.input.raw().pb.as_ref().is_some_and(|p| p.eof_reached != 0) };
                    if !at_end {
                        // Damaged spot: keep going, the demuxer finds the next intact packet.
                        errors += 1;
                        if errors < 50 && !e.is_exit() {
                            continue;
                        }
                        self.s.notice(format!("Reading stopped: {}", describe(e, net)));
                    }
                    self.s.eof.store(true, Release);
                    self.s.vq.push(Item::Eof);
                    self.s.aq.push(Item::Eof);
                    self.s.notify();
                }
            }
        }
        if let Some(r) = self.rec.take() {
            r.finish(&self.s);
        }
    }

    /// Radio stations name the song that is on in between the sound.
    fn announce(&self, m: &[(String, String)]) {
        let get = |k: &str| m.iter().find(|(x, _)| x.eq_ignore_ascii_case(k)).map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty());
        let t = get("StreamTitle").or_else(|| match (get("artist"), get("title")) {
            (Some(a), Some(t)) => Some(format!("{a} – {t}")),
            (_, t) => t,
        });
        if t.is_some() && *self.s.now_playing.lock() != t {
            *self.s.now_playing.lock() = t;
            self.s.notify();
        }
    }

    /// Whether enough has been read ahead for now.
    fn rested(&self) -> bool {
        let sel = self.s.selection();
        let (v, a) = (self.s.vq.fill(), self.s.aq.fill());
        if v.bytes + a.bytes > MAX_BYTES {
            return true;
        }
        let want = if self.info.network { (self.s.settings.lock().network_caching_ms as f64 / 1000.0 * 4.0).max(20.0) } else { 2.5 };
        let ok = |f: super::queue::Fill| f.secs >= want || f.packets > 20000;
        (sel.video.is_none() || ok(v)) && (sel.audio.is_none() || ok(a))
    }

    fn commands(&mut self) {
        let (seek, orders, serial, epoch) = {
            let mut c = self.s.ctl.lock();
            if c.seek.is_none() && c.orders.is_empty() {
                return;
            }
            (c.seek.take(), std::mem::take(&mut c.orders), self.s.serial(), self.s.epoch())
        };
        for o in orders {
            match o {
                Order::Select(Kind::Audio, i) => self.select_audio(i, seek.is_some()),
                Order::Select(Kind::Video, i) => self.select_video(i),
                Order::Select(Kind::Subtitle, _) => {}
                Order::SoftwareVideo => {
                    self.no_hw = true;
                    self.select_video(self.s.selection().video);
                }
                Order::Record(p) => self.record(p),
            }
        }
        if let Some((t, precise)) = seek {
            self.seek(t, precise, serial, epoch);
        }
    }

    fn seek(&mut self, t: f64, precise: bool, serial: u64, epoch: u64) {
        let delay = *self.s.audio_delay.lock();
        let target = (t.min(t - delay)).max(0.0) + self.info.start;
        if self.info.seekable || !self.info.network {
            let r = self.input.seek(target);
            if let Err(e) = r {
                log::info!("seek to {t:.2}: {e}");
                if let Some(d) = self.info.duration {
                    let _ = self.input.seek_byte_ratio(t / d);
                }
            } else if let Some(v) = self.s.selection().video.filter(|_| !self.info.network && self.input.format_name().starts_with("mpeg")) {
                self.back_to_a_key_picture(v, target);
            }
        } else {
            self.s.notice("This stream cannot be rewound");
        }
        self.s.eof.store(false, Release);
        self.last.clear();
        self.bridge = Bridge::default();
        self.aux.clear();
        self.past = Past::default();
        let f = Flush { serial, epoch, target: t, precise };
        for q in [&self.s.vq, &self.s.aq] {
            q.clear();
            q.push(Item::Flush(f));
        }
    }

    /// Recordings of television and discs have no list of their key pictures, so a jump may end in
    /// front of any picture, and nothing could be shown until the next key picture comes. Goes back to
    /// where one can be read that is not later than `target`.
    fn back_to_a_key_picture(&mut self, video: usize, target: f64) {
        let mut p = Packet::new();
        for back in [0.0, 0.6, 1.6, 4.0, 10.0] {
            let to = (target - back).max(self.info.start);
            if back > 0.0 && self.input.seek(to).is_err() {
                break;
            }
            let mut found = to <= self.info.start;
            for _ in 0..20_000 {
                p.unref();
                if self.s.ctl.lock().seek.is_some() {
                    // The user has moved on already.
                    return;
                }
                if found || self.input.read(&mut p).is_err() {
                    break;
                }
                if p.stream() != video {
                    continue;
                }
                let tb = self.input.stream(video).time_base;
                let (shown, read) = (ff::ts_secs(p.raw().pts, tb), ff::ts_secs(p.raw().dts, tb));
                // Not every picture says when it is shown. It may be a few pictures after it is read.
                found = p.is_key() && shown.or(read.map(|t| t + 0.2)).is_some_and(|t| t <= target + 0.001);
                if read.or(shown).is_some_and(|t| t > target) {
                    break;
                }
            }
            if found {
                let _ = self.input.seek(to);
                return;
            }
        }
        let _ = self.input.seek(target);
    }

    fn select_video(&mut self, i: Option<usize>) {
        let old = self.s.selection().video;
        if let Some(o) = old {
            self.input.set_discard(o, true);
        }
        self.s.sel.lock().video = i;
        self.s.vq.clear();
        match i {
            None => self.s.vq.push(Item::Close),
            Some(i) => {
                self.input.set_discard(i, false);
                if let Err(e) = self.open_decoder(Kind::Video, i) {
                    self.s.notice(format!("Cannot decode this video track: {e}"));
                    self.s.sel.lock().video = None;
                    self.s.vq.push(Item::Close);
                    return;
                }
                // Pictures can only start at a keyframe.
                self.s.seek(self.s.clock.now(), true);
            }
        }
    }

    fn select_audio(&mut self, i: Option<usize>, seeking: bool) {
        self.s.sel.lock().audio = i;
        self.s.aq.clear();
        let Some(i) = i else {
            self.s.aq.push(Item::Close);
            return;
        };
        if let Err(e) = self.open_decoder(Kind::Audio, i) {
            self.s.notice(format!("Cannot decode this audio track: {e}"));
            self.s.sel.lock().audio = None;
            self.s.aq.push(Item::Close);
            return;
        }
        if seeking {
            return;
        }
        let now = self.s.clock.now();
        let recent = self.aux.remove(&i).unwrap_or_default();
        if recent.front().is_some_and(|p| p.1 <= now + 0.1) || !self.info.seekable {
            let epoch = fresh();
            self.s.epoch.store(epoch, Release);
            self.s.clock.jump(now, epoch, false, true);
            self.s.aq.push(Item::Flush(Flush { serial: self.s.serial(), epoch, target: now, precise: true }));
            for (p, t) in recent {
                self.s.aq.push(Item::Packet(p, t));
            }
            if self.s.eof.load(Acquire) {
                self.s.aq.push(Item::Eof);
            }
        } else {
            self.s.seek(now, true);
        }
    }

    fn route(&mut self, mut p: Packet) {
        let i = p.stream();
        if i >= self.input.streams().len() {
            return;
        }
        self.count(p.size());
        let tb = self.input.stream(i).time_base;
        let sel = self.s.selection();
        let Some(kind) = self.info.stream(i).and_then(|x| x.kind) else { return };

        // Make timestamps relative to the start, and bridge jumps in broadcast streams.
        let raw = p.raw();
        let stamp = if raw.dts != sys::AV_NOPTS_VALUE { raw.dts } else { raw.pts };
        let ts = ff::ts_secs(stamp, tb).map(|t| t - self.info.start);
        let shift = match ts {
            Some(t) if kind != Kind::Subtitle && self.input.format_flags() & sys::AVFMT_TS_DISCONT != 0 => self.bridge.over(i, t),
            _ => 0.0,
        };
        let ts = ts.map(|t| t + shift);
        let off = ((self.info.start - shift) / ff::q2d(tb).max(1e-12)).round() as i64;
        let r = p.raw_mut();
        if r.pts != sys::AV_NOPTS_VALUE {
            r.pts -= off;
        }
        if r.dts != sys::AV_NOPTS_VALUE {
            r.dts -= off;
        }
        let ts = ts.unwrap_or_else(|| self.last.get(&i).copied().unwrap_or(0.0));
        self.last.insert(i, ts);
        let now = self.s.clock.now();
        if kind != Kind::Video || sel.video == Some(i) {
            self.past.push(&p, ts, sel.video.map(|_| kind == Kind::Video && p.is_key()), now);
            if let Some(r) = &mut self.rec {
                r.add(p.clone(), ts);
                r.write_until(now, &self.s);
            }
        }
        match kind {
            Kind::Video if sel.video == Some(i) => self.s.vq.push(Item::Packet(p, ts)),
            Kind::Audio if sel.audio == Some(i) => self.s.aq.push(Item::Packet(p, ts)),
            Kind::Audio => {
                let now = self.s.clock.now();
                let q = self.aux.entry(i).or_default();
                q.push_back((p, ts));
                while q.len() > 1 && q[1].1 < now - 0.2 {
                    q.pop_front();
                }
            }
            Kind::Subtitle => {
                self.s.subs.lock().feed(i, p);
            }
            _ => {}
        }
    }

    fn count(&mut self, n: usize) {
        self.s.stats.bytes.fetch_add(n as u64, Relaxed);
        self.rate_bytes += n as u64;
        let t = self.rate_at.elapsed().as_secs_f64();
        if t > 1.0 {
            self.s.stats.bitrate.store((self.rate_bytes as f64 * 8.0 / t) as u64, Relaxed);
            self.rate_at = Instant::now();
            self.rate_bytes = 0;
        }
    }

    fn record(&mut self, to: Option<PathBuf>) {
        if let Some(r) = self.rec.take() {
            r.finish(&self.s);
        }
        let Some(p) = to else { return };
        match Recorder::new(&p, &self.input, &self.info, self.s.selection()) {
            Ok(mut r) => {
                // Begin with what is on the screen, not with what is being read.
                self.past.trim(self.s.clock.now(), self.s.selection().video.is_some());
                for (p, t) in self.past.q.iter() {
                    r.add(p.clone(), *t);
                }
                r.write_until(self.s.clock.now(), &self.s);
                self.rec = Some(r);
                *self.s.recording.lock() = Some(p);
            }
            Err(e) => self.s.notice(format!("Cannot record: {e}")),
        }
        self.s.notify();
    }
}

/// What has been read since the last key picture that has been shown, and everything after it.
#[derive(Default)]
struct Past {
    q: VecDeque<(Packet, f64)>,
    /// Time and place in the queue of the key pictures; places count from the very first packet.
    keys: VecDeque<(f64, u64)>,
    first: u64,
    bytes: usize,
}

impl Past {
    /// `key` tells whether this is a key picture; it is `None` where there are no pictures.
    fn push(&mut self, p: &Packet, t: f64, key: Option<bool>, now: f64) {
        if key == Some(true) {
            self.keys.push_back((t, self.first + self.q.len() as u64));
        }
        self.bytes += p.size();
        self.q.push_back((p.clone(), t));
        self.trim(now, key.is_some());
    }
    /// Lets go of what lies before the key picture that belongs to `now`.
    fn trim(&mut self, now: f64, pictures: bool) {
        while self.keys.len() > 1 && (self.keys[1].0 <= now || self.bytes > MAX_BYTES) {
            self.keys.pop_front();
            while self.first < self.keys[0].1 {
                self.drop_first();
            }
        }
        while !pictures && self.q.front().is_some_and(|x| x.1 < now - 0.1) || self.bytes > MAX_BYTES * 2 {
            self.drop_first();
        }
    }
    fn drop_first(&mut self) {
        if let Some((p, _)) = self.q.pop_front() {
            self.bytes -= p.size();
            self.first += 1;
        }
    }
}

/// Copies the packets being played to a file without re-encoding.
struct Recorder {
    mux: Muxer,
    map: HashMap<usize, usize>,
    video: Option<usize>,
    path: PathBuf,
    /// Packets that have been read but not played yet.
    wait: VecDeque<(Packet, f64)>,
    /// First time written, subtracted from all others.
    zero: Option<f64>,
    last: HashMap<usize, i64>,
    tb: HashMap<usize, sys::AVRational>,
    failed: bool,
}

impl Recorder {
    fn new(path: &Path, input: &Input, info: &MediaInfo, sel: Selection) -> Result<Recorder, String> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let mut mux = Muxer::create(&path.to_string_lossy(), None, Arc::default()).map_err(|e| e.to_string())?;
        let (mut map, mut tb) = (HashMap::new(), HashMap::new());
        for s in &info.streams {
            let st = input.stream(s.index);
            let id = unsafe { (*st.codecpar).codec_id };
            let wanted = match s.kind {
                Some(Kind::Video) => sel.video == Some(s.index),
                Some(_) => true,
                None => false,
            };
            if wanted && mux.accepts(id) {
                map.insert(s.index, mux.add_copy(st).map_err(|e| e.to_string())?);
                tb.insert(s.index, st.time_base);
            }
        }
        if map.is_empty() {
            return Err("this container cannot hold the stream".into());
        }
        mux.set_metadata(&info.metadata);
        mux.start(&[]).map_err(|e| e.to_string())?;
        Ok(Recorder { mux, video: sel.video.filter(|v| map.contains_key(v)), map, path: path.to_path_buf(), wait: VecDeque::new(), zero: None, last: HashMap::new(), tb, failed: false })
    }

    fn add(&mut self, p: Packet, t: f64) {
        self.wait.push_back((p, t));
    }

    /// Writes what has been played up to `now`.
    fn write_until(&mut self, now: f64, s: &Session) {
        while self.wait.front().is_some_and(|w| w.1 <= now) {
            let (p, t) = self.wait.pop_front().unwrap();
            if let Err(e) = self.write(p, t)
                && !std::mem::replace(&mut self.failed, true)
            {
                s.notice(format!("Recording problem: {e}"));
            }
        }
    }

    fn write(&mut self, mut p: Packet, t: f64) -> ff::Result<()> {
        let i = p.stream();
        let (Some(out), Some(tb)) = (self.map.get(&i).copied(), self.tb.get(&i).copied()) else { return Ok(()) };
        if self.zero.is_none() {
            if self.video.is_some() && (self.video != Some(i) || !p.is_key()) {
                return Ok(());
            }
            self.zero = Some(ff::ts_secs(p.raw().pts, tb).unwrap_or(t).min(t));
        }
        let off = (self.zero.unwrap() / ff::q2d(tb)).round() as i64;
        let r = p.raw_mut();
        for t in [&mut r.pts, &mut r.dts] {
            if *t != sys::AV_NOPTS_VALUE {
                *t -= off;
            }
        }
        let d = if r.dts != sys::AV_NOPTS_VALUE { r.dts } else { r.pts };
        let l = self.last.entry(i).or_insert(i64::MIN);
        // Seeking while recording would send time backwards; leave those packets out.
        if d <= *l || r.pts != sys::AV_NOPTS_VALUE && r.pts < 0 {
            return Ok(());
        }
        *l = d;
        self.mux.write(p, out, tb)
    }

    fn finish(mut self, s: &Session) {
        let now = s.clock.now();
        while self.wait.front().is_some_and(|w| w.1 <= now) {
            let (p, t) = self.wait.pop_front().unwrap();
            let _ = self.write(p, t);
        }
        *s.recording.lock() = None;
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match self.mux.finish() {
            Ok(()) => log::info!("recording saved: {name}"),
            Err(e) => s.notice(format!("Recording could not be finished: {e}")),
        }
    }
}
