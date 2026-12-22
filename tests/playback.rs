//! Plays real files from start to end and checks every picture and every sample.

mod common;
use common::*;
use vlcr::engine::{Event, Kind};
use vlcr::settings::{Passthrough, Settings};

#[test]
fn plays_every_picture_and_every_sample_in_sync() {
    let f = make("full.mkv", &Spec { secs: 4.0, ..Default::default() });
    let mut r = Rig::new("full");
    r.open(&f);
    assert!(r.run(8.0, |r| r.ended()), "never ended: {:?}", r.events);
    assert_eq!(r.numbers(), (0..100).collect::<Vec<_>>());
    // Pictures appear on time, and never before their time.
    let worst = r.off[1..].iter().cloned().fold(0.0, f64::max);
    assert!(r.off[1..].iter().all(|o| *o > -0.0005), "too early: {:?}", r.off);
    assert!(worst < 0.012, "late by {worst}");
    let s = r.sound(2);
    let runs = runs(&s);
    assert_eq!(runs.len(), 1, "{runs:?}");
    // All but the fade at the very start is bit-exact.
    assert!(runs[0].0 <= (RATE / 100) as i64 && runs[0].1 == 4 * RATE as i64 - 1, "{runs:?}");
}

#[test]
fn seeks_land_exactly() {
    let f = make("seek.mkv", &Spec { gop: 40, b_frames: 0, ..Default::default() });
    let mut r = Rig::new("seek");
    r.open(&f);
    assert!(r.run(3.0, |r| r.shown.len() > 5));
    for t in [3.5, 1.013, 5.2, 0.0, 2.99] {
        r.shown.clear();
        r.p.seek(t, true);
        assert!(r.run(3.0, |r| r.shown.len() > 5), "seek to {t}: {:?}", r.shown);
        let first = (t * 25.0f64 + 1e-6).floor() as u32;
        assert_eq!(r.numbers()[..5], (first..first + 5).collect::<Vec<_>>()[..], "seek to {t}");
    }
    let s = r.sound(2);
    let runs = runs(&s);
    assert_eq!(runs.len(), 6, "{runs:?}");
    for (r, t) in runs[1..].iter().zip([3.5, 1.013, 5.2, 0.0, 2.99]) {
        let want = (t * RATE as f64) as i64;
        // The first samples are faded in and cannot be read.
        assert!(r.0 >= want && r.0 - want < RATE as i64 / 100, "sound after seeking to {t} starts at {}", r.0 as f64 / RATE as f64);
    }
}

/// Recordings of television and discs have no list of their key pictures.
#[test]
fn seeks_land_exactly_in_mpeg_streams() {
    for name in ["seek.ts", "seek.mpg"] {
        let f = make(name, &Spec { video: Some("mpeg2video"), audio: Some("mp2"), gop: 40, b_frames: 2, ..Default::default() });
        let mut r = Rig::new("seek-mpeg");
        r.open(&f);
        assert!(r.run(3.0, |r| r.shown.len() > 5));
        // In the middle of a picture, since the clock of such files may be a hair off.
        for t in [3.51, 1.013, 5.22, 0.0, 2.98, 1.62] {
            r.shown.clear();
            r.p.seek(t, true);
            assert!(r.run(3.0, |r| r.shown.len() > 5), "{name}: seek to {t}: {:?}", r.shown);
            let first = (t * 25.0f64 + 1e-6).floor() as u32;
            assert_eq!(r.numbers()[..5], (first..first + 5).collect::<Vec<_>>()[..], "{name}: seek to {t}");
        }
        assert!(r.off.iter().all(|o| o.abs() < 0.03), "{:?}", r.off);
        r.shown.clear();
        r.p.seek(3.4, false);
        assert!(r.run(3.0, |r| r.shown.len() > 5));
        // Pictures that refer to the next one push the key picture back by one.
        assert_eq!(r.numbers()[..3], [81, 82, 83], "{name}: the key picture before");
    }
}

#[test]
fn fast_seeks_start_at_keyframes_in_sync() {
    let f = make("fast.mkv", &Spec { gop: 50, ..Default::default() });
    let mut r = Rig::new("fast");
    r.open(&f);
    assert!(r.run(3.0, |r| r.shown.len() > 2));
    r.shown.clear();
    r.p.seek(3.3, false);
    assert!(r.run(3.0, |r| r.shown.len() > 5));
    assert_eq!(r.numbers()[..3], [50, 51, 52]);
    let s = r.sound(2);
    let last = *runs(&s).last().unwrap();
    // The packet that spans the keyframe may lie before it in the file.
    assert!((96000..96000 + 1024 + 384).contains(&last.0), "{last:?}");
}

#[test]
fn stepping_and_pausing() {
    let f = make("step.mkv", &Spec { gop: 30, ..Default::default() });
    let mut r = Rig::new("step");
    r.open(&f);
    assert!(r.run(3.0, |r| r.shown.len() > 10));
    r.p.set_paused(true);
    r.run(0.1, |_| false);
    let n = r.shown.len();
    r.run(0.3, |_| false);
    assert_eq!(r.shown.len(), n, "pictures change while paused");
    let at = r.shown.last().unwrap().1;
    for k in 1..=3 {
        r.p.step(1);
        r.run(0.15, |_| false);
        assert_eq!(r.shown.last().unwrap().1, at + k);
    }
    for k in 1..=4 {
        r.p.step(-1);
        r.run(0.4, |_| false);
        assert_eq!(r.shown.last().unwrap().1, at + 3 - k, "step back {k}");
    }
    r.shown.clear();
    r.p.set_paused(false);
    r.run(0.5, |_| false);
    let n = r.numbers();
    assert!(n[0].abs_diff(at) <= 1 && n.windows(2).all(|w| w[1] == w[0] + 1), "after stepping: {n:?}, paused at {at}");
}

#[test]
fn tracks_follow_each_other_without_a_gap() {
    let a = make("gap1.flac", &Spec { video: None, audio: Some("flac"), secs: 1.5, ..Default::default() });
    let b = make("gap2.flac", &Spec { video: None, audio: Some("flac"), secs: 1.5, first_sample: 72000, ..Default::default() });
    let mut r = Rig::new("gap");
    r.open(&a);
    assert!(r.run(2.0, |r| r.p.is_ready()));
    r.p.preload(7, source(&b));
    assert!(r.run(6.0, |r| r.ended()), "{:?}", r.events);
    let adv = r.events.iter().position(|e| *e == Event::Advanced(7)).expect("no hand-over");
    assert!(r.events[..adv].iter().all(|e| *e != Event::Ended));
    let s = r.sound(2);
    let runs = runs(&s);
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].1, 143999);
}

/// A device of our own runs at the rate of each file. The end of the first one must still be heard.
#[test]
fn another_rate_starts_the_device_anew() {
    let a = make("rate1.flac", &Spec { video: None, audio: Some("flac"), secs: 1.5, ..Default::default() });
    let b = make("rate2.flac", &Spec { video: None, audio: Some("flac"), secs: 1.0, rate: 44100, ..Default::default() });
    let mut r = Rig::with("rate-%", Settings { audio_exclusive: true, ..Default::default() });
    r.open(&a);
    assert!(r.run(2.0, |r| r.p.is_ready()));
    r.p.preload(7, source(&b));
    assert!(r.run(6.0, |r| r.ended()), "{:?}", r.events);
    let adv = r.events.iter().position(|e| *e == Event::Advanced(7)).expect("no hand-over");
    assert!(r.events[..adv].iter().all(|e| *e != Event::Ended));
    for (rate, last) in [(48000, 71999), (44100, 44099)] {
        r.wav = dir().join(format!("rate-{rate}.wav"));
        let runs = runs(&r.sound(2));
        assert_eq!(runs.len(), 1, "{runs:?}");
        // Not even the start is faded.
        assert_eq!(runs[0], (1, last), "at {rate}");
    }
}

/// The film of a DVD is put together from pieces that lie anywhere on the disc.
#[test]
fn a_film_from_a_dvd() {
    let disc = dvd("disc");
    let iso = image_of(&disc);
    for f in [disc, iso] {
        let mut r = Rig::new("dvd");
        r.open(&f);
        assert!(r.run(8.0, |r| r.ended()), "{:?}", r.events);
        let i = r.p.info().unwrap();
        assert_eq!((i.titles.len(), i.on_title), (2, 2), "the longer one is the film");
        assert_eq!(i.chapters.iter().map(|c| c.start).collect::<Vec<_>>(), [0.0, 2.0]);
        assert!((i.duration.unwrap() - 5.0).abs() < 0.1, "{:?}", i.duration);
        let of = |k| i.of(k).map(|s| s.lang.clone()).collect::<Vec<_>>();
        assert_eq!((of(Kind::Audio), of(Kind::Subtitle)), (vec!["en".to_string()], vec!["bn".to_string(), "de".into()]));
        assert_eq!(r.numbers(), (0..125).collect::<Vec<_>>());
        assert!(r.off.iter().all(|o| o.abs() < 0.03), "{:?}", r.off);
        let sound = runs(&r.sound(2));
        assert_eq!(sound.len(), 1, "{sound:?}");
        assert_eq!(sound[0].1, 125 * 1920 - 1);

        let mut r = Rig::new("dvd");
        r.open(&f);
        r.p.seek(3.0, true);
        assert!(r.run(4.0, |r| r.shown.len() > 5));
        assert_eq!(r.numbers()[..3], [75, 76, 77]);
        r.shown.clear();
        r.p.seek(1.0, true);
        assert!(r.run(4.0, |r| r.shown.len() > 5));
        assert_eq!(r.numbers()[..3], [25, 26, 27]);

        // The warning, for those who want to see it.
        let mut r = Rig::new("dvd");
        r.p.open(vlcr::engine::Source { options: vec![("title".into(), "1".into())], ..source(&f) }, None);
        assert!(r.run(4.0, |r| r.ended()), "{:?}", r.events);
        assert_eq!(r.numbers(), (1000..1025).collect::<Vec<_>>());
    }
}

/// The packets of a sound track.
fn packets(f: &std::path::Path, format: Option<&str>) -> Vec<Vec<u8>> {
    let mut i = vlcr::ff::Input::open(&f.to_string_lossy(), format, &[], Default::default()).unwrap();
    i.find_streams().unwrap();
    let a = i.streams().iter().position(|s| unsafe { (*(**s).codecpar).codec_type == vlcr::ff::sys::AVMediaType::AVMEDIA_TYPE_AUDIO }).unwrap();
    let mut p = vlcr::ff::Packet::new();
    let mut v = vec![];
    while i.read(&mut p).is_ok() {
        if p.stream() == a {
            v.push(p.data().to_vec());
        }
    }
    v
}

/// Dolby sound for a receiver has to arrive as it is in the file, whatever the volume and the effects.
#[test]
fn sound_for_a_receiver_is_not_touched() {
    for (codec, frame) in [("ac3", 1536.0 / 48000.0), ("eac3", 1536.0 / 48000.0)] {
        let f = make(&format!("{codec}.mkv"), &Spec { audio: Some(codec), secs: 3.0, ..Default::default() }.with_float());
        let all = packets(&f, None);
        let mut s = Settings { passthrough: Passthrough::Hdmi, volume: 0.5, ..Default::default() };
        s.audio_fx.eq_on = true;
        let sent = |r: &mut Rig| {
            let sound: Vec<u8> = r.sound(2).iter().flatten().flat_map(|x| ((x * 32768.0) as i16).to_le_bytes()).collect();
            let raw = dir().join(format!("{codec}.spdif"));
            std::fs::write(&raw, sound).unwrap();
            packets(&raw, Some("spdif"))
        };
        let mut r = Rig::with(codec, s.clone());
        r.open(&f);
        assert!(r.run(6.0, |r| r.ended()), "{:?}", r.events);
        assert!(r.off.iter().all(|o| o.abs() < 0.03), "{:?}", r.off);
        assert_eq!(r.p.sink().unwrap().underruns.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(sent(&mut r) == all, "{codec} from the start");

        // From the first packet that is not too early.
        let mut r = Rig::with(codec, s.clone());
        r.open(&f);
        r.p.seek(1.0, true);
        assert!(r.run(6.0, |r| r.ended()), "{:?}", r.events);
        let from = (1.0f64 / frame).ceil() as usize;
        let got = sent(&mut r);
        assert!(got.ends_with(&all[from..]) && got.len() <= all.len() - from + 2, "{codec} after a seek: {} of {}", got.len(), all.len());

        // At another speed only our own decoder can do it.
        let mut r = Rig::with(codec, s);
        r.open(&f);
        let coded = |r: &mut Rig| r.p.sink().is_some_and(|k| k.coded.is_some() && k.position().is_some());
        assert!(r.run(2.0, coded));
        r.p.set_speed(1.5);
        assert!(r.run(2.0, |r| !coded(r) && r.p.sink().is_some_and(|k| k.position().is_some())));
        r.p.set_speed(1.0);
        assert!(r.run(2.0, coded));
        assert!(r.events.iter().all(|e| !matches!(e, Event::Notice(_) | Event::Failed(_))), "{:?}", r.events);
    }
}

#[test]
fn speed_changes_keep_picture_and_sound_together() {
    let f = make("speed.mkv", &Spec { secs: 6.0, ..Default::default() });
    let mut r = Rig::new("speed");
    r.open(&f);
    assert!(r.run(3.0, |r| r.shown.len() > 5));
    r.p.set_speed(2.0);
    r.run(0.5, |_| false);
    let (t0, p0) = (std::time::Instant::now(), r.p.position());
    r.off.clear();
    r.run(1.0, |_| false);
    let v = (r.p.position() - p0) / t0.elapsed().as_secs_f64();
    assert!((v - 2.0).abs() < 0.03, "speed {v}");
    assert!(r.off.iter().all(|o| *o < 0.03 && *o > -0.001), "{:?}", r.off);
    r.p.set_speed(0.5);
    r.run(0.4, |_| false);
    let (t0, p0) = (std::time::Instant::now(), r.p.position());
    r.run(1.0, |_| false);
    let v = (r.p.position() - p0) / t0.elapsed().as_secs_f64();
    assert!((v - 0.5).abs() < 0.02, "speed {v}");
}

#[test]
fn a_loop_between_two_points() {
    let f = make("loop.mkv", &Spec::default());
    let mut r = Rig::new("loop");
    r.open(&f);
    assert!(r.run(3.0, |r| r.p.is_ready()));
    r.p.set_loop_ab(Some(1.0), Some(1.4));
    r.p.seek(1.0, true);
    r.run(0.2, |_| false);
    r.shown.clear();
    r.run(1.6, |_| false);
    let n = r.numbers();
    assert!(n.iter().all(|x| (25..=35).contains(x)), "{n:?}");
    assert!(n.iter().filter(|x| **x == 25).count() >= 2, "{n:?}");
}

#[test]
fn video_without_sound_and_sound_without_video() {
    let f = make("mute.mp4", &Spec { audio: None, secs: 1.0, b_frames: 2, ..Default::default() });
    let mut r = Rig::new("mute");
    r.open(&f);
    let t0 = std::time::Instant::now();
    assert!(r.run(4.0, |r| r.ended()), "{:?}", r.events);
    assert!((t0.elapsed().as_secs_f64() - 1.0).abs() < 0.3, "took {:?}", t0.elapsed());
    assert_eq!(r.numbers(), (0..25).collect::<Vec<_>>());
    let f = make("only.wav", &Spec { video: None, secs: 1.0, ..Default::default() });
    let mut r = Rig::new("only");
    r.open(&f);
    assert!(r.run(4.0, |r| r.ended()));
    assert_eq!(runs(&r.sound(2))[0].1, 47999);
}

#[test]
fn problems_are_reported() {
    let bad = dir().join("bad.mp4");
    std::fs::write(&bad, vec![7u8; 5000]).unwrap();
    let mut r = Rig::with("bad", Settings::default());
    for f in [bad, dir().join("missing.mkv")] {
        r.events.clear();
        r.open(&f);
        assert!(r.run(3.0, |r| r.events.iter().any(|e| matches!(e, Event::Failed(_)))), "{:?}", r.events);
    }
}

/// Once a stopped session could still take the sound device from the one that replaced it, which
/// then stood still or was skipped.
#[test]
fn a_discarded_successor_leaves_the_device_alone() {
    let a = make("succ-a.wav", &Spec { video: None, secs: 3.0, ..Default::default() });
    let b = make("succ-b.wav", &Spec { video: None, secs: 3.0, first_sample: 1_000_000, ..Default::default() });
    let mut r = Rig::new("succ");
    for i in 0..12 {
        r.open(&a);
        assert!(r.run(3.0, |r| r.p.is_ready()));
        r.p.preload(1, source(&b));
        // Discard it in different stages of getting ready.
        r.run(i as f64 * 0.004, |_| false);
        r.open(&b);
        assert!(r.run(3.0, |r| r.p.position() > 0.15), "round {i} stands still at {}", r.p.position());
        assert!(r.p.position() < 0.5);
        assert_eq!(r.p.info().unwrap().url, b.to_string_lossy());
        assert!(!r.ended() && !r.events.iter().any(|e| matches!(e, Event::Advanced(_))), "round {i} was skipped");
    }
}

/// The end of the file is read seconds before it is played. That must not disturb the clock of a
/// video that has no sound.
#[test]
fn a_long_silent_video_runs_evenly_to_its_end() {
    let f = make("silent-long.mkv", &Spec { audio: None, secs: 7.0, ..Default::default() });
    let mut r = Rig::new("silent-long");
    r.open(&f);
    let mut last = 0.0;
    let mut back = 0.0f64;
    let begun = std::time::Instant::now();
    assert!(r.run(12.0, |r| {
        let t = r.p.position();
        back = back.max(last - t);
        last = t;
        r.ended()
    }));
    let secs = begun.elapsed().as_secs_f64();
    assert!(back < 0.001, "time went back by {back} s");
    assert!((secs - 7.0).abs() < 0.3, "it took {secs} s");
    assert_eq!(r.numbers(), (0..175).collect::<Vec<_>>());
}

#[test]
fn pictures_that_cannot_be_decoded_are_reported() {
    // A file that looks right, with rubbish for pictures.
    let f = make("rubbish.mkv", &Spec { audio: None, secs: 2.0, video: Some("mpeg4"), ..Default::default() });
    let mut d = std::fs::read(&f).unwrap();
    let from = d.windows(4).position(|w| w == [0x1F, 0x43, 0xB6, 0x75]).unwrap() + 64;
    let n = d.len() - 400;
    // Keeps the framing: only bytes that belong to coded pictures change.
    for i in from..n {
        if d[i] > 1 && d[i..i + 6].iter().all(|b| *b != 0xA3 && *b != 0x81) {
            d[i] = 0x55;
        }
    }
    std::fs::write(&f, d).unwrap();
    let mut r = Rig::new("rubbish");
    r.open(&f);
    assert!(r.run(5.0, |r| r.ended() || r.events.iter().any(|e| matches!(e, Event::Failed(_)))), "it neither ends nor fails: {:?}", r.events);
}

#[test]
fn recordings_that_were_joined() {
    // As when two parts of a recording are glued together: the clock begins again, the size is another.
    let f = joined("joined.ts", (400, 200));
    let mut r = Rig::new("joined");
    r.open(&f);
    assert!(r.run(10.0, |r| r.ended()), "never ended: {:?}", r.events);
    let n = r.numbers();
    assert!(n.windows(2).all(|w| w[1] > w[0]), "{n:?}");
    // The last pictures of the first part may be lost to the decoder at the seam.
    assert!(n.len() >= 146 && n[0] == 0 && *n.last().unwrap() == 149, "{} pictures: {n:?}", n.len());
    let worst = r.off[1..].iter().cloned().fold(0.0, f64::max);
    assert!(worst < 0.05, "late by {worst}");
}
