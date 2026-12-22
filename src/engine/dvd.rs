//! The titles of a DVD: the film, what comes with it, the episodes of a series. Read from the tables
//! on the disc, in a drive, a folder or an image.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SECTOR: usize = 2048;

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
    Image(File, Vec<(String, u32, u32)>),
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
        Some(Disc::Image(f, files))
    }

    fn file(&mut self, name: &str) -> Option<Vec<u8>> {
        match self {
            // Some systems show the names in small letters.
            Disc::Folder(d) => std::fs::read(d.join(name)).or_else(|_| std::fs::read(d.join(name.to_lowercase()))).ok(),
            Disc::Image(f, files) => {
                let (_, first, size) = files.iter().find(|e| e.0 == name)?;
                sectors(f, *first, *size)
            }
        }
    }
}

/// A length of time as DVDs write it: hours, minutes, seconds and pictures in decimal digits.
fn time(b: &[u8]) -> f64 {
    let two = |x: u8| (x >> 4) as f64 * 10.0 + (x & 15) as f64;
    let fps = if b[3] >> 6 == 1 { 25.0 } else { 29.97 };
    two(b[0]) * 3600.0 + two(b[1]) * 60.0 + two(b[2]) + two(b[3] & 0x3F) / fps
}

/// How long title `n` of a set lasts.
fn length(ifo: &[u8], n: usize) -> Option<f64> {
    let parts = at32(ifo, 0xC8)? * SECTOR;
    let chains = at32(ifo, 0xCC)? * SECTOR;
    let from = at32(ifo, parts + 8 + (n - 1) * 4)?;
    let to = if n < at16(ifo, parts)? { at32(ifo, parts + 8 + n * 4)? } else { at32(ifo, parts + 4)? + 1 };
    let mut seen = vec![];
    let mut sum = 0.0;
    for i in (from..to.min(from + 4000)).step_by(4) {
        let c = at16(ifo, parts + i)?;
        if c == 0 || seen.contains(&c) {
            continue;
        }
        seen.push(c);
        let at = at32(ifo, chains + 8 + (c - 1) * 8 + 4)?;
        sum += time(ifo.get(chains + at + 4..chains + at + 8)?);
    }
    Some(sum)
}

/// All titles of a disc. Empty if it is none.
pub fn titles(path: &Path) -> Vec<Title> {
    let read = || -> Option<Vec<Title>> {
        let mut d = Disc::open(path)?;
        let main = d.file("VIDEO_TS.IFO").filter(|b| b.starts_with(b"DVDVIDEO-VMG"))?;
        let table = at32(&main, 0xC4)? * SECTOR;
        let mut sets: Vec<(u8, Option<Vec<u8>>)> = vec![];
        let mut v = vec![];
        for i in 0..at16(&main, table)?.min(99) {
            let e = main.get(table + 8 + i * 12..table + 20 + i * 12)?;
            let (set, n) = (e[6], e[7] as usize);
            if !sets.iter().any(|s| s.0 == set) {
                let b = d.file(&format!("VTS_{set:02}_0.IFO"));
                sets.push((set, b));
            }
            let ifo = sets.iter().find(|s| s.0 == set).and_then(|s| s.1.as_ref());
            let secs = ifo.filter(|_| n > 0).and_then(|b| length(b, n)).unwrap_or(0.0);
            v.push(Title { number: i as u32 + 1, chapters: at16(e, 2)? as u32, secs });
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
