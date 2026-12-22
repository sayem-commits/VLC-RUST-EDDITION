//! Samples and speakers the way sound devices know them.

/// How a device takes each sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    F32,
    I32,
    /// 24 bits in the upper part of 32.
    I24In32,
    I24,
    I16,
}

impl Kind {
    /// The integer kinds a converter may take, the most precise first.
    pub const WHOLE: [Kind; 4] = [Kind::I32, Kind::I24In32, Kind::I24, Kind::I16];

    pub fn bytes(self) -> usize {
        match self {
            Kind::F32 | Kind::I32 | Kind::I24In32 => 4,
            Kind::I24 => 3,
            Kind::I16 => 2,
        }
    }
    /// How many of the bits carry sound.
    pub fn bits(self) -> u16 {
        match self {
            Kind::F32 | Kind::I32 => 32,
            Kind::I24In32 | Kind::I24 => 24,
            Kind::I16 => 16,
        }
    }
}

/// Turns our samples into those of a device. A value that was a whole number in the source comes out
/// as that very number, so an untouched signal stays bit for bit what it was. Values in between are
/// dithered: that makes a faint, steady hiss of the rounding error, instead of distortion.
pub struct Packer {
    kind: Kind,
    seed: u32,
}

impl Packer {
    pub fn new(kind: Kind) -> Packer {
        Packer { kind, seed: 0x2545F491 }
    }

    /// Triangular noise, one step to either side.
    fn noise(&mut self) -> f32 {
        let mut n = || {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            self.seed as f32 / u32::MAX as f32
        };
        n() - n()
    }

    fn whole(&mut self, x: f32, full: f32) -> i32 {
        let x = x * full;
        let x = if x == x.trunc() { x } else { (x + self.noise()).round() };
        x.clamp(-full, full - 1.0) as i32
    }

    pub fn pack(&mut self, x: &[f32], out: &mut [u8]) {
        match self.kind {
            Kind::F32 => {
                for (o, x) in out.chunks_exact_mut(4).zip(x) {
                    o.copy_from_slice(&x.to_le_bytes());
                }
            }
            Kind::I32 => {
                for (o, x) in out.chunks_exact_mut(4).zip(x) {
                    // Finer than any sample we have, so there is nothing to round.
                    o.copy_from_slice(&((*x as f64 * 2147483648.0) as i32).to_le_bytes());
                }
            }
            Kind::I24In32 => {
                for (o, x) in out.chunks_exact_mut(4).zip(x) {
                    o.copy_from_slice(&(self.whole(*x, 8388608.0) << 8).to_le_bytes());
                }
            }
            Kind::I24 => {
                for (o, x) in out.chunks_exact_mut(3).zip(x) {
                    o.copy_from_slice(&self.whole(*x, 8388608.0).to_le_bytes()[..3]);
                }
            }
            Kind::I16 => {
                for (o, x) in out.chunks_exact_mut(2).zip(x) {
                    o.copy_from_slice(&(self.whole(*x, 32768.0) as i16).to_le_bytes());
                }
            }
        }
    }
}

// ---------------------------------------------------------------- speakers

// One bit for each speaker. FFmpeg and Windows use the same ones.
const BACK: u32 = 0x30;
const SIDE: u32 = 0x600;
pub const STEREO: u32 = 0x3;
pub const SURROUND_51: u32 = 0x3F;
pub const SURROUND_71: u32 = 0x63F;

/// The usual speakers for this many channels.
pub fn usual_speakers(channels: usize) -> u32 {
    match channels {
        1 => 0x4,
        2 => STEREO,
        3 => 0xB,
        4 => 0x33,
        5 => 0x37,
        6 => SURROUND_51,
        7 => 0x70F,
        _ => SURROUND_71,
    }
}

/// The same speakers by their other name: what is "back" to one driver is "side" to another.
fn twin(mask: u32) -> u32 {
    match mask & (BACK | SIDE) {
        BACK => mask & !BACK | SIDE,
        SIDE => mask & !SIDE | BACK,
        _ => mask,
    }
}

/// The speakers to try, best first, when the device may be used as we like. `asked` is a number of
/// channels, 0 to follow the source; `mix` is what Windows itself uses.
pub fn speaker_plans(asked: usize, source: u32, mix: u32) -> Vec<u32> {
    let mut v: Vec<u32> = vec![];
    let mut add = |m: u32| {
        for m in [m, twin(m)] {
            if m != 0 && m.count_ones() as usize <= super::dsp::MAX_CH && !v.contains(&m) {
                v.push(m);
            }
        }
    };
    if asked != 0 {
        add(usual_speakers(asked));
    } else {
        add(source);
        if source.count_ones() > 2 {
            // Some receivers take eight channels or two, but nothing in between.
            add(SURROUND_51);
            add(SURROUND_71);
        }
    }
    add(mix);
    add(STEREO);
    v
}

/// The rates to try, best first: that of the source, then multiples of it, which convert most cleanly,
/// then others that lose nothing, and at last those that do.
pub fn rate_plans(source: u32, mix: u32) -> Vec<u32> {
    const COMMON: [u32; 10] = [44100, 48000, 88200, 96000, 176400, 192000, 352800, 384000, 32000, 22050];
    let mut v = vec![source];
    v.extend(COMMON.iter().filter(|r| **r > source && **r % source == 0));
    if mix >= source {
        v.push(mix);
    }
    v.extend(COMMON.iter().filter(|r| **r > source));
    let mut less: Vec<u32> = COMMON.iter().copied().filter(|r| *r < source).collect();
    less.sort_by_key(|r| (source % r != 0, std::cmp::Reverse(*r)));
    v.extend(less);
    let mut seen = vec![];
    v.retain(|r| !seen.contains(r) && { seen.push(*r); true });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(k: Kind, x: &[f32]) -> Vec<u8> {
        let mut out = vec![0; x.len() * k.bytes()];
        Packer::new(k).pack(x, &mut out);
        out
    }

    #[test]
    fn whole_samples_stay_what_they_were() {
        // The way FFmpeg makes floats of them.
        let short: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let x: Vec<f32> = short.iter().map(|v| *v as f32 / 32768.0).collect();
        let b = packed(Kind::I16, &x);
        assert!(b.chunks(2).zip(&short).all(|(b, v)| i16::from_le_bytes([b[0], b[1]]) == *v));
        for k in [Kind::I32, Kind::I24In32] {
            let b = packed(k, &x);
            assert!(b.chunks(4).zip(&short).all(|(b, v)| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) == (*v as i32) << 16), "{k:?}");
        }
        let long: Vec<i32> = (-8388608..=8388607).step_by(97).chain([8388607, -1, 1]).collect();
        let x: Vec<f32> = long.iter().map(|v| *v as f32 / 8388608.0).collect();
        for k in [Kind::I32, Kind::I24In32] {
            let b = packed(k, &x);
            assert!(b.chunks(4).zip(&long).all(|(b, v)| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) == v << 8), "{k:?}");
        }
        let b = packed(Kind::I24, &x);
        assert!(b.chunks(3).zip(&long).all(|(b, v)| i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8 == *v));
    }

    #[test]
    fn what_is_too_loud_stops_at_the_end_of_the_scale() {
        let x = [1.0, 1.5, -1.0, -7.0, f32::INFINITY, f32::NAN];
        let b = packed(Kind::I16, &x);
        let v: Vec<i16> = b.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        assert_eq!(v, [32767, 32767, -32768, -32768, 32767, 0]);
        let b = packed(Kind::I32, &x);
        let v: Vec<i32> = b.chunks(4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        assert_eq!(v, [i32::MAX, i32::MAX, i32::MIN, i32::MIN, i32::MAX, 0]);
    }

    /// Without dither a tone smaller than one step would vanish or turn into a square wave.
    #[test]
    fn dither_keeps_what_is_smaller_than_a_step() {
        for level in [0.3f32, -0.25, 0.5, 0.75] {
            let x = vec![(100.0 + level) / 32768.0; 200_000];
            let b = packed(Kind::I16, &x);
            let v: Vec<f64> = b.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64).collect();
            let mean = v.iter().sum::<f64>() / v.len() as f64;
            assert!((mean - 100.0 - level as f64).abs() < 0.01, "{mean}");
            let var = v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / v.len() as f64;
            // Triangular dither: a variance of a quarter of a step, whatever the value.
            assert!((var - 0.25).abs() < 0.02, "{var}");
        }
    }

    #[test]
    fn the_source_comes_first() {
        assert_eq!(rate_plans(44100, 48000)[..4], [44100, 88200, 176400, 352800]);
        assert_eq!(rate_plans(44100, 48000)[4], 48000);
        assert_eq!(rate_plans(192000, 48000)[..4], [192000, 384000, 352800, 96000]);
        assert_eq!(rate_plans(8000, 44100)[..2], [8000, 48000]);
        assert_eq!(speaker_plans(0, 0x60F, STEREO), [0x60F, 0x3F, 0x63F, 0x3]);
        assert_eq!(speaker_plans(0, STEREO, SURROUND_71), [0x3, 0x63F]);
        assert_eq!(speaker_plans(0, 0x4, STEREO), [0x4, 0x3]);
        assert_eq!(speaker_plans(6, STEREO, STEREO), [0x3F, 0x60F, 0x3]);
        // Not a layout with bits, or more speakers than we can serve.
        assert_eq!(speaker_plans(0, 0, STEREO), [0x3]);
        assert_eq!(speaker_plans(0, 0x3FFFF, STEREO), [0x3F, 0x60F, 0x63F, 0x3]);
    }
}
