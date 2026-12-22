//! Subtitle tracks: collecting events from the media file, from separate files and from
//! closed captions.

pub mod ass;
pub mod fonts;
pub mod overlay;
pub mod render;

use crate::engine::info::{Kind, StreamInfo, codec_label, language_name};
use crate::ff::{self, Decoder, DecoderOptions, Input, Packet, SubItem, sys};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Bitmap {
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    /// Premultiplied RGBA.
    pub rgba: Vec<u8>,
}

pub enum Body {
    /// `Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text`
    Ass(String),
    Bitmap(Vec<Bitmap>),
}

pub struct Event {
    pub start: f64,
    pub end: f64,
    pub body: Body,
}

#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub enum TrackId {
    Stream(usize),
    File(PathBuf, usize),
    Captions,
}

pub struct Track {
    pub id: TrackId,
    pub label: String,
    pub lang: String,
    pub forced: bool,
    pub default: bool,
    /// ASS header with styles and script size.
    pub header: Arc<String>,
    /// Coordinate space of bitmap subtitles; zero if unknown.
    pub canvas: (i32, i32),
    pub events: Vec<Arc<Event>>,
    pub bitmap: bool,
    /// True for formats whose author controls the look.
    pub styled: bool,
    dec: Option<Decoder>,
    tb: sys::AVRational,
    pending: VecDeque<Packet>,
}

impl Track {
    pub fn from_stream(st: &sys::AVStream, info: &StreamInfo, id: TrackId, number: usize) -> Option<Track> {
        let dec = Decoder::open(st, &DecoderOptions { threads: 1, ..Default::default() }).ok()?;
        let id_codec = unsafe { (*st.codecpar).codec_id };
        let props = unsafe { sys::avcodec_descriptor_get(id_codec).as_ref().map_or(0, |d| d.props) };
        let bitmap = props & (1 << 16) != 0;
        Some(Track {
            id,
            label: info.label(number),
            lang: info.lang.clone(),
            forced: info.forced,
            default: info.default,
            header: Arc::new(dec.subtitle_header()),
            canvas: (info.width, info.height),
            events: vec![],
            bitmap,
            styled: matches!(info.codec.as_str(), "ass" | "ssa"),
            dec: Some(dec),
            tb: st.time_base,
            pending: VecDeque::new(),
        })
    }

    pub fn captions() -> Option<Track> {
        let dec = Decoder::bare(sys::AVCodecID::AV_CODEC_ID_EIA_608, &[("real_time", "1")]).ok()?;
        Some(Track {
            id: TrackId::Captions,
            label: "Closed captions".into(),
            lang: String::new(),
            forced: false,
            default: false,
            header: Arc::new(dec.subtitle_header()),
            canvas: (0, 0),
            events: vec![],
            bitmap: false,
            styled: false,
            dec: Some(dec),
            tb: sys::AVRational { num: 1, den: 1000 },
            pending: VecDeque::new(),
        })
    }

    /// Takes a packet whose timestamps are already relative to the start of the media.
    pub fn feed(&mut self, p: Packet, active: bool) {
        if self.bitmap && !active {
            // Decode bitmap tracks only once they are chosen; keep the recent past at hand.
            let t = p.raw().pts;
            let keep = (120.0 / ff::q2d(self.tb).max(1e-9)) as i64;
            while self.pending.front().is_some_and(|q| (t - q.raw().pts).abs() > keep) {
                self.pending.pop_front();
            }
            self.pending.push_back(p);
            return;
        }
        self.decode(&p);
    }

    pub fn activate(&mut self) {
        for p in std::mem::take(&mut self.pending) {
            self.decode(&p);
        }
    }

    fn decode(&mut self, p: &Packet) {
        let Some(dec) = &mut self.dec else { return };
        let Some(pts) = ff::ts_secs(p.raw().pts, self.tb) else { return };
        let Ok(Some(s)) = dec.subtitle(p) else { return };
        let start = pts + s.start;
        let mut end = s.end.map_or(f64::INFINITY, |e| pts + e);
        if end.is_infinite() && p.raw().duration > 0 && !self.bitmap {
            end = start + p.raw().duration as f64 * ff::q2d(self.tb);
        }
        // Formats without an end time run until the next event.
        for i in (0..self.events.len()).rev().take(64) {
            let e = &self.events[i];
            if e.end.is_infinite() && e.start < start - 1e-4 {
                let body = match &e.body {
                    Body::Ass(s) => Body::Ass(s.clone()),
                    Body::Bitmap(b) => Body::Bitmap(b.iter().map(|b| Bitmap { rgba: b.rgba.clone(), ..*b }).collect()),
                };
                self.events[i] = Arc::new(Event { start: e.start, end: start, body });
            }
        }
        if self.canvas.0 == 0 && self.bitmap {
            self.canvas = (dec.raw().width, dec.raw().height);
        }
        let mut bitmaps = vec![];
        for i in s.items {
            match i {
                SubItem::Ass(l) => {
                    // The first field only counts events in file order.
                    let l = l.split_once(',').map_or(l.as_str(), |x| x.1).to_string();
                    self.insert(Event { start, end, body: Body::Ass(l) });
                }
                SubItem::Bitmap { x, y, w, h, rgba } => bitmaps.push(Bitmap { x, y, w, h, rgba }),
            }
        }
        if !bitmaps.is_empty() {
            self.insert(Event { start, end, body: Body::Bitmap(bitmaps) });
            // Bitmaps are large; forget those far in the past.
            if self.events.len() > 200 {
                let cut = start - 600.0;
                self.events.retain(|e| e.end > cut);
            }
        }
    }

    fn insert(&mut self, e: Event) {
        let at = self.events.partition_point(|x| x.start <= e.start);
        // After seeking back the same packets are read again.
        let same = |x: &Event| match (&x.body, &e.body) {
            (Body::Ass(a), Body::Ass(b)) => a == b,
            (Body::Bitmap(a), Body::Bitmap(b)) => a.len() == b.len() && a.iter().zip(b).all(|(p, q)| (p.x, p.y, p.w, p.h) == (q.x, q.y, q.w, q.h)),
            _ => false,
        };
        let dup = self.events[..at].iter().rev().take_while(|x| x.start > e.start - 0.002).any(|x| same(x))
            || self.events[at..].iter().take_while(|x| x.start < e.start + 0.002).any(|x| same(x));
        if !dup {
            self.events.insert(at, Arc::new(e));
        }
    }

    pub fn active_at(&self, t: f64) -> Vec<Arc<Event>> {
        let to = self.events.partition_point(|e| e.start <= t);
        self.events[..to].iter().filter(|e| e.end > t).cloned().collect()
    }
}

#[derive(Default)]
pub struct Store {
    pub tracks: Vec<Track>,
    pub active: Option<TrackId>,
    /// A second track shown at the top, for learning languages.
    pub second: Option<TrackId>,
    /// Changes whenever anything visible might have changed.
    pub revision: u64,
}

impl Store {
    pub fn track(&self, id: &TrackId) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == *id)
    }
    pub fn feed(&mut self, stream: usize, p: Packet) {
        let id = TrackId::Stream(stream);
        let on = self.active.as_ref() == Some(&id) || self.second.as_ref() == Some(&id);
        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
            t.feed(p, on);
            self.revision += on as u64;
        }
    }
    pub fn select(&mut self, id: Option<TrackId>, second: bool) {
        if let Some(t) = id.as_ref().and_then(|i| self.tracks.iter_mut().find(|t| t.id == *i)) {
            t.activate();
        }
        if second {
            self.second = id;
        } else {
            if self.second == id {
                self.second = None;
            }
            self.active = id;
        }
        self.revision += 1;
    }
    pub fn add(&mut self, t: Track) -> TrackId {
        let id = t.id.clone();
        self.tracks.retain(|x| x.id != id);
        self.tracks.push(t);
        self.revision += 1;
        id
    }
    pub fn captions(&mut self, pts: f64, data: &[u8]) {
        if !self.tracks.iter().any(|t| t.id == TrackId::Captions) {
            match Track::captions() {
                Some(t) => self.tracks.push(t),
                None => return,
            }
        }
        let on = self.active == Some(TrackId::Captions);
        let t = self.tracks.iter_mut().find(|t| t.id == TrackId::Captions).unwrap();
        if let Ok(mut p) = Packet::from_data(data) {
            p.raw_mut().pts = (pts * 1000.0) as i64;
            p.raw_mut().dts = p.raw().pts;
            t.feed(p, on);
            self.revision += on as u64;
        }
    }
}

// ---------------------------------------------------------------- separate files

pub const EXTENSIONS: &[&str] =
    &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "smi", "sami", "txt", "mpl2", "mpl", "rt", "stl", "jss", "psb", "usf", "ttml", "mks", "lrc", "pjs", "aqt"];

/// Legacy encodings offered in the settings.
pub const ENCODINGS: &[(&str, &str)] = &[
    ("", "Automatic"),
    ("utf-8", "Unicode (UTF-8)"),
    ("utf-16le", "Unicode (UTF-16)"),
    ("windows-1252", "Western European"),
    ("windows-1250", "Central European"),
    ("windows-1251", "Cyrillic (Windows)"),
    ("koi8-r", "Cyrillic (KOI8-R)"),
    ("windows-1253", "Greek"),
    ("windows-1254", "Turkish"),
    ("windows-1255", "Hebrew"),
    ("windows-1256", "Arabic"),
    ("windows-1257", "Baltic"),
    ("windows-1258", "Vietnamese"),
    ("windows-874", "Thai"),
    ("gb18030", "Simplified Chinese"),
    ("big5", "Traditional Chinese"),
    ("shift_jis", "Japanese (Shift JIS)"),
    ("euc-jp", "Japanese (EUC)"),
    ("euc-kr", "Korean"),
];

/// Text of unknown encoding as UTF-8.
pub fn to_utf8(data: &[u8], fallback: &str) -> String {
    if let Some((enc, skip)) = encoding_rs::Encoding::for_bom(data) {
        return enc.decode_without_bom_handling(&data[skip..]).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(data) {
        return s.to_string();
    }
    // UTF-16 without a mark: every other byte of Latin text is zero.
    let n = data.len().min(400) & !1;
    let zeros = |odd: usize| data[..n].iter().skip(odd).step_by(2).filter(|b| **b == 0).count();
    if n > 16 && zeros(1) > n / 4 {
        return encoding_rs::UTF_16LE.decode_without_bom_handling(data).0.into_owned();
    }
    if n > 16 && zeros(0) > n / 4 {
        return encoding_rs::UTF_16BE.decode_without_bom_handling(data).0.into_owned();
    }
    let enc = encoding_rs::Encoding::for_label(fallback.as_bytes()).filter(|e| *e != encoding_rs::UTF_8).unwrap_or(encoding_rs::WINDOWS_1252);
    enc.decode_without_bom_handling(data).0.into_owned()
}

/// Loads every subtitle track of a file.
pub fn load_file(path: &Path, encoding: &str) -> Result<Vec<Track>, String> {
    let name = path.to_string_lossy().into_owned();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let binary = matches!(ext.as_str(), "idx" | "sup" | "mks" | "mkv" | "mp4") || (ext == "sub" && path.with_extension("idx").exists());
    let open = if binary {
        let p = if ext == "sub" { path.with_extension("idx").to_string_lossy().into_owned() } else { name.clone() };
        Input::open(&p, None, &[], Arc::default())
    } else {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        if data.len() > 64 << 20 {
            return Err("this is not a subtitle file".into());
        }
        Input::from_memory(&name, to_utf8(&data, encoding).into_bytes())
    };
    let mut input = open.map_err(|e| e.to_string())?;
    if binary {
        let _ = input.find_streams();
    }
    let info = crate::engine::info::MediaInfo::read(&input, &name);
    let mut tracks: Vec<(usize, Track)> = vec![];
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let many = info.of(Kind::Subtitle).count() > 1;
    for (n, s) in info.of(Kind::Subtitle).enumerate() {
        if let Some(mut t) = Track::from_stream(input.stream(s.index), s, TrackId::File(path.to_path_buf(), n), n + 1) {
            if t.lang.is_empty() {
                t.lang = lang_from_name(&file);
            }
            let l = language_name(&t.lang);
            let what = codec_label(&s.codec);
            t.label = if many || !l.is_empty() { format!("{} · {what} · {file}", if l.is_empty() { format!("Track {}", n + 1) } else { l }) } else { file.clone() };
            tracks.push((s.index, t));
        }
    }
    if tracks.is_empty() {
        return Err("no subtitles found in this file".into());
    }
    let mut p = Packet::new();
    while input.read(&mut p).is_ok() {
        if let Some((_, t)) = tracks.iter_mut().find(|(i, _)| *i == p.stream()) {
            t.decode(&p);
        }
        p.unref();
    }
    Ok(tracks.into_iter().map(|t| t.1).collect())
}

/// The language in names like `Film.en.srt` or `Film.Bengali.srt`.
fn lang_from_name(file: &str) -> String {
    file.rsplit('.')
        .skip(1)
        .take(3)
        .find_map(|p| {
            let n = language_name(p);
            let known = !n.is_empty() && (n != p || p.len() > 3);
            let by_name = ["english", "bengali", "bangla", "hindi", "arabic", "french", "german", "spanish", "urdu", "tamil"].contains(&p.to_lowercase().as_str());
            ((known && p.len() <= 6 && n != p) || by_name).then(|| p.to_string())
        })
        .unwrap_or_default()
}

/// Subtitle files that belong to a video: same name, next to it or in a subfolder.
pub fn sidecars(media: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (media.parent(), media.file_stem()) else { return vec![] };
    let stem = stem.to_string_lossy().to_lowercase();
    let mut out = vec![];
    let mut dirs = vec![(dir.to_path_buf(), false)];
    for d in ["Subs", "subs", "Subtitles", "subtitles", "Sub", "sub"] {
        dirs.push((dir.join(d), true));
        dirs.push((dir.join(d).join(media.file_stem().unwrap_or_default()), true));
    }
    let videos = std::fs::read_dir(dir).map(|r| r.flatten().filter(|e| crate::playlist::is_video(&e.path())).count()).unwrap_or(0);
    let mut seen = std::collections::HashSet::new();
    for (d, sub) in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        // Case-insensitive file systems list the same folder under several names.
        if !seen.insert(std::fs::canonicalize(&d).unwrap_or(d.clone())) {
            continue;
        }
        let own = sub && d.file_name() == media.file_stem();
        for e in rd.flatten() {
            let p = e.path();
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !EXTENSIONS.contains(&ext.as_str()) || p == media || (ext == "sub" && p.with_extension("idx").exists()) {
                continue;
            }
            let s = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            let rest = s.strip_prefix(&stem);
            let same = rest.is_some_and(|r| r.is_empty() || !r.starts_with(|c: char| c.is_alphanumeric()));
            // A lone film with a subtitle folder: everything in it is meant for that film.
            if (same && !(ext == "txt" && rest != Some(""))) || own || (sub && videos == 1 && ext != "txt") {
                out.push(p);
            }
        }
    }
    out.sort();
    out.truncate(40);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, data: &[u8]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vlcr-sub-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }
    fn text(t: &Track, i: usize) -> &str {
        match &t.events[i].body {
            Body::Ass(s) => s.rsplit(',').next().unwrap(),
            _ => panic!("bitmap"),
        }
    }

    #[test]
    fn reads_srt_in_several_encodings() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\nПривет\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nмир\r\n";
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(srt.encode_utf16().flat_map(|c| c.to_le_bytes())).collect();
        let cp = encoding_rs::WINDOWS_1251.encode(srt).0.into_owned();
        for (name, data, enc) in [("a.srt", srt.as_bytes(), ""), ("b.srt", &utf16[..], ""), ("c.ru.srt", &cp[..], "windows-1251")] {
            let t = load_file(&tmp(name, data), enc).unwrap();
            assert_eq!(t[0].events.len(), 2, "{name}");
            assert_eq!(text(&t[0], 0), "Привет", "{name}");
            assert_eq!((t[0].events[0].start, t[0].events[0].end), (1.0, 2.5));
            assert_eq!(t[0].active_at(2.0).len(), 1);
            assert_eq!(t[0].active_at(2.7).len(), 0);
        }
        assert_eq!(load_file(&tmp("c.ru.srt", &cp), "windows-1251").unwrap()[0].lang, "ru");
    }

    #[test]
    fn reads_other_formats() {
        let vtt = "WEBVTT\n\n00:01.000 --> 00:02.000\nHello <b>there</b>\n";
        let micro = "{25}{50}First|Second\n{60}{80}Third\n{90}{99}Fourth\n";
        let ass = "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Big,Arial,40\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 3,0:00:01.00,0:00:02.00,Big,,0,0,0,,{\\an8}Top, really\n";
        let v = load_file(&tmp("v.vtt", vtt.as_bytes()), "").unwrap();
        assert!(text(&v[0], 0).contains("there"));
        let m = load_file(&tmp("m.sub", micro.as_bytes()), "").unwrap();
        assert!(text(&m[0], 0).contains("First\\NSecond"));
        let a = load_file(&tmp("x.ass", ass.as_bytes()), "").unwrap();
        assert!(a[0].styled && a[0].header.contains("Style: Big,Arial,40"));
        match &a[0].events[0].body {
            Body::Ass(s) => assert_eq!(s, "3,Big,,0,0,0,,{\\an8}Top, really"),
            _ => unreachable!(),
        }
        assert!(load_file(&tmp("no.srt", b"just some words"), "").is_err());
    }

    #[test]
    fn finds_files_next_to_the_video() {
        let d = std::env::temp_dir().join(format!("vlcr-side-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Subs")).unwrap();
        for f in ["Film.mkv", "Film.srt", "Film.en.srt", "Film 2.mkv", "Film 2.srt", "Filmography.srt", "other.srt", "Subs/Film.bn.ass", "Subs/x.srt"] {
            std::fs::write(d.join(f), b"").unwrap();
        }
        let names: Vec<_> = sidecars(&d.join("Film.mkv")).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert!(names.contains(&"Film.srt".to_string()) && names.contains(&"Film.en.srt".to_string()) && names.contains(&"Film.bn.ass".to_string()));
        assert!(!names.contains(&"Filmography.srt".to_string()) && !names.contains(&"other.srt".to_string()) && !names.contains(&"x.srt".to_string()));
        let _ = std::fs::remove_dir_all(d);
    }
}
