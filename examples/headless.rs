//! Plays files without a window and reports what happened. For checking formats and performance.
//!
//! `cargo run --example headless -- [--secs N] [--wav DIR] [--numbered] [--speed X] FILE...`

use std::sync::Arc;
use std::time::{Duration, Instant};
use vlcr::engine::{Event, Player, Source};
use vlcr::ff::{SWS_BILINEAR, Scaler, sys};
use vlcr::settings::Settings;

fn main() {
    vlcr::logging::init(if std::env::var("V").is_ok() { log::LevelFilter::Debug } else { log::LevelFilter::Warn });
    let (mut secs, mut wav, mut numbered, mut speed, mut files) = (20.0, None, false, 1.0, vec![]);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--secs" => secs = args.next().unwrap().parse().unwrap(),
            "--speed" => speed = args.next().unwrap().parse().unwrap(),
            "--wav" => wav = args.next(),
            "--numbered" => numbered = true,
            _ => files.push(a),
        }
    }
    for f in files {
        let name = std::path::Path::new(&f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(f.clone());
        let mut s = Settings::default();
        s.audio_device = wav.as_ref().map(|d| format!("file:{d}/{name}.wav"));
        let mut p = Player::new(Arc::new(s), Arc::new(|| {}));
        p.set_speed(speed);
        let t0 = Instant::now();
        p.open(Source { url: f.clone(), ..Default::default() }, None);
        let (mut nums, mut off, mut sc, mut end) = (vec![], vec![], Scaler::default(), "timeout".to_string());
        let mut opened = 0.0;
        let mut fmt = String::new();
        'play: while t0.elapsed().as_secs_f64() < secs {
            for e in p.tick() {
                match e {
                    Event::Opened => opened = t0.elapsed().as_secs_f64(),
                    Event::Ended => {
                        end = "ended".into();
                        break 'play;
                    }
                    Event::Failed(e) => {
                        end = format!("FAILED: {e}");
                        break 'play;
                    }
                    Event::Notice(n) => println!("  notice: {n}"),
                    _ => {}
                }
            }
            if let (Some(v), _) = p.frame(0.0, 0.0) {
                let c = &p.session().unwrap().clock;
                if c.running() {
                    off.push(c.now() - v.pts);
                }
                fmt = format!("{:?} {}x{}", v.frame.pix_fmt(), v.frame.width(), v.frame.height());
                if numbered {
                    let g = sc.convert(&v.frame, sys::AVPixelFormat::AV_PIX_FMT_GRAY8, 320, 176, SWS_BILINEAR).unwrap();
                    let r = g.raw();
                    let n: u32 = (0..16)
                        .map(|b| {
                            let (x, y) = (b % 8 * 40 + 20, b / 8 * 88 + 44);
                            ((unsafe { *r.data[0].offset((y * r.linesize[0] + x) as isize) } > 125) as u32) << b
                        })
                        .sum();
                    nums.push(n);
                }
            }
            std::thread::sleep(Duration::from_micros(700));
        }
        let took = t0.elapsed().as_secs_f64();
        let pos = p.position();
        let mut line = format!("{name}: {end} at {pos:.2}/{:.2} s after {took:.2} s, open {:.0} ms", p.duration().unwrap_or(-1.0), opened * 1000.0);
        if let Some(c) = p.session() {
            use std::sync::atomic::Ordering::Relaxed;
            let s = &c.stats;
            let mean = off.iter().sum::<f64>() / off.len().max(1) as f64;
            let worst = off.iter().skip(1).cloned().fold(0.0f64, |a, b| if b.abs() > a.abs() { b } else { a });
            line += &format!(
                ", {} pictures of {} [{fmt} {}], late {}, errors {}, off by {:.1}/{:.1} ms, underruns {}",
                s.shown.load(Relaxed),
                s.decoded.load(Relaxed),
                c.decoder_name(),
                s.late.load(Relaxed),
                s.decode_errors.load(Relaxed),
                mean * 1000.0,
                worst * 1000.0,
                p.sink().map_or(0, |k| k.underruns.load(Relaxed))
            );
        }
        if numbered && !nums.is_empty() {
            let breaks: Vec<_> = nums.windows(2).filter(|w| w[1] != w[0] + 1).map(|w| (w[0], w[1])).collect();
            line += &format!(", numbers {}..{} breaks {:?}", nums[0], nums[nums.len() - 1], &breaks[..breaks.len().min(6)]);
        }
        println!("{line}");
    }
}
