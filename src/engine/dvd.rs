//! DVDs: which titles there are — the film, what comes with it, the episodes of a series — and reading
//! one of them as a single stream. Works from the tables on the disc, in a drive, a folder or an image.
//!
//! A title is a list of cells, stretches of the disc that may lie anywhere and whose clocks may start
//! again. Here they become one stream with one clock, which FFmpeg reads like any other MPEG file.

use crate::ff::{self, Input, Interrupt};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SECTOR: usize = 2048;
/// Sectors read in one go.
const AT_ONCE: usize = 32;
/// Time of the first picture, in ticks of 1/90000 s. What is needed before it must not be negative.
const BASE: i64 = 900_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Title {
    /// Counted from 1.
    pub number: u32,
    pub chapters: u32,
    pub secs: f64,
}

/// Where the files of the disc are.
enum Disc {
    Folder(PathBuf),
    /// An image with, for each file, its name, first sector and size.
    Image(PathBuf, Vec<(String, u32, u32)>),
}

fn at16(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}
fn at32(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize)
}

fn sectors(f: &mut File, first: u32, size: u32) -> Option<Vec<u8>> {
    // Neither tables nor folders are ever larger.
    let mut b = vec![0; size.min(16 << 20) as usize];
    f.seek(SeekFrom::Start(first as u64 * SECTOR as u64)).ok()?;
    f.read_exact(&mut b).ok()?;
    Some(b)
}

/// The entries of a folder in an ISO 9660 image.
fn list(b: &[u8]) -> Vec<(String, u32, u32)> {
    let mut v = vec![];
    for s in b.chunks(SECTOR) {
        let mut i = 0;
        while let Some(n) = s.get(i).map(|n| *n as usize).filter(|n| *n > 33 && i + n <= s.len()) {
            let e = &s[i..i + n];
            let le = |k: usize| u32::from_le_bytes(e[k..k + 4].try_into().unwrap());
            let name = e.get(33..33 + e[32] as usize).map(|n| String::from_utf8_lossy(n).split(';').next().unwrap_or("").to_uppercase()).unwrap_or_default();
            v.push((name, le(2), le(10)));
            i += n;
        }
    }
    v
}

impl Disc {
    fn open(path: &Path) -> Option<Disc> {
        if path.is_dir() {
            let d = path.join("VIDEO_TS");
            return Some(Disc::Folder(if d.is_dir() { d } else { path.to_path_buf() }));
        }
        let mut f = File::open(path).ok()?;
        let head = sectors(&mut f, 16, SECTOR as u32).filter(|h| &h[1..6] == b"CD001")?;
        let le = |k: usize| u32::from_le_bytes(head[k..k + 4].try_into().unwrap());
        let root = list(&sectors(&mut f, le(158), le(166))?);
        let v = root.iter().find(|e| e.0 == "VIDEO_TS")?;
        let files = list(&sectors(&mut f, v.1, v.2)?);
        Some(Disc::Image(path.to_path_buf(), files))
    }

    /// A file, where in it the wanted one begins, and how many sectors that has.
    fn find(&self, name: &str) -> Option<(File, u32, u32)> {
        match self {
            Disc::Folder(d) => {
                // Some systems show the names in small letters.
                let f = File::open(d.join(name)).or_else(|_| File::open(d.join(name.to_lowercase()))).ok()?;
                let n = f.metadata().ok()?.len().div_ceil(SECTOR as u64);
                Some((f, 0, n.try_into().ok()?))
            }
            Disc::Image(p, files) => {
                let (_, first, size) = files.iter().find(|e| e.0 == name)?;
                Some((File::open(p).ok()?, *first, size.div_ceil(SECTOR as u32)))
            }
        }
    }

    fn file(&self, name: &str) -> Option<Vec<u8>> {
        match self {
            Disc::Folder(d) => std::fs::read(d.join(name)).or_else(|_| std::fs::read(d.join(name.to_lowercase()))).ok(),
            Disc::Image(p, files) => {
                let (_, first, size) = files.iter().find(|e| e.0 == name)?;
                sectors(&mut File::open(p).ok()?, *first, *size)
            }
        }
    }
}

/// A length of time as DVDs write it: hours, minutes, seconds and pictures in decimal digits.
fn time(b: &[u8]) -> f64 {
    let two = |x: u8| (x >> 4) as f64 * 10.0 + (x & 15) as f64;
    let fps = if b[3] >> 6 == 1 { 25.0 } else { 30000.0 / 1001.0 };
    two(b[0]) * 3600.0 + two(b[1]) * 60.0 + two(b[2]) + two(b[3] & 0x3F) / fps
}

/// The chapters of title `n` of a set, as pairs of chain and program. A chain is a list of cells.
fn parts(ifo: &[u8], n: usize) -> Option<Vec<(usize, usize)>> {
    let table = at32(ifo, 0xC8)? * SECTOR;
    let from = at32(ifo, table + 8 + n.checked_sub(1)? * 4)?;
    let to = if n < at16(ifo, table)? { at32(ifo, table + 8 + n * 4)? } else { at32(ifo, table + 4)? + 1 };
    (from..to.min(from + 4000)).step_by(4).map(|i| Some((at16(ifo, table + i)?, at16(ifo, table + i + 2)?))).collect()
}

/// Where chain `c` begins.
fn chain(ifo: &[u8], c: usize) -> Option<usize> {
    let table = at32(ifo, 0xCC)? * SECTOR;
    Some(table + at32(ifo, table + 8 + c.checked_sub(1)? * 8 + 4)?)
}

/// The chains of a title, each of them once.
fn chains(parts: &[(usize, usize)]) -> Vec<usize> {
    let mut v: Vec<usize> = vec![];
    parts.iter().filter(|p| p.0 > 0).for_each(|p| if !v.contains(&p.0) { v.push(p.0) });
    v
}

/// The table of all titles: the set and the number in it for each, and how many chapters it has.
fn table(d: &Disc) -> Option<Vec<(u8, usize, u32)>> {
    let main = d.file("VIDEO_TS.IFO").filter(|b| b.starts_with(b"DVDVIDEO-VMG"))?;
    let table = at32(&main, 0xC4)? * SECTOR;
    (0..at16(&main, table)?.min(99)).map(|i| main.get(table + 8 + i * 12..table + 20 + i * 12).map(|e| (e[6], e[7] as usize, u16::from_be_bytes([e[2], e[3]]) as u32))).collect()
}

fn set_info(d: &Disc, set: u8) -> Option<Vec<u8>> {
    d.file(&format!("VTS_{set:02}_0.IFO"))
}

/// All titles of a disc. Empty if it is none.
pub fn titles(path: &Path) -> Vec<Title> {
    let read = || -> Option<Vec<Title>> {
        let d = Disc::open(path)?;
        let mut sets: Vec<(u8, Option<Vec<u8>>)> = vec![];
        let mut v = vec![];
        for (i, (set, n, chapters)) in table(&d)?.into_iter().enumerate() {
            if !sets.iter().any(|s| s.0 == set) {
                sets.push((set, set_info(&d, set)));
            }
            let ifo = sets.iter().find(|s| s.0 == set).and_then(|s| s.1.as_ref());
            let length = |b: &Vec<u8>| -> Option<f64> { chains(&parts(b, n)?).into_iter().map(|c| chain(b, c).and_then(|at| b.get(at + 4..at + 8)).map(time)).sum() };
            v.push(Title { number: i as u32 + 1, chapters, secs: ifo.and_then(length).unwrap_or(0.0) });
        }
        Some(v)
    };
    read().unwrap_or_default()
}

/// The film, most likely.
pub fn longest(t: &[Title]) -> Option<u32> {
    // Discs often list the same film several times; the first is the one meant to be seen.
    let most = t.iter().map(|t| t.secs).fold(0.0, f64::max);
    t.iter().find(|t| t.secs >= most * 0.98).map(|t| t.number)
}

/// The title that `options` ask for, or else the longest.
pub fn wanted(t: &[Title], options: &[(String, String)]) -> Option<u32> {
    options.iter().find(|o| o.0 == "title").and_then(|o| o.1.parse().ok()).filter(|n| t.iter().any(|t| t.number == *n)).or_else(|| longest(t))
}

// ---------------------------------------------------------------- one title

/// A stretch of the disc.
#[derive(Clone, Debug, PartialEq)]
struct Cell {
    /// Sectors, counted from the start of the pictures of the set. The last one belongs to it.
    first: u32,
    last: u32,
    /// Its clock has nothing to do with that of the cell before.
    jump: bool,
    /// When it is due, in seconds.
    at: f64,
}

/// A sound or subtitle track, with the number FFmpeg knows it by.
#[derive(Clone, Debug, PartialEq)]
struct Voice {
    id: i32,
    lang: String,
    /// What the disc says about it: 2 for the visually impaired, 3 and up for the director's comments.
    kind: u8,
}

#[derive(Debug, Default)]
struct Plan {
    cells: Vec<Cell>,
    chapters: Vec<f64>,
    sound: Vec<Voice>,
    subs: Vec<Voice>,
    /// Colours of the subtitles and the size of the picture they belong to, the way FFmpeg wants them.
    look: String,
}

fn plan(ifo: &[u8], n: usize) -> Option<Plan> {
    let parts = parts(ifo, n)?;
    let mut p = Plan::default();
    let mut starts: Vec<(usize, usize, f64)> = vec![];
    let mut at = 0.0;
    let all = chains(&parts);
    for c in &all {
        let b = ifo.get(chain(ifo, *c)?..)?;
        let (programs, cells) = (*b.get(2)? as usize, *b.get(3)? as usize);
        let (map, table) = (at16(b, 0xE6)?, at16(b, 0xE8)?);
        let mut begins = vec![];
        for i in 0..cells {
            begins.push(at);
            let e = b.get(table + i * 24..table + i * 24 + 24)?;
            // Of several camera angles, the first.
            if e[0] >> 4 & 3 == 1 && e[0] >> 6 > 1 {
                continue;
            }
            let (first, last) = (at32(e, 8)? as u32, at32(e, 20)? as u32);
            if last >= first {
                p.cells.push(Cell { first, last, jump: i == 0 || e[0] & 2 != 0, at });
            }
            at += time(&e[4..8]);
        }
        for i in 0..programs {
            let cell = *b.get(map + i)? as usize;
            starts.push((*c, i + 1, *begins.get(cell.checked_sub(1)?)?));
        }
    }
    p.chapters = parts.iter().filter_map(|q| starts.iter().find(|s| (s.0, s.1) == *q).map(|s| s.2)).collect();

    let b = ifo.get(chain(ifo, *all.first()?)?..)?;
    let lang = |a: &[u8]| if a[2].is_ascii_alphabetic() && a[3].is_ascii_alphabetic() { String::from_utf8_lossy(&a[2..4]).to_lowercase() } else { String::new() };
    let wide = ifo.get(0x200)? >> 2 & 3 == 3;
    for i in 0..(*ifo.get(0x203)?).min(8) as usize {
        let (a, how) = (ifo.get(0x204 + i * 8..0x20C + i * 8)?, at16(b, 0x0C + i * 2)?);
        if how & 0x8000 == 0 {
            continue;
        }
        let k = how as i32 >> 8 & 7;
        let id = match a[0] >> 5 {
            0 => 0x80 + k,
            2 | 3 => 0x1C0 + k,
            4 => 0xA0 + k,
            6 => 0x88 + k,
            _ => continue,
        };
        p.sound.push(Voice { id, lang: lang(a), kind: a[5] });
    }
    for i in 0..(*ifo.get(0x255)?).min(32) as usize {
        let (a, how) = (ifo.get(0x256 + i * 6..0x25C + i * 6)?, at32(b, 0x1C + i * 4)?);
        if how & 0x8000_0000 == 0 {
            continue;
        }
        let id = 0x20 + (how >> if wide { 16 } else { 24 } & 31) as i32;
        if !p.subs.iter().any(|s| s.id == id) {
            p.subs.push(Voice { id, lang: lang(a), kind: a[5] });
        }
    }
    let colours: Vec<String> = (0..16)
        .map(|i| {
            let c = b.get(0xA4 + i * 4..0xA8 + i * 4).unwrap_or(&[0; 4]);
            let (y, cr, cb) = ((c[1] as f64 - 16.0) * 255.0 / 219.0, c[2] as f64 - 128.0, c[3] as f64 - 128.0);
            let one = |v: f64| v.round().clamp(0.0, 255.0) as u8;
            format!("{:02x}{:02x}{:02x}", one(y + 1.596 * cr), one(y - 0.813 * cr - 0.391 * cb), one(y + 2.018 * cb))
        })
        .collect();
    let height = if ifo.get(0x200)? >> 4 & 3 == 1 { 576 } else { 480 };
    p.look = format!("palette: {}\nsize: 720x{height}\n", colours.join(", "));
    (!p.cells.is_empty()).then_some(p)
}

/// Moves all times in a sector by so many ticks.
fn shift(s: &mut [u8], by: i64) {
    if s.len() < 14 || s[..4] != [0, 0, 1, 0xBA] {
        return;
    }
    let mut p = 14 + (s[13] & 7) as usize;
    while p + 14 <= s.len() && s[p..p + 3] == [0, 0, 1] {
        let (id, n) = (s[p + 3], u16::from_be_bytes([s[p + 4], s[p + 5]]) as usize);
        if (id == 0xBD || (0xC0..=0xEF).contains(&id)) && s[p + 6] >> 6 == 2 {
            for (flag, at) in [(0x80, p + 9), (0x40, p + 14)] {
                let Some(t) = s.get(at..at + 5).filter(|_| s[p + 7] & flag != 0).map(|t| [t[0], t[1], t[2], t[3], t[4]]) else { continue };
                let v = (t[0] as i64 >> 1 & 7) << 30 | (t[1] as i64) << 22 | (t[2] as i64 >> 1) << 15 | (t[3] as i64) << 7 | t[4] as i64 >> 1;
                let v = (v + by).rem_euclid(1 << 33);
                s[at..at + 5].copy_from_slice(&[t[0] & 0xF0 | (v >> 29) as u8 & 0x0E | 1, (v >> 22) as u8, (v >> 14) as u8 | 1, (v >> 7) as u8, (v << 1) as u8 | 1]);
            }
        }
        p += 6 + n;
    }
}

/// When the pictures after this sector begin, if it is one of those that say so.
fn starts_at(s: &[u8]) -> Option<i64> {
    (s.len() == SECTOR && s[..4] == [0, 0, 1, 0xBA] && s[0x26..0x2A] == [0, 0, 1, 0xBF]).then(|| at32(s, 0x39).map(|t| t as i64)).flatten()
}

/// A title as one stream.
struct Reader {
    cells: Vec<Cell>,
    /// How many sectors come before each cell.
    before: Vec<u64>,
    /// What each clock has to be moved by, once that is known.
    moves: Vec<Option<i64>>,
    /// The files with the pictures, where in them they begin, and how many sectors each has.
    files: Vec<(File, u32, u32)>,
    /// A few made up sectors that name the subtitle tracks, which may stay silent for a long time.
    head: Vec<u8>,
    len: u64,
    pos: u64,
    buf: Vec<u8>,
    at: u64,
}

impl Reader {
    fn new(d: &Disc, set: u8, p: &Plan) -> Option<Reader> {
        let files: Vec<_> = (1..10).map_while(|i| d.find(&format!("VTS_{set:02}_{i}.VOB"))).collect();
        let there: u64 = files.iter().map(|f| f.2 as u64).sum();
        let cells: Vec<Cell> = p.cells.iter().filter(|c| (c.first as u64) < there).map(|c| Cell { last: c.last.min(there as u32 - 1), ..c.clone() }).collect();
        let mut n = 0u64;
        let mut before = vec![];
        for c in &cells {
            before.push(n);
            n += (c.last - c.first + 1) as u64;
        }
        let mut head = vec![];
        for v in &p.subs {
            let mut s = vec![0u8; SECTOR];
            s[..14].copy_from_slice(&[0, 0, 1, 0xBA, 0x44, 0, 4, 0, 4, 1, 1, 0x89, 0xC3, 0xF8]);
            // A subtitle that shows nothing, and a packet that fills the rest.
            s[14..34].copy_from_slice(&[0, 0, 1, 0xBD, 0, 14, 0x80, 0, 0, v.id as u8, 0, 10, 0, 4, 0, 0, 0, 4, 0xFF, 0xFF]);
            s[34..40].copy_from_slice(&[0, 0, 1, 0xBE, 7, 0xD8]);
            s[40..].fill(0xFF);
            head.extend(s);
        }
        let len = head.len() as u64 + n * SECTOR as u64;
        (!cells.is_empty()).then(|| Reader { moves: vec![None; cells.len()], cells, before, files, head, len, pos: 0, buf: vec![], at: 0 })
    }

    fn raw(&mut self, mut first: u32, out: &mut [u8]) -> io::Result<()> {
        let mut done = 0;
        for (f, start, n) in &mut self.files {
            if first >= *n {
                first -= *n;
                continue;
            }
            let k = ((*n - first) as usize * SECTOR).min(out.len() - done);
            f.seek(SeekFrom::Start((*start as u64 + first as u64) * SECTOR as u64))?;
            f.read_exact(&mut out[done..done + k])?;
            done += k;
            first = 0;
            if done == out.len() {
                return Ok(());
            }
        }
        Err(io::ErrorKind::UnexpectedEof.into())
    }

    /// What to add to the times in cell `i`.
    fn movement(&mut self, i: usize) -> i64 {
        if let Some(m) = self.moves[i] {
            return m;
        }
        let from = (0..=i).rev().find(|k| self.cells[*k].jump).unwrap_or(0);
        let c = self.cells[from].clone();
        let mut s = vec![0; SECTOR];
        let begins = self.raw(c.first, &mut s).ok().and_then(|_| starts_at(&s));
        let m = BASE + (c.at * 90000.0).round() as i64 - begins.unwrap_or(0);
        self.moves[from..=i].fill(Some(m));
        m
    }

    fn load(&mut self, sector: u64) -> io::Result<()> {
        let i = self.before.partition_point(|b| *b <= sector) - 1;
        let into = (sector - self.before[i]) as u32;
        let first = self.cells[i].first + into;
        let n = ((self.cells[i].last - first + 1) as usize).min(AT_ONCE);
        let mut b = std::mem::take(&mut self.buf);
        b.resize(n * SECTOR, 0);
        self.at = sector;
        if let Err(e) = self.raw(first, &mut b) {
            // A scratch: what cannot be read is left out.
            log::debug!("sector {first} of the disc: {e}");
            let mut good = false;
            for (k, s) in b.chunks_exact_mut(SECTOR).enumerate() {
                match self.raw(first + k as u32, s) {
                    Ok(()) => good = true,
                    Err(_) => s.fill(0),
                }
            }
            if !good {
                return Err(e);
            }
        }
        let by = self.movement(i);
        b.chunks_exact_mut(SECTOR).for_each(|s| shift(s, by));
        self.buf = b;
        Ok(())
    }

    /// Discs with copy protection have sound and pictures that only look like some.
    fn locked(&mut self) -> bool {
        let n = ((self.len - self.head.len() as u64) / SECTOR as u64).min(2000);
        let mut s = vec![0; SECTOR];
        (0..n).step_by(7).any(|k| {
            let i = self.before.partition_point(|b| *b <= k) - 1;
            let first = self.cells[i].first + (k - self.before[i]) as u32;
            self.raw(first, &mut s).is_ok() && s[..4] == [0, 0, 1, 0xBA] && s[14..17] == [0, 0, 1] && (s[17] == 0xBD || (0xC0..=0xEF).contains(&s[17])) && s[20] & 0x30 != 0
        })
    }
}

impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let head = self.head.len() as u64;
        let from: &[u8] = if self.pos < head {
            &self.head[self.pos as usize..]
        } else if self.pos >= self.len {
            &[]
        } else {
            let sector = (self.pos - head) / SECTOR as u64;
            if self.buf.is_empty() || sector < self.at || sector >= self.at + (self.buf.len() / SECTOR) as u64 {
                self.load(sector)?;
            }
            &self.buf[(self.pos - head - self.at * SECTOR as u64) as usize..]
        };
        let n = from.len().min(out.len());
        out[..n].copy_from_slice(&from[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => self.len as i64 + d,
        };
        self.pos = p.clamp(0, self.len as i64) as u64;
        Ok(self.pos)
    }
}

fn is_disc(path: &Path) -> bool {
    let ext = crate::playlist::ext_of(path);
    path.is_dir() && (path.join("VIDEO_TS").is_dir() || path.join("VIDEO_TS.IFO").exists() || path.join("video_ts.ifo").exists()) || ext == "iso" || ext == "img"
}

/// Opens a title of the disc at `url`. `None` if there is no DVD.
pub fn open(url: &str, options: &[(String, String)], interrupt: Arc<Interrupt>) -> Option<ff::Result<Input>> {
    // Both "dvd://E:\" and "dvd:///E:/" are in use.
    let rest = url.strip_prefix("dvd://").unwrap_or(url);
    let path = Path::new(rest.strip_prefix('/').filter(|r| r[1..].starts_with(':')).unwrap_or(rest));
    if !is_disc(path) {
        return None;
    }
    let d = Disc::open(path)?;
    let n = wanted(&titles(path), options)?;
    let (set, k, _) = *table(&d)?.get(n as usize - 1)?;
    let plan = plan(&set_info(&d, set)?, k)?;
    let mut r = Reader::new(&d, set, &plan)?;
    if r.locked() {
        return Some(Err(ff::Error::PROTECTED));
    }
    log::info!("title {n} of the DVD, {} cells, {} chapters", r.cells.len(), plan.chapters.len());
    let input = Input::from_reader("title.vob", Some("mpeg"), Box::new(r), interrupt);
    Some(input.map(|mut i| {
        i.dvd = Some(Extra { chapters: plan.chapters, sound: plan.sound, subs: plan.subs, look: plan.look });
        i
    }))
}

/// What the disc knows about a title and the stream does not say.
#[derive(Debug)]
pub struct Extra {
    pub chapters: Vec<f64>,
    sound: Vec<Voice>,
    subs: Vec<Voice>,
    look: String,
}

impl Extra {
    /// Names the tracks. For after they have been found.
    pub fn apply(&self, i: &Input) {
        for s in i.streams() {
            let s = unsafe { &mut **s };
            let sub = self.subs.iter().find(|v| v.id == s.id);
            if let Some(v) = sub.or_else(|| self.sound.iter().find(|v| v.id == s.id)) {
                ff::set_tag(&mut s.metadata, "language", &v.lang);
                if v.kind >= if sub.is_some() { 13 } else { 3 } {
                    ff::set_tag(&mut s.metadata, "title", "Comments");
                } else if sub.is_none() && v.kind == 2 {
                    ff::set_tag(&mut s.metadata, "title", "For the visually impaired");
                }
            }
            if sub.is_some() {
                ff::set_extradata(unsafe { &mut *s.codecpar }, self.look.as_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut Vec<u8>, at: usize, d: &[u8]) {
        b.resize(b.len().max(at + d.len()), 0);
        b[at..at + d.len()].copy_from_slice(d);
    }

    /// A disc with three titles: a warning, a film in two parts, and an extra in a set of its own.
    fn disc() -> Vec<(&'static str, Vec<u8>)> {
        let mut main = b"DVDVIDEO-VMG".to_vec();
        put(&mut main, 0xC4, &1u32.to_be_bytes());
        put(&mut main, SECTOR, &[0, 3, 0, 0, 0, 0, 0, 43]);
        for (i, (chapters, set, n)) in [(1, 1, 1), (28, 1, 2), (3, 2, 1)].iter().enumerate() {
            put(&mut main, SECTOR + 8 + i * 12, &[0, 1, 0, *chapters, 0, 0, *set, *n, 0, 0, 0, 0]);
        }
        // Chapters of each title as pairs of chain and program, then how long each chain is.
        let set = |titles: &[&[u16]], chains: &[[u8; 4]]| {
            let mut b = b"DVDVIDEO-VTS".to_vec();
            put(&mut b, 0xC8, &1u32.to_be_bytes());
            put(&mut b, 0xCC, &2u32.to_be_bytes());
            let mut at = 8 + titles.len() * 4;
            put(&mut b, SECTOR, &(titles.len() as u16).to_be_bytes());
            for (i, t) in titles.iter().enumerate() {
                put(&mut b, SECTOR + 8 + i * 4, &(at as u32).to_be_bytes());
                for (k, c) in t.iter().enumerate() {
                    put(&mut b, SECTOR + at, &[(c >> 8) as u8, *c as u8, 0, k as u8 + 1]);
                    at += 4;
                }
            }
            put(&mut b, SECTOR + 4, &(at as u32 - 1).to_be_bytes());
            put(&mut b, 2 * SECTOR, &(chains.len() as u16).to_be_bytes());
            for (i, c) in chains.iter().enumerate() {
                let at = 8 + chains.len() * 8 + i * 300;
                put(&mut b, 2 * SECTOR + 8 + i * 8 + 4, &(at as u32).to_be_bytes());
                put(&mut b, 2 * SECTOR + at, &[0, 0, 1, 1]);
                put(&mut b, 2 * SECTOR + at + 4, c);
            }
            b.resize(b.len().next_multiple_of(SECTOR), 0);
            b
        };
        main.resize(2 * SECTOR, 0);
        let one = set(&[&[1], &[2, 2, 3]], &[[0, 0, 0x12, 0x40 | 0x05], [1, 0x59, 0x30, 0x40], [0, 0x05, 0, 0x40]]);
        let two = set(&[&[1, 1, 1]], &[[0, 0x20, 0, 0xC0]]);
        vec![("VIDEO_TS.IFO", main), ("VTS_01_0.IFO", one), ("VTS_02_0.IFO", two)]
    }

    fn right(t: &[Title]) {
        assert_eq!(t.iter().map(|t| (t.number, t.chapters)).collect::<Vec<_>>(), [(1, 1), (2, 28), (3, 3)]);
        let secs: Vec<f64> = t.iter().map(|t| t.secs).collect();
        assert!((secs[0] - 12.2).abs() < 1e-9 && secs[1] == 7170.0 + 300.0 && secs[2] == 1200.0, "{secs:?}");
        assert_eq!(longest(t), Some(2));
    }

    #[test]
    fn titles_of_a_disc() {
        let dir = std::env::temp_dir().join(format!("vlcr-dvd-{}", std::process::id()));
        let v = dir.join("VIDEO_TS");
        std::fs::create_dir_all(&v).unwrap();
        for (n, b) in disc() {
            std::fs::write(v.join(n), b).unwrap();
        }
        right(&titles(&dir));
        right(&titles(&v));

        // The same as an image.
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
        let mut img = vec![0; 16 * SECTOR];
        put(&mut img, 16 * SECTOR, b"\x01CD001");
        put(&mut img, 16 * SECTOR + 156, &entry(&[0], 18, SECTOR));
        put(&mut img, 18 * SECTOR, &[entry(&[0], 18, SECTOR), entry(&[1], 18, SECTOR), entry(b"VIDEO_TS", 19, SECTOR)].concat());
        let (mut at, mut names) = (20, vec![]);
        for (n, b) in disc() {
            names.extend(entry(format!("{n};1").as_bytes(), at, b.len()));
            put(&mut img, at as usize * SECTOR, &b);
            at += (b.len() / SECTOR) as u32;
        }
        put(&mut img, 19 * SECTOR, &names);
        let iso = dir.join("film.iso");
        std::fs::write(&iso, &img).unwrap();
        right(&titles(&iso));

        // Cut off or full of nonsense: no titles, or too few, but no crash.
        for n in [0, 100, 17 * SECTOR, 19 * SECTOR + 50, img.len() - 5000] {
            std::fs::write(&iso, &img[..n]).unwrap();
            assert!(titles(&iso).len() <= 3);
        }
        let mut seed = 7u32;
        for _ in 0..300 {
            let mut b = img.clone();
            for _ in 0..40 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let i = 16 * SECTOR + seed as usize % (b.len() - 16 * SECTOR);
                b[i] = (seed >> 24) as u8;
            }
            std::fs::write(&iso, &b).unwrap();
            titles(&iso);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
