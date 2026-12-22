//! The play queue, and reading and writing playlist files.

use crate::engine::info::{is_network, name_from_url, percent_decode};
use crate::settings::Repeat;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub const VIDEO_EXT: &[&str] = &[
    "3g2", "3gp", "3gp2", "3gpp", "amv", "asf", "avi", "avs", "av1", "bik", "divx", "drc", "dv", "dvr-ms", "evo", "f4v", "flv", "gvi", "gxf", "h264",
    "h265", "hevc", "264", "265", "ivf", "m1v", "m2p", "m2t", "m2ts", "m2v", "m4v", "mjpg", "mjpeg", "mkv", "mov", "mp2v", "mp4", "mp4v", "mpe", "mpeg", "mpeg1",
    "mpeg2", "mpeg4", "mpg", "mpv2", "mts", "mtv", "mxf", "nsv", "nuv", "obu", "ogm", "ogv", "ogx", "ps", "rec", "rm", "rmvb", "rpl", "thp", "tod", "tp",
    "trp", "ts", "tts", "vc1", "vob", "vro", "webm", "wm", "wmv", "wtv", "xesc", "y4m",
];
pub const AUDIO_EXT: &[&str] = &[
    "3ga", "669", "a52", "aac", "ac3", "adt", "adts", "aif", "aifc", "aiff", "alac", "amb", "amr", "aob", "ape", "au", "awb", "caf", "cda", "dff", "dsf", "dts",
    "dtshd", "eac3", "ec3", "flac", "gsm", "it", "kar", "m4a", "m4b", "m4p", "m5p", "mid", "mka", "mlp", "mod", "mp1", "mp2", "mp3", "mpa", "mpc", "mpga", "mus",
    "oga", "ogg", "oma", "opus", "qcp", "ra", "rmi", "s3m", "sid", "snd", "spx", "tak", "thd", "tta", "voc", "vqf", "w64", "wav", "wma", "wv", "xa", "xm",
];
pub const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff", "tga", "avif", "jxl", "heic", "ppm", "psd", "qoi"];
pub const PLAYLIST_EXT: &[&str] = &["m3u", "m3u8", "pls", "xspf", "asx", "wax", "wvx", "wpl", "cue", "ram", "b4s", "conf"];

pub fn ext_of(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}
pub fn is_video(p: &Path) -> bool {
    VIDEO_EXT.contains(&ext_of(p).as_str())
}
pub fn is_audio(p: &Path) -> bool {
    AUDIO_EXT.contains(&ext_of(p).as_str())
}
pub fn is_image(p: &Path) -> bool {
    IMAGE_EXT.contains(&ext_of(p).as_str())
}
pub fn is_playlist(p: &Path) -> bool {
    PLAYLIST_EXT.contains(&ext_of(p).as_str())
}
pub fn is_media(p: &Path) -> bool {
    is_video(p) || is_audio(p)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Entry {
    #[serde(skip)]
    pub id: u64,
    pub url: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Option<f64>,
    /// Part of the file to play, as used by cue sheets.
    pub start: Option<f64>,
    pub end: Option<f64>,
    /// Extra options for FFmpeg, e.g. a referrer or user agent.
    pub options: Vec<(String, String)>,
    #[serde(skip)]
    pub failed: bool,
    /// Came out of a list from the network, or was looked at as one already.
    #[serde(skip)]
    pub listed: bool,
}

pub fn next_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Relaxed)
}

impl Entry {
    pub fn new(url: impl Into<String>) -> Self {
        let url = url.into();
        Entry { id: next_id(), title: name_from_url(&url), url, ..Default::default() }
    }
    pub fn path(&self) -> Option<PathBuf> {
        path_from_url(&self.url)
    }
    pub fn is_video(&self) -> bool {
        self.path().is_some_and(|p| is_video(&p))
    }
    /// What to show in lists.
    pub fn display(&self) -> String {
        if self.artist.is_empty() { self.title.clone() } else { format!("{} – {}", self.artist, self.title) }
    }
}

/// The local file an address refers to, if any.
pub fn path_from_url(url: &str) -> Option<PathBuf> {
    if let Some(r) = url.strip_prefix("file://") {
        let r = percent_decode(r.strip_prefix("localhost").unwrap_or(r));
        // file:///C:/x and file://server/share/x on Windows.
        let b = r.as_bytes();
        let r = if b.len() > 2 && b[0] == b'/' && b[2] == b':' {
            r[1..].to_string()
        } else if cfg!(windows) && !b.is_empty() && b[0] != b'/' && b.get(1) != Some(&b':') {
            format!("//{r}")
        } else {
            r
        };
        return Some(PathBuf::from(if cfg!(windows) { r.replace('/', "\\") } else { r }));
    }
    // Windows itself knows how to reach shared folders.
    if cfg!(windows)
        && let Some(r) = url.strip_prefix("smb://")
    {
        let r = r.split_once('@').filter(|(who, _)| !who.contains('/')).map_or(r, |(_, r)| r);
        return Some(PathBuf::from(format!(r"\\{}", percent_decode(r).replace('/', r"\"))));
    }
    if is_network(url) || (url.contains("://") && !url.contains(":\\")) { None } else { Some(PathBuf::from(url)) }
}

pub fn url_from_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if s.starts_with('/') { "file://" } else { "file:///" });
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/:".contains(&b) { out.push(b as char) } else { out += &format!("%{b:02X}") }
    }
    out
}

// ---------------------------------------------------------------- queue

#[derive(Default, Clone)]
pub struct Playlist {
    pub items: Vec<Entry>,
    pub current: Option<u64>,
    /// Playing order while shuffled.
    order: Vec<u64>,
    pub shuffle: bool,
    pub revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    Title,
    Duration,
    Folder,
    Reverse,
    Random,
}

fn rng() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

pub fn shuffled<T>(v: &mut [T]) {
    for i in (1..v.len()).rev() {
        v.swap(i, (rng() % (i as u64 + 1)) as usize);
    }
}

impl Playlist {
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.items.iter().position(|e| e.id == id)
    }
    pub fn current_index(&self) -> Option<usize> {
        self.current.and_then(|c| self.index_of(c))
    }
    pub fn current_entry(&self) -> Option<&Entry> {
        self.current_index().map(|i| &self.items[i])
    }
    pub fn entry_mut(&mut self, id: u64) -> Option<&mut Entry> {
        self.revision += 1;
        self.items.iter_mut().find(|e| e.id == id)
    }
    fn touch(&mut self) {
        self.revision += 1;
        if self.shuffle {
            let known: std::collections::HashSet<u64> = self.items.iter().map(|e| e.id).collect();
            self.order.retain(|i| known.contains(i));
            let have: std::collections::HashSet<u64> = self.order.iter().copied().collect();
            let mut new: Vec<u64> = self.items.iter().map(|e| e.id).filter(|i| !have.contains(i)).collect();
            shuffled(&mut new);
            self.order.extend(new);
        }
    }
    pub fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        self.order.clear();
        if on {
            self.order = self.items.iter().map(|e| e.id).filter(|i| Some(*i) != self.current).collect();
            shuffled(&mut self.order);
            // What is playing comes first, so that everything else still gets its turn.
            if let Some(c) = self.current {
                self.order.insert(0, c);
            }
        }
    }
    pub fn add(&mut self, new: Vec<Entry>, at: Option<usize>) -> Option<u64> {
        let first = new.first().map(|e| e.id);
        let at = at.unwrap_or(self.items.len()).min(self.items.len());
        self.items.splice(at..at, new);
        self.touch();
        first
    }
    pub fn remove(&mut self, ids: &[u64]) {
        self.items.retain(|e| !ids.contains(&e.id));
        self.touch();
    }
    pub fn clear(&mut self) {
        self.items.clear();
        self.order.clear();
        self.current = None;
        self.touch();
    }
    /// Moves an entry so that it ends up before the one now at `to`.
    pub fn move_to(&mut self, id: u64, to: usize) {
        if let Some(from) = self.index_of(id) {
            let e = self.items.remove(from);
            let to = if to > from { to - 1 } else { to }.min(self.items.len());
            self.items.insert(to, e);
            self.revision += 1;
        }
    }
    pub fn sort(&mut self, by: SortBy) {
        match by {
            SortBy::Title => self.items.sort_by(|a, b| natural(&a.display(), &b.display())),
            SortBy::Duration => self.items.sort_by(|a, b| a.duration.unwrap_or(0.0).total_cmp(&b.duration.unwrap_or(0.0))),
            SortBy::Folder => self.items.sort_by(|a, b| natural(&a.url, &b.url)),
            SortBy::Reverse => self.items.reverse(),
            SortBy::Random => shuffled(&mut self.items),
        }
        self.revision += 1;
    }
    /// The entry `step` places away in playing order.
    pub fn neighbour(&self, step: isize, repeat: Repeat) -> Option<u64> {
        let seq: Vec<u64> = if self.shuffle { self.order.clone() } else { self.items.iter().map(|e| e.id).collect() };
        if seq.is_empty() {
            return None;
        }
        let Some(at) = self.current.and_then(|c| seq.iter().position(|i| *i == c)) else { return Some(seq[0]) };
        let to = at as isize + step;
        if (0..seq.len() as isize).contains(&to) {
            Some(seq[to as usize])
        } else if repeat == Repeat::All {
            Some(seq[to.rem_euclid(seq.len() as isize) as usize])
        } else {
            None
        }
    }
    pub fn total_duration(&self) -> f64 {
        self.items.iter().filter_map(|e| e.duration).sum()
    }
}

/// Orders "Episode 2" before "Episode 10".
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let num = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().filter(|c| c.is_ascii_digit()) {
                        s.push(*c);
                        it.next();
                    }
                    s.trim_start_matches('0').to_string()
                };
                let (m, n) = (num(&mut x), num(&mut y));
                match m.len().cmp(&n.len()).then_with(|| m.cmp(&n)) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
            (Some(p), Some(q)) => {
                match p.to_lowercase().cmp(q.to_lowercase()) {
                    Ordering::Equal => {}
                    o => return o,
                }
                x.next();
                y.next();
            }
        }
    }
}

// ---------------------------------------------------------------- collecting files

/// Media files in a folder and its subfolders, in natural order.
pub fn scan_folder(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut files = vec![];
    let mut dirs = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            continue;
        }
        if p.is_dir() {
            dirs.push(p);
        } else if is_media(&p) {
            files.push(p);
        }
    }
    let key = |a: &PathBuf, b: &PathBuf| natural(&a.to_string_lossy(), &b.to_string_lossy());
    files.sort_by(key);
    dirs.sort_by(key);
    if depth > 0 {
        for d in dirs {
            files.extend(scan_folder(&d, depth - 1));
            if files.len() > 20000 {
                break;
            }
        }
    }
    files
}

/// Turns whatever the user picked — files, folders, playlists, addresses — into entries.
pub fn collect(inputs: &[String]) -> Vec<Entry> {
    let mut out = vec![];
    for u in inputs {
        // An audio CD is a drive with a file for each track.
        let disc = u.strip_prefix("cdda://").map(|d| PathBuf::from(format!(r"{}\", d.trim_matches(['/', '\\']))));
        let Some(p) = disc.or_else(|| path_from_url(u)) else {
            out.push(Entry::new(u.clone()));
            continue;
        };
        if p.is_dir() {
            if p.join("VIDEO_TS").is_dir() || p.join("BDMV").is_dir() || p.file_name().is_some_and(|n| n == "VIDEO_TS") {
                out.push(Entry::new(p.to_string_lossy()));
            } else {
                out.extend(scan_folder(&p, 8).into_iter().map(|f| Entry::new(f.to_string_lossy())));
            }
        } else if is_playlist(&p)
            && let Some(l) = load(&p)
        {
            out.extend(l);
        } else {
            out.push(Entry::new(p.to_string_lossy()));
        }
    }
    out
}

// ---------------------------------------------------------------- playlist files

/// Reads a playlist file. `None` if it is a stream description rather than a list.
pub fn load(path: &Path) -> Option<Vec<Entry>> {
    let data = std::fs::read(path).ok().filter(|d| d.len() < 32 << 20)?;
    let base = path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    parse(&crate::subtitle::to_utf8(&data, ""), &ext_of(path), &base)
}

fn resolve(s: &str, base: &str) -> String {
    let s = s.trim();
    if let Some(p) = s.strip_prefix("file:").and_then(|_| path_from_url(s)) {
        return p.to_string_lossy().into_owned();
    }
    if s.contains("://") || Path::new(s).is_absolute() || (s.len() > 2 && s.as_bytes()[1] == b':') || base.is_empty() {
        return s.to_string();
    }
    if base.contains("://") {
        if let Some(r) = s.strip_prefix('/') {
            let host = base.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
            return format!("{host}/{r}");
        }
        return format!("{}/{s}", base.trim_end_matches('/'));
    }
    // Lists come from other systems, too.
    let s = if cfg!(windows) { s.replace('/', "\\") } else { s.replace('\\', "/") };
    Path::new(base).join(s).to_string_lossy().into_owned()
}

/// Reads what an address gave that holds no media: the list of a radio station or a podcast.
pub fn parse_remote(text: &str, url: &str) -> Option<Vec<Entry>> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let kind = ext_of(Path::new(path));
    let start = text.trim_start_matches(['\u{FEFF}', ' ', '\t', '\r', '\n']);
    let known = PLAYLIST_EXT.contains(&kind.as_str()) || start.starts_with("#EXTM3U") || start.lines().next().is_some_and(|l| l.contains("://") && !l.contains(' '));
    let head = start.get(..200.min(start.len())).unwrap_or(start).to_lowercase();
    if head.contains("<html") || head.contains("<!doctype html") || !(known || start.starts_with('<') || head.starts_with("[playlist]")) {
        return None;
    }
    let mut v = parse(start, &kind, &path[..path.rfind('/').map_or(path.len(), |i| i + 1)])?;
    v.retain(|e| e.url.contains("://") && e.url != url);
    v.iter_mut().for_each(|e| e.listed = true);
    Some(v).filter(|v| !v.is_empty())
}

/// The episodes of a podcast, in RSS or Atom.
fn parse_feed(text: &str) -> Vec<Entry> {
    let (item, rss) = if find_ci(text, "<item", 0).is_some() { ("item", true) } else { ("entry", false) };
    let about = &text[..find_ci(text, &format!("<{item}"), 0).unwrap_or(text.len())];
    let show = xml_text(about, "title").unwrap_or_default();
    let secs = |s: String| s.split(':').try_fold(0.0, |a, p| p.trim().parse::<f64>().ok().map(|p| a * 60.0 + p)).filter(|d| *d > 0.0);
    let one = |b: &str| {
        let url = if rss {
            xml_attr(b, "enclosure", "url").or_else(|| xml_attr(b, "media:content", "url"))
        } else {
            b.split("<link").skip(1).map(|l| format!("<link{l}")).find(|l| xml_attr(l, "link", "rel").as_deref() == Some("enclosure")).and_then(|l| xml_attr(&l, "link", "href"))
        };
        let mut e = Entry::new(url.filter(|u| u.contains("://"))?.trim());
        e.title = xml_text(b, "title").or_else(|| xml_text(b, "itunes:title")).unwrap_or_default();
        e.duration = xml_text(b, "itunes:duration").and_then(secs);
        e.artist = show.clone();
        e.album = show.clone();
        Some(e)
    };
    xml_blocks(text, item).into_iter().filter_map(one).collect()
}

pub fn parse(text: &str, kind: &str, base: &str) -> Option<Vec<Entry>> {
    let head = text.trim_start().get(..200.min(text.trim_start().len())).unwrap_or(text).to_lowercase();
    if head.starts_with("[playlist]") {
        return Some(parse_pls(text, base));
    }
    if text.contains("#EXT-X-") {
        return None; // HLS
    }
    // Comments and style sheets may come first.
    let top = text.get(..4000.min(text.len())).unwrap_or(text);
    if find_ci(top, "<rss", 0).is_some() || find_ci(top, "<rdf:RDF", 0).is_some() || find_ci(top, "<feed", 0).is_some() {
        return Some(parse_feed(text));
    }
    if head.contains("<asx") {
        return Some(xml_blocks(text, "entry").into_iter().filter_map(|e| entry_from(&xml_attr(e, "ref", "href")?, xml_text(e, "title"), None, base)).collect());
    }
    if head.contains("<playlist") || head.contains("xspf") {
        return Some(
            xml_blocks(text, "track")
                .into_iter()
                .filter_map(|t| {
                    let ms = xml_text(t, "duration").and_then(|d| d.parse::<f64>().ok());
                    let mut e = entry_from(&xml_text(t, "location")?, xml_text(t, "title"), ms.map(|m| m / 1000.0), base)?;
                    e.artist = xml_text(t, "creator").unwrap_or_default();
                    e.album = xml_text(t, "album").unwrap_or_default();
                    Some(e)
                })
                .collect(),
        );
    }
    if head.contains("<?wpl") || head.contains("<smil") {
        return Some(text.split("<media").skip(1).filter_map(|m| entry_from(&xml_attr(&format!("<media{m}"), "media", "src")?, None, None, base)).collect());
    }
    if kind == "cue" {
        return Some(parse_cue(text, base));
    }
    let mut out = vec![];
    let (mut title, mut dur, mut opts) = (None, None, vec![]);
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(i) = l.strip_prefix("#EXTINF:") {
            let (d, t) = i.split_once(',').unwrap_or((i, ""));
            dur = d.split_whitespace().next().and_then(|d| d.parse::<f64>().ok()).filter(|d| *d > 0.0);
            title = Some(t.trim().to_string()).filter(|t| !t.is_empty());
        } else if let Some(o) = l.strip_prefix("#EXTVLCOPT:") {
            if let Some((k, v)) = o.split_once('=') {
                match k.trim() {
                    "http-user-agent" => opts.push(("user_agent".to_string(), v.to_string())),
                    "http-referrer" => opts.push(("referer".to_string(), v.to_string())),
                    _ => {}
                }
            }
        } else if !l.starts_with('#')
            && let Some(mut e) = entry_from(l, title.take(), dur.take(), base)
        {
            e.options = std::mem::take(&mut opts);
            out.push(e);
        }
    }
    Some(out)
}

fn entry_from(loc: &str, title: Option<String>, duration: Option<f64>, base: &str) -> Option<Entry> {
    if loc.trim().is_empty() {
        return None;
    }
    let mut e = Entry::new(resolve(loc, base));
    if let Some(t) = title.filter(|t| !t.is_empty()) {
        e.title = t;
    }
    e.duration = duration;
    Some(e)
}

fn parse_pls(text: &str, base: &str) -> Vec<Entry> {
    let mut m = std::collections::BTreeMap::<u32, [Option<String>; 3]>::new();
    for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
        let k = k.trim().to_lowercase();
        for (i, p) in ["file", "title", "length"].iter().enumerate() {
            if let Some(n) = k.strip_prefix(p).and_then(|n| n.parse().ok()) {
                m.entry(n).or_default()[i] = Some(v.trim().to_string());
            }
        }
    }
    m.into_values().filter_map(|[f, t, l]| entry_from(&f?, t, l.and_then(|l| l.parse().ok()).filter(|d| *d > 0.0), base)).collect()
}

/// Splits an album stored as one file into its tracks.
fn parse_cue(text: &str, base: &str) -> Vec<Entry> {
    let unquote = |s: &str| s.trim().trim_matches('"').to_string();
    let (mut file, mut album, mut artist) = (String::new(), String::new(), String::new());
    let mut out: Vec<Entry> = vec![];
    let mut in_track = false;
    for l in text.lines().map(str::trim) {
        let (k, v) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
        match k.to_uppercase().as_str() {
            "FILE" => file = unquote(v.rsplit_once(char::is_whitespace).map_or(v, |x| x.0)),
            "TRACK" => {
                in_track = true;
                let mut e = Entry::new(resolve(&file, base));
                e.title = format!("Track {}", v.split_whitespace().next().unwrap_or("?").trim_start_matches('0'));
                e.album = album.clone();
                e.artist = artist.clone();
                out.push(e);
            }
            "TITLE" if in_track => out.last_mut().unwrap().title = unquote(v),
            "TITLE" => album = unquote(v),
            "PERFORMER" if in_track => out.last_mut().unwrap().artist = unquote(v),
            "PERFORMER" => artist = unquote(v),
            "INDEX" if in_track => {
                let mut p = v.split_whitespace();
                if p.next() == Some("01")
                    && let Some(t) = p.next()
                {
                    let n: Vec<f64> = t.split(':').filter_map(|x| x.parse().ok()).collect();
                    if n.len() == 3 {
                        let at = n[0] * 60.0 + n[1] + n[2] / 75.0;
                        let c = out.len() - 1;
                        out[c].start = Some(at);
                        if c > 0 && out[c - 1].url == out[c].url {
                            out[c - 1].end = Some(at);
                            out[c - 1].duration = out[c - 1].start.map(|s| at - s);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out += &rest[..i];
        rest = &rest[i..];
        let Some(j) = rest.find(';').filter(|j| *j < 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let e = &rest[1..j];
        let c = match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => e
                .strip_prefix('#')
                .and_then(|n| n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok()))
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[j + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn find_ci(hay: &str, needle: &str, from: usize) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    (from..h.len().saturating_sub(n.len()) + 1).find(|i| h[*i..].len() >= n.len() && h[*i..*i + n.len()].eq_ignore_ascii_case(n))
}

/// The contents of every `<tag …>…</tag>`.
pub fn xml_blocks<'a>(s: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
    let mut out = vec![];
    let mut at = 0;
    while let Some(i) = find_ci(s, &open, at) {
        let after = i + open.len();
        if !s[after..].starts_with(|c: char| c == '>' || c.is_whitespace()) {
            at = after;
            continue;
        }
        let Some(g) = s[after..].find('>') else { break };
        let Some(e) = find_ci(s, &close, after + g) else { break };
        out.push(&s[after + g + 1..e]);
        at = e + close.len();
    }
    out
}
pub fn xml_text(s: &str, tag: &str) -> Option<String> {
    let b = xml_blocks(s, tag).into_iter().next()?.trim();
    let b = b.strip_prefix("<![CDATA[").and_then(|b| b.strip_suffix("]]>")).map(str::to_string).unwrap_or_else(|| xml_unescape(b));
    Some(b.trim().to_string()).filter(|b| !b.is_empty())
}
pub fn xml_attr(s: &str, tag: &str, attr: &str) -> Option<String> {
    let i = find_ci(s, &format!("<{tag}"), 0)?;
    let t = &s[i..i + s[i..].find('>')?];
    let a = find_ci(t, &format!("{attr}="), 0)? + attr.len() + 1;
    let q = t[a..].chars().next().filter(|c| *c == '"' || *c == '\'')?;
    Some(xml_unescape(t[a + 1..].split(q).next()?))
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Writes the list as XSPF or M3U8, depending on the file name.
pub fn save(path: &Path, items: &[Entry]) -> std::io::Result<()> {
    let mut s = String::new();
    if ext_of(path) == "xspf" {
        s += "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<playlist version=\"1\" xmlns=\"http://xspf.org/ns/0/\">\n <trackList>\n";
        for e in items {
            let loc = e.path().map_or_else(|| e.url.clone(), |p| url_from_path(&p));
            s += &format!("  <track>\n   <location>{}</location>\n   <title>{}</title>\n", xml_escape(&loc), xml_escape(&e.title));
            if !e.artist.is_empty() {
                s += &format!("   <creator>{}</creator>\n", xml_escape(&e.artist));
            }
            if !e.album.is_empty() {
                s += &format!("   <album>{}</album>\n", xml_escape(&e.album));
            }
            if let Some(d) = e.duration {
                s += &format!("   <duration>{}</duration>\n", (d * 1000.0) as u64);
            }
            s += "  </track>\n";
        }
        s += " </trackList>\n</playlist>\n";
    } else {
        s += "#EXTM3U\n";
        for e in items {
            s += &format!("#EXTINF:{},{}\n{}\n", e.duration.map_or(-1, |d| d.round() as i64), e.display().replace('\n', " "), e.url);
        }
    }
    crate::settings::write_atomic(path, s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["ep 10", "Ep 2", "ep 1", "ep 02b", "a"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a", "ep 1", "Ep 2", "ep 02b", "ep 10"]);
    }

    #[test]
    fn file_addresses_round_trip() {
        let p = PathBuf::from("/tmp/বাংলা ছবি #1 100%.mkv");
        assert_eq!(path_from_url(&url_from_path(&p)), Some(p));
        assert_eq!(path_from_url("file:///C:/a%20b.mp4"), Some(PathBuf::from("C:/a b.mp4")));
        assert_eq!(path_from_url("http://x/y"), None);
        if cfg!(windows) {
            for (url, path) in [("file:///C:/a%20b.mp4", r"C:\a b.mp4"), ("file://nas/films/x.mkv", r"\\nas\films\x.mkv"), ("file://localhost/C:/x.mkv", r"C:\x.mkv"), ("smb://nas/films/x%20y.mkv", r"\\nas\films\x y.mkv"), ("smb://me:secret@nas/films", r"\\nas\films")] {
                assert_eq!(path_from_url(url).unwrap().to_string_lossy(), path);
            }
            let p = PathBuf::from(r"\\nas\films\x.mkv");
            assert_eq!(path_from_url(&url_from_path(&p)), Some(p));
        }
        assert_eq!(path_from_url("C:\\x\\y.mp4"), Some(PathBuf::from("C:\\x\\y.mp4")));
    }

    #[test]
    fn reads_common_playlists() {
        let m = parse("#EXTM3U\n#EXTVLCOPT:http-user-agent=X/1\n#EXTINF:123,Some – Title\nmusic/a.mp3\nhttp://h/b\n", "m3u", "/base").unwrap();
        let file = |p: &[&str]| p.iter().fold(PathBuf::from(p[0]), |a, b| a.join(b)).to_string_lossy().into_owned();
        assert_eq!((m[0].url.as_str(), m[0].title.as_str(), m[0].duration), (file(&["/base", "music", "a.mp3"]).as_str(), "Some – Title", Some(123.0)));
        assert_eq!(m[0].options, [("user_agent".to_string(), "X/1".to_string())]);
        assert_eq!(m[1].url, "http://h/b");
        assert!(parse("#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:4,\nseg.ts\n", "m3u8", "/b").is_none());
        let p = parse("[playlist]\nFile1=http://r/1\nTitle1=Radio\nLength1=-1\nFile2=x.ogg\n", "pls", "/b").unwrap();
        assert_eq!((p[0].title.as_str(), p[0].duration, p[1].url.as_str()), ("Radio", None, file(&["/b", "x.ogg"]).as_str()));
        let a = parse("<ASX version=\"3.0\"><Entry><Title>T &amp; U</Title><Ref href=\"http://s/1\"/></Entry></ASX>", "asx", "").unwrap();
        assert_eq!((a[0].title.as_str(), a[0].url.as_str()), ("T & U", "http://s/1"));
        let c = parse("PERFORMER \"P\"\nTITLE \"Al\"\nFILE \"d.flac\" WAVE\n TRACK 01 AUDIO\n  TITLE \"One\"\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  TITLE \"Two\"\n  INDEX 00 03:10:00\n  INDEX 01 03:12:37\n", "cue", "/m").unwrap();
        assert_eq!((c[0].end.unwrap() * 1000.0).round(), 192493.0);
        assert_eq!((c[1].title.as_str(), c[1].artist.as_str(), c[1].url.as_str()), ("Two", "P", file(&["/m", "d.flac"]).as_str()));
    }

    #[test]
    fn xspf_round_trip() {
        let mut e = Entry::new(if cfg!(windows) { r"C:\tmp\a & b.mp4" } else { "/tmp/a & b.mp4" });
        e.title = "A <b> & \"c\"".into();
        e.artist = "আর্টিস্ট".into();
        e.duration = Some(61.5);
        let f = std::env::temp_dir().join(format!("vlcr-{}.xspf", std::process::id()));
        save(&f, std::slice::from_ref(&e)).unwrap();
        let mut r = load(&f).unwrap().remove(0);
        r.id = e.id;
        assert_eq!(r, e);
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn playing_order() {
        let mut p = Playlist::default();
        p.add((0..5).map(|i| Entry::new(format!("/{i}"))).collect(), None);
        let ids: Vec<u64> = p.items.iter().map(|e| e.id).collect();
        assert_eq!(p.neighbour(1, Repeat::Off), Some(ids[0]));
        p.current = Some(ids[4]);
        assert_eq!(p.neighbour(1, Repeat::Off), None);
        assert_eq!(p.neighbour(1, Repeat::All), Some(ids[0]));
        // Shuffled, every item is still played exactly once.
        p.current = Some(ids[2]);
        p.set_shuffle(true);
        let mut seen = vec![ids[2]];
        while let Some(n) = p.neighbour(1, Repeat::Off) {
            p.current = Some(n);
            seen.push(n);
        }
        seen.sort();
        assert_eq!(seen, ids);
        p.move_to(ids[0], 5);
        assert_eq!(p.items.last().unwrap().id, ids[0]);
    }

    #[test]
    fn lists_from_the_network() {
        let urls = |v: &[Entry]| v.iter().map(|e| e.url.clone()).collect::<Vec<_>>();
        let v = parse_remote("[playlist]\nFile1=http://a.b:8000/live\nTitle1=The Station\nLength1=-1\n", "http://a.b/listen.pls?x=1").unwrap();
        assert_eq!((urls(&v), v[0].title.as_str(), v[0].listed), (vec!["http://a.b:8000/live".to_string()], "The Station", true));
        // Some stations only send the address.
        assert_eq!(urls(&parse_remote("http://a.b/one.mp3\r\n", "http://a.b/listen").unwrap()), ["http://a.b/one.mp3"]);
        assert_eq!(urls(&parse_remote("\u{FEFF}#EXTM3U\n#EXTINF:-1,One\nsub/one.ts\n", "https://a.b/tv/all.m3u").unwrap()), ["https://a.b/tv/sub/one.ts"]);
        for (t, u) in [("<!DOCTYPE html><html><a href='http://x/y.mp3'>", "http://a.b/x.m3u"), ("hello there", "http://a.b/x"), ("http://a.b/x", "http://a.b/x"), ("#EXTM3U\n#EXT-X-TARGETDURATION:5\nx.ts", "http://a.b/x.m3u8"), ("", "http://a.b/x.pls"), ("{\"error\": 1}", "http://a.b/x")] {
            assert!(parse_remote(t, u).is_none(), "{t}");
        }

        let rss = r#"<?xml version="1.0"?><!-- made by hand --><rss version="2.0" xmlns:itunes="x"><channel><title>Talk &amp; more</title>
            <item><title><![CDATA[Two <b>people</b>]]></title><enclosure url="https://c.d/2.mp3?a=1&amp;b=2" length="1" type="audio/mpeg"/><itunes:duration>1:02:03</itunes:duration></item>
            <item><title>Only text</title></item>
            <item><title>One</title><itunes:duration>90</itunes:duration><enclosure type="audio/mpeg" url='https://c.d/1.mp3'/></item></channel></rss>"#;
        let v = parse_remote(rss, "https://c.d/feed").unwrap();
        assert_eq!(urls(&v), ["https://c.d/2.mp3?a=1&b=2", "https://c.d/1.mp3"]);
        assert_eq!((v[0].title.as_str(), v[0].duration, v[0].artist.as_str()), ("Two <b>people</b>", Some(3723.0), "Talk & more"));
        assert_eq!((v[1].title.as_str(), v[1].duration), ("One", Some(90.0)));
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>A</title><entry><title>E</title><link rel="alternate" href="https://c.d/e.html"/><link href="https://c.d/e.ogg" rel="enclosure"/></entry></feed>"#;
        assert_eq!(urls(&parse_remote(atom, "https://c.d/atom.xml").unwrap()), ["https://c.d/e.ogg"]);
    }
}
