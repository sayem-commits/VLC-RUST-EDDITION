//! Audio CDs. Windows shows their tracks as small files like `Track01.cda`, which only say where on the
//! disc the sound is. Here such a file becomes a WAV file, read from the disc as it is needed.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Bytes of sound in one sector: 588 samples for each side, 1/75 s.
pub const SECTOR: usize = 2352;
/// What drives give in one go.
const AT_ONCE: usize = 26;

/// A drive with an audio CD in it.
pub trait Disc: Send {
    /// Fills `out`, a whole number of sectors, from sector `first` on.
    fn read(&mut self, first: u32, out: &mut [u8]) -> io::Result<()>;
    /// The packs of text that some discs carry, without the header.
    fn text(&mut self) -> Vec<u8> {
        vec![]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    pub number: u16,
    pub first: u32,
    pub sectors: u32,
}

/// Reads the contents of a `.cda` file.
pub fn read_cda(b: &[u8]) -> Option<Track> {
    if b.len() < 44 || &b[..4] != b"RIFF" || &b[8..16] != b"CDDAfmt " {
        return None;
    }
    // Minutes, seconds and sectors, backwards. The first two seconds of a disc come before sector 0.
    let first = ((b[38] as u32 * 60 + b[37] as u32) * 75 + b[36] as u32).checked_sub(150)?;
    let sectors = u32::from_le_bytes(b[32..36].try_into().unwrap());
    (1..100 * 60 * 75).contains(&sectors).then_some(Track { number: u16::from_le_bytes([b[22], b[23]]), first, sectors })
}

/// Titles (0x80) and performers (0x81) by track. Track 0 stands for the whole disc.
pub fn read_text(packs: &[u8]) -> HashMap<(u8, usize), String> {
    let mut all: HashMap<u8, (Vec<u8>, bool)> = HashMap::new();
    for p in packs.chunks_exact(18) {
        // Other languages may follow in further blocks.
        if matches!(p[0], 0x80 | 0x81) && p[3] >> 4 & 7 == 0 {
            let t = all.entry(p[0]).or_default();
            t.0.extend_from_slice(&p[4..16]);
            t.1 |= p[3] & 0x80 != 0;
        }
    }
    let mut out: HashMap<(u8, usize), String> = HashMap::new();
    for (kind, (b, wide)) in all {
        // Two bytes for each letter means Japanese, and two zeros at the end of each text.
        let parts: Vec<String> = if wide {
            let mut v = vec![vec![]];
            for c in b.chunks_exact(2) {
                if c == [0, 0] { v.push(vec![]) } else { v.last_mut().unwrap().extend_from_slice(c) }
            }
            v.iter().map(|t| encoding_rs::SHIFT_JIS.decode(t).0.trim().to_string()).collect()
        } else {
            b.split(|c| *c == 0).map(|t| encoding_rs::WINDOWS_1252.decode(t).0.trim_matches(' ').to_string()).collect()
        };
        for (i, t) in parts.into_iter().enumerate().take(100) {
            // A tab says "the same as before".
            let t = if t.trim() == "" && t.contains('\t') { out.get(&(kind, i.wrapping_sub(1))).cloned().unwrap_or_default() } else { t };
            if !t.is_empty() {
                out.insert((kind, i), t);
            }
        }
    }
    out
}

/// A track as a WAV file.
pub struct Sound {
    disc: Box<dyn Disc>,
    track: Track,
    head: Vec<u8>,
    pos: u64,
    /// Sectors read last, and which one is the first of them.
    buf: Vec<u8>,
    at: usize,
    /// Sectors in a row that could not be read.
    lost: usize,
}

impl Sound {
    pub fn new(mut disc: Box<dyn Disc>, track: Track) -> Sound {
        let text = read_text(&disc.text());
        let n = track.number as usize;
        let of = |kind: u8, i: usize| text.get(&(kind, i)).cloned();
        let mut info = vec![];
        let tags = [("INAM", of(0x80, n).or(Some(format!("Track {n}")))), ("IART", of(0x81, n).or_else(|| of(0x81, 0))), ("IPRD", of(0x80, 0).or(Some("Audio CD".into()))), ("IPRT", Some(n.to_string()))];
        for (k, v) in tags.into_iter().filter_map(|(k, v)| Some((k, v?))) {
            let mut v = v.into_bytes();
            v.push(0);
            info.extend_from_slice(k.as_bytes());
            info.extend((v.len() as u32).to_le_bytes());
            v.resize(v.len().next_multiple_of(2), 0);
            info.extend(v);
        }
        let data = track.sectors * SECTOR as u32;
        let mut head = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
        head.extend(44100u32.to_le_bytes());
        head.extend(176400u32.to_le_bytes());
        head.extend(b"\x04\0\x10\0LIST");
        head.extend((info.len() as u32 + 4).to_le_bytes());
        head.extend(b"INFO");
        head.extend(info);
        head.extend(b"data");
        head.extend(data.to_le_bytes());
        let all = head.len() as u32 - 8 + data;
        head[4..8].copy_from_slice(&all.to_le_bytes());
        Sound { disc, track, head, pos: 0, buf: vec![], at: 0, lost: 0 }
    }

    fn len(&self) -> u64 {
        self.head.len() as u64 + self.track.sectors as u64 * SECTOR as u64
    }

    /// Gets the sectors from `i` on, counted from the start of the track.
    fn load(&mut self, i: usize) -> io::Result<()> {
        let n = AT_ONCE.min(self.track.sectors as usize - i);
        let first = self.track.first + i as u32;
        self.at = i;
        self.buf.resize(n * SECTOR, 0);
        if self.disc.read(first, &mut self.buf).is_ok() {
            self.lost = 0;
            return Ok(());
        }
        // Somewhere in there is a scratch.
        for (k, s) in self.buf.chunks_exact_mut(SECTOR).enumerate() {
            match (0..3).map(|_| self.disc.read(first + k as u32, s)).find(|r| r.is_ok()) {
                Some(_) => self.lost = 0,
                None => {
                    s.fill(0);
                    self.lost += 1;
                    if self.lost > 75 {
                        self.buf.clear();
                        return Err(io::Error::other("the disc cannot be read"));
                    }
                }
            }
        }
        Ok(())
    }
}

impl Read for Sound {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let head = self.head.len() as u64;
        let from: &[u8] = if self.pos < head {
            &self.head[self.pos as usize..]
        } else if self.pos >= self.len() {
            &[]
        } else {
            let p = (self.pos - head) as usize;
            if !(self.at * SECTOR..self.at * SECTOR + self.buf.len()).contains(&p) {
                self.load(p / SECTOR)?;
            }
            &self.buf[p - self.at * SECTOR..]
        };
        let n = from.len().min(out.len());
        out[..n].copy_from_slice(&from[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Sound {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => self.len() as i64 + d,
        };
        self.pos = p.clamp(0, self.len() as i64) as u64;
        Ok(self.pos)
    }
}

/// Opens the track a `.cda` file stands for.
pub fn open(path: &Path) -> io::Result<Sound> {
    let t = read_cda(&std::fs::read(path)?).ok_or_else(|| io::Error::other("not a track of an audio CD"))?;
    #[cfg(windows)]
    return Ok(Sound::new(Box::new(crate::win::disc::Drive::of(path)?), t));
    #[cfg(not(windows))]
    Err(io::Error::other(format!("no drive for track {}", t.number)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ff::{Decoder, Input};

    /// Every sample holds its number. Some sectors cannot be read, or only at the third attempt.
    struct Fake {
        bad: Vec<u32>,
        moody: HashMap<u32, u32>,
        text: Vec<u8>,
    }
    fn sample(i: u32) -> [u8; 4] {
        (i.wrapping_mul(2654435761) | 1).to_le_bytes()
    }
    impl Disc for Fake {
        fn read(&mut self, first: u32, out: &mut [u8]) -> io::Result<()> {
            assert!(out.len() % SECTOR == 0 && out.len() <= 65536);
            for s in first..first + (out.len() / SECTOR) as u32 {
                let left = self.moody.get_mut(&s).filter(|n| **n > 0).map(|n| *n -= 1);
                if self.bad.contains(&s) || left.is_some() {
                    return Err(io::Error::other("scratch"));
                }
            }
            out.chunks_exact_mut(4).enumerate().for_each(|(i, o)| o.copy_from_slice(&sample(first * 588 + i as u32)));
            Ok(())
        }
        fn text(&mut self) -> Vec<u8> {
            self.text.clone()
        }
    }

    fn cda(number: u8, first: u32, sectors: u32) -> Vec<u8> {
        let mut b = b"RIFF\x24\0\0\0CDDAfmt \x18\0\0\0\x01\0".to_vec();
        b.extend([number, 0, 1, 2, 3, 4]);
        b.extend(first.to_le_bytes());
        b.extend(sectors.to_le_bytes());
        let msf = |n: u32| [(n % 75) as u8, (n / 75 % 60) as u8, (n / 4500) as u8, 0];
        b.extend(msf(first + 150));
        b.extend(msf(sectors));
        b
    }

    fn decode(i: &mut Input) -> Vec<u8> {
        i.find_streams().unwrap();
        let mut d = Decoder::open(i.stream(0), &Default::default()).unwrap();
        let mut out = vec![];
        let mut p = crate::ff::Packet::new();
        while i.read(&mut p).is_ok() {
            d.send(Some(&p)).unwrap();
            while let Ok(f) = d.receive() {
                out.extend_from_slice(&unsafe { std::slice::from_raw_parts(f.raw().data[0], f.samples() * 4) }[..]);
            }
        }
        out
    }

    #[test]
    fn a_track_plays_to_the_last_sample() {
        let t = read_cda(&cda(7, 12345, 200)).unwrap();
        assert_eq!(t, Track { number: 7, first: 12345, sectors: 200 });
        assert_eq!(read_cda(&cda(1, 0, 10)).unwrap().first, 0);
        assert_eq!(read_cda(b"RIFF"), None);
        let disc = Fake { bad: vec![12400], moody: [(12420, 2), (12500, 3)].into(), text: vec![] };
        let mut i = Input::from_reader("track.wav", None, Box::new(Sound::new(Box::new(disc), t)), Default::default()).unwrap();
        let got = decode(&mut i);
        assert_eq!(got.len(), 200 * SECTOR);
        for (k, s) in got.chunks_exact(4).enumerate() {
            let n = 12345 * 588 + k as u32;
            let want = if n / 588 == 12400 { [0; 4] } else { sample(n) };
            assert_eq!(s, want, "sample {k}");
        }
        let tags = crate::ff::dict_items(i.raw().metadata);
        assert!(tags.contains(&("title".into(), "Track 7".into())), "{tags:?}");
    }

    #[test]
    fn a_disc_that_is_gone_ends_playback() {
        let t = Track { number: 1, first: 0, sectors: 1000 };
        let mut s = Sound::new(Box::new(Fake { bad: (300..2000).collect(), moody: HashMap::new(), text: vec![] }), t);
        let mut all = vec![];
        assert!(s.read_to_end(&mut all).is_err());
        assert!(all.len() < 400 * SECTOR);
        s.seek(SeekFrom::End(-4)).unwrap();
        assert!(s.read(&mut [0; 4]).is_err());
        s.seek(SeekFrom::Start(0)).unwrap();
        assert_eq!(s.read(&mut [0; 4]).unwrap(), 4);
    }

    #[test]
    fn titles_from_the_disc() {
        let packs = |kind: u8, text: &[u8]| -> Vec<u8> {
            text.chunks(12)
                .enumerate()
                .flat_map(|(i, c)| {
                    let mut p = vec![kind, 0, i as u8, 0];
                    p.extend(c);
                    p.resize(18, 0);
                    p
                })
                .collect()
        };
        let mut b = packs(0x80, b"The Album\0One\0A rather long title\0\t\0Caf\xe9\0");
        b.extend(packs(0x81, b"Somebody\0Someone else\0"));
        let t = read_text(&b);
        let get = |k: u8, i: usize| t.get(&(k, i)).map(|s| s.as_str());
        assert_eq!([get(0x80, 0), get(0x80, 1), get(0x80, 2), get(0x80, 3), get(0x80, 4), get(0x80, 5)], [Some("The Album"), Some("One"), Some("A rather long title"), Some("A rather long title"), Some("Café"), None]);
        let disc = Fake { bad: vec![], moody: HashMap::new(), text: b };
        let mut i = Input::from_reader("track.wav", None, Box::new(Sound::new(Box::new(disc), Track { number: 2, first: 5, sectors: 3 })), Default::default()).unwrap();
        assert_eq!(decode(&mut i).len(), 3 * SECTOR);
        let tags = crate::ff::dict_items(i.raw().metadata);
        for (k, v) in [("title", "A rather long title"), ("artist", "Somebody"), ("album", "The Album"), ("track", "2")] {
            assert!(tags.contains(&(k.into(), v.into())), "{k}: {tags:?}");
        }
    }
}
