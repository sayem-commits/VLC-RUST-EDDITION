//! Measures the sample-rate converter: distortion, aliasing and frequency response.
use vlcr::ff::{Frame, Layout, MixOptions, Resampler, sys};

fn convert(rate_in: i32, rate_out: i32, x: &[f64]) -> Vec<f64> {
    let l = Layout::default_for(2);
    let fmt = sys::AVSampleFormat::AV_SAMPLE_FMT_FLT;
    let mut r = Resampler::new(&l.0, fmt, rate_in, rate_out, 2, MixOptions::default()).unwrap();
    let mut out = vec![];
    for b in x.chunks(1024) {
        let mut f = Frame::new();
        let raw = f.raw_mut();
        raw.nb_samples = b.len() as i32;
        raw.format = fmt as i32;
        raw.sample_rate = rate_in;
        unsafe {
            sys::av_channel_layout_default(&mut raw.ch_layout, 2);
            assert!(sys::av_frame_get_buffer(f.as_ptr(), 0) >= 0);
            let d = std::slice::from_raw_parts_mut(f.raw().data[0] as *mut f32, b.len() * 2);
            for (o, v) in d.chunks_mut(2).zip(b) {
                o.fill(*v as f32);
            }
        }
        r.convert(Some(&f), &mut out).unwrap();
    }
    r.convert(None, &mut out).unwrap();
    out.chunks(2).map(|f| f[0] as f64).collect()
}

fn sine(f: f64, rate: f64, n: usize, a: f64) -> Vec<f64> {
    (0..n).map(|i| a * (std::f64::consts::TAU * f * i as f64 / rate).sin()).collect()
}

/// Fits a sine at `f`; returns (amplitude, residual RMS relative to it in dB).
fn analyse(y: &[f64], f: f64, rate: f64) -> (f64, f64) {
    let w = std::f64::consts::TAU * f / rate;
    let (mut ss, mut cc, mut sc, mut ys, mut yc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, v) in y.iter().enumerate() {
        let (s, c) = (w * i as f64).sin_cos();
        ss += s * s;
        cc += c * c;
        sc += s * c;
        ys += v * s;
        yc += v * c;
    }
    let det = ss * cc - sc * sc;
    let (a, b) = ((ys * cc - yc * sc) / det, (yc * ss - ys * sc) / det);
    let e: f64 = y.iter().enumerate().map(|(i, v)| (v - a * (w * i as f64).sin() - b * (w * i as f64).cos()).powi(2)).sum();
    let amp = a.hypot(b);
    (amp, 10.0 * (e / y.len() as f64 / (amp * amp / 2.0)).log10())
}

#[test]
fn conversion_is_transparent() {
    for (a, b) in [(44100, 48000), (48000, 44100), (96000, 48000), (44100, 96000), (192000, 48000), (22050, 48000)] {
        let edge = 0.45 * a.min(b) as f64;
        for f in [100.0, 997.0, 6000.0, 0.8 * edge, edge] {
            let y = convert(a, b, &sine(f, a as f64, a as usize, 0.5));
            assert!((y.len() as f64 - b as f64).abs() < 400.0, "{a}->{b}: {} samples", y.len());
            let y = &y[b as usize / 4..b as usize * 3 / 4];
            let (amp, thdn) = analyse(y, f, b as f64);
            let gain = 20.0 * (amp / 0.5).log10();
            println!("{a} -> {b} @ {f:.0} Hz: gain {gain:+.4} dB, THD+N {thdn:.1} dB");
            assert!(gain.abs() < 0.02, "{a}->{b} {f} Hz gain {gain}");
            assert!(thdn < -118.0, "{a}->{b} {f} Hz THD+N {thdn}");
        }
    }
}

#[test]
fn content_above_the_new_nyquist_is_removed() {
    for (a, b, f) in [(96000, 48000, 26000.0), (96000, 44100, 24000.0), (48000, 44100, 23200.0), (192000, 48000, 40000.0)] {
        let y = convert(a, b, &sine(f, a as f64, a as usize, 0.5));
        let y = &y[b as usize / 4..b as usize * 3 / 4];
        let rms = (y.iter().map(|v| v * v).sum::<f64>() / y.len() as f64).sqrt();
        let db = 20.0 * (rms / 0.3536).log10();
        println!("{a} -> {b}, {f} Hz leaks {db:.1} dB");
        assert!(db < -100.0, "{a}->{b} {f} Hz: {db}");
    }
}
