//! Runs the whole interface on a screen in memory and uses it like a person would.
//! Where OSMesa is missing these tests pass unchecked.

mod common;
#[path = "common/desk.rs"]
mod desk;
#[path = "common/screen.rs"]
mod screen;

use common::{H, Spec, W, dir, make};
use desk::Desk;
use egui::{Pos2, Rect, ResizeDirection, ViewportCommand, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};
use vlcr::app::actions::Action;
use vlcr::app::history::{History, Played};
use vlcr::app::{Page, Panel};
use vlcr::remote::{Answer, Ask, Kind};
use vlcr::settings::{Repeat, Settings};

fn settings(tag: &str) -> Settings {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        vlcr::logging::init(log::LevelFilter::Warn);
        // Before any other thread exists that could read it.
        unsafe { std::env::set_var("VLC_RUST_HOME", dir().join("home")) };
    });
    Settings {
        audio_device: Some(format!("file:{}", dir().join(format!("{tag}.wav")).display())),
        hw_decoding: false,
        snapshot_dir: Some(dir()),
        record_dir: Some(dir()),
        autoplay_folder: false,
        seek_previews: true,
        ..Default::default()
    }
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// A numbered video in a folder of its own.
fn video(tag: &str, secs: f64) -> PathBuf {
    let p = make(&format!("{tag}.mkv"), &Spec { secs, gop: 25, ..Default::default() });
    let d = dir().join(tag);
    std::fs::create_dir_all(&d).unwrap();
    let q = d.join(format!("{tag}.mkv"));
    std::fs::rename(p, &q).unwrap();
    q
}

/// The number of the picture that is really on the screen.
fn seen(d: &Desk) -> u32 {
    let s = d.size() * d.ppp;
    let k = (s.x / W as f32).min(s.y / H as f32);
    let (w, h) = (W as f32 * k, H as f32 * k);
    let (x0, y0) = ((s.x - w) / 2.0, (s.y - h) / 2.0);
    (0..16)
        .map(|b| {
            let x = x0 + (b % 8 * 40 + 20) as f32 / W as f32 * w;
            // Below the messages and above the controls.
            let y = y0 + if b < 8 { 60.0 } else { 118.0 } / H as f32 * h;
            ((d.screen.at(x as usize, y as usize)[1] > 125) as u32) << b
        })
        .sum()
}

/// Where the seek bar is while the controls of the player are visible.
fn bar(d: &Desk, part: f32) -> Pos2 {
    let s = d.size();
    pos2(20.0 + part * (s.x - 40.0), s.y - 79.0)
}

macro_rules! desk {
    ($tag:literal, $w:expr, $h:expr) => {
        match Desk::open($w, $h, 1.0, settings($tag), History::default()) {
            Some(d) => d,
            None => return,
        }
    };
}

#[test]
fn a_video_by_mouse_and_keyboard() {
    let mut d = desk!("mouse", 960, 540);
    let f = video("mouse", 30.0);
    d.app.open(&[text(&f)]);
    d.until("playing", |a| a.player.position() > 0.5);
    assert_eq!(d.app.page, Page::Player);

    // What is on the screen belongs to the time that is heard, all the while.
    for _ in 0..12 {
        d.run(0.07);
        let (n, t) = (seen(&d) as f64 / 25.0, d.app.player.position());
        assert!((t - n).abs() < 0.13, "picture of {n:.2} s at {t:.2} s");
    }

    d.key("Space");
    assert!(d.app.player.paused());
    // The sound fades out over a few thousandths of a second.
    d.run(0.1);
    let n = seen(&d);
    d.run(0.3);
    assert_eq!(seen(&d), n, "a paused picture stands still");
    d.key("E");
    d.run(0.1);
    assert_eq!(seen(&d), n + 1, "one picture further");
    d.key("Shift+E");
    d.run(0.3);
    assert_eq!(seen(&d), n, "and back");
    d.key("Space");
    assert!(d.app.playing());

    d.key("Right");
    d.until("the jump", |a| a.player.position() > 10.9);
    d.run(0.3);
    let (n, t) = (seen(&d) as f64 / 25.0, d.app.player.position());
    assert!((t - n).abs() < 0.13 && t < 13.5, "{n} {t}");
    d.key("Shift+Left");
    assert!(d.app.player.position() < t - 2.0);
    d.key("8");
    d.run(0.2);
    assert!((d.app.player.position() - 24.0).abs() < 1.0, "{}", d.app.player.position());

    // The bar at the bottom: a click, then a drag.
    d.move_to(pos2(300.0, 200.0));
    d.run(0.2);
    d.click(bar(&d, 0.25));
    d.run(0.2);
    assert!((d.app.player.position() - 7.7).abs() < 0.6, "{}", d.app.player.position());
    d.drag(bar(&d, 0.26), bar(&d, 0.5));
    d.run(0.2);
    assert!((d.app.player.position() - 15.2).abs() < 0.6, "{}", d.app.player.position());

    // Clicks on the picture.
    d.click(pos2(480.0, 200.0));
    assert!(d.app.player.paused());
    d.run(0.5);
    d.click(pos2(480.0, 200.0));
    assert!(d.app.playing());
    d.run(0.5);
    for _ in 0..2 {
        d.button(egui::PointerButton::Primary, true);
        d.button(egui::PointerButton::Primary, false);
    }
    d.frames(3);
    assert!(d.fullscreen, "a double click fills the screen");
    assert!(d.app.playing(), "and does not leave it paused");
    d.key("Escape");
    d.frames(2);
    assert!(!d.fullscreen);

    let v = d.app.set.volume;
    d.wheel(-2.0);
    assert!((d.app.set.volume - (v - 0.1)).abs() < 0.001, "{}", d.app.set.volume);
    d.key("Up");
    assert!((d.app.set.volume - (v - 0.05)).abs() < 0.001);
    d.key("M");
    assert!(d.app.set.muted);
    d.key("M");
    assert!(!d.app.set.muted);

    d.key("CloseBracket");
    assert!((d.app.player.speed() - 1.1).abs() < 1e-6);
    d.key("Equals");
    assert_eq!(d.app.player.speed(), 1.0);

    // To the end.
    d.key("9");
    d.until("the end", |a| a.ended);
    d.run(0.2);
    assert_eq!(seen(&d), 749, "the last picture stays");
    d.key("Space");
    d.until("the start", |a| a.playing() && a.player.position() > 0.3 && a.player.position() < 2.0);
    d.key("S");
    assert!(!d.app.player.is_open());
    assert_eq!(d.app.page, Page::Home);
}

#[test]
fn the_edges_resize_the_window() {
    let mut d = desk!("edges", 960, 540);
    d.app.open(&[text(&video("edges", 5.0))]);
    d.until("playing", |a| a.player.position() > 0.2);
    let s = d.size();
    use ResizeDirection as R;
    for (x, y, want) in [(1.0, 1.0, R::NorthWest), (s.x / 2.0, 2.0, R::North), (s.x - 1.0, 9.0, R::NorthEast), (s.x - 2.0, 300.0, R::East), (s.x - 3.0, s.y - 3.0, R::SouthEast), (300.0, s.y - 1.0, R::South), (2.0, s.y - 12.0, R::SouthWest), (0.0, 200.0, R::West)] {
        d.commands.clear();
        d.click(pos2(x, y));
        assert!(d.commands.contains(&ViewportCommand::BeginResize(want)), "{want:?} at {x} {y}: {:?}", d.commands);
        assert_eq!(d.commands.iter().filter(|c| matches!(c, ViewportCommand::StartDrag | ViewportCommand::BeginResize(_))).count(), 1, "{:?}", d.commands);
        assert!(d.app.playing(), "the picture was clicked as well");
    }
    d.commands.clear();
    d.click(pos2(300.0, 200.0));
    assert!(!d.commands.iter().any(|c| matches!(c, ViewportCommand::BeginResize(_))) && !d.app.playing());
}

/// The Explorer starts the program once for each of the files that were chosen.
#[test]
fn files_from_several_starts() {
    let mut d = desk!("starts", 640, 400);
    d.app.set.autoplay_folder = true;
    let dir = std::env::temp_dir().join(format!("vlcr-starts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = video("starts", 5.0);
    let copies: Vec<String> = (1..=4)
        .map(|i| {
            let p = dir.join(format!("Part {i}.mkv"));
            std::fs::copy(&f, &p).unwrap();
            text(&p)
        })
        .collect();
    let t = Instant::now();
    let at = |ms: u64| t + Duration::from_millis(ms);
    // The one that was clicked comes first, the others in any order.
    d.app.open_given(at(0), &copies[1..2]);
    d.until("playing", |a| a.player.position() > 0.1);
    let id = d.app.list.current;
    d.app.open_given(at(40), &copies[3..4]);
    d.app.open_given(at(900), &copies[0..1]);
    let urls = |d: &Desk| d.app.list.items.iter().map(|e| e.url.clone()).collect::<Vec<_>>();
    assert_eq!(urls(&d), [copies[0].clone(), copies[1].clone(), copies[3].clone()]);
    assert!(d.app.list.current == id && d.app.playing() && d.app.player.position() > 0.1);
    // Much later it is something new, which brings its neighbours along.
    d.app.open_given(at(5000), &copies[2..3]);
    assert_eq!(urls(&d), copies);
    assert_eq!(d.app.list.current_index(), Some(2));
    let _ = std::fs::remove_dir_all(dir);
}

/// Media keys and the like, and what the system is told.
#[test]
fn the_controls_of_the_system() {
    use vlcr::app::playing::{Press, State};
    let mut d = desk!("system", 640, 400);
    d.run(0.2);
    assert_eq!(d.app.teller.said.state, State::Stopped);
    let f = video("system", 30.0);
    d.app.open(&[text(&f), text(&f)]);
    d.until("told of the video", |a| a.teller.said.state == State::Playing && a.teller.said.duration.is_some());
    let s = d.app.teller.said.clone();
    assert!(s.video && s.seekable && s.next && s.speed == 1.0 && !s.title.is_empty(), "{s:?}");
    let press = d.app.teller.presser(&d.ctx);
    press(Press::Play);
    d.run(0.2);
    assert!(d.app.playing(), "it plays already");
    press(Press::Pause);
    d.run(0.3);
    assert!(!d.app.playing() && d.app.teller.said.state == State::Paused);
    press(Press::Toggle);
    press(Press::To(20.0));
    d.run(0.5);
    assert!(d.app.playing() && d.app.player.position() > 19.9);
    assert!((d.app.teller.at - 20.0).abs() < 0.5, "{}", d.app.teller.at);
    press(Press::Next);
    d.run(0.4);
    assert_eq!(d.app.list.current_index(), Some(1));
    assert!(!d.app.teller.said.next);
    press(Press::Stop);
    d.run(0.3);
    assert_eq!(d.app.teller.said.state, State::Stopped);
}

#[test]
fn the_controls_hide_and_come_back() {
    let mut d = desk!("hide", 800, 450);
    d.app.set.hide_controls_after = 0.6;
    let f = video("hide", 12.0);
    d.app.open(&[text(&f)]);
    d.move_to(pos2(400.0, 120.0));
    d.until("playing", |a| a.player.position() > 0.2);
    let play = |d: &Desk| {
        let s = d.size();
        d.screen.at((s.x / 2.0 + 18.0) as usize, (s.y - 38.0) as usize)
    };
    d.move_to(pos2(410.0, 120.0));
    d.run(0.3);
    assert!(play(&d)[0] > 200 && play(&d)[2] < 90, "the orange button is there: {:?}", play(&d));
    d.run(1.6);
    let c = play(&d);
    assert!(c[0].abs_diff(c[2]) < 20, "it is gone: {c:?}");
    d.move_to(pos2(420.0, 130.0));
    d.run(0.3);
    assert!(play(&d)[0] > 200);
}

#[test]
fn the_queue() {
    let mut d = desk!("queue", 1100, 640);
    let files: Vec<PathBuf> = (0..3).map(|i| video(&format!("queue{i}"), 2.5)).collect();
    d.app.open(&files.iter().map(|f| text(f)).collect::<Vec<_>>());
    d.until("the first", |a| a.player.position() > 0.2);
    let names = |d: &Desk| d.app.list.items.iter().map(|e| e.title.clone()).collect::<Vec<_>>().join(" ");
    let cur = |d: &Desk| d.app.list.current_index().unwrap();
    assert_eq!(names(&d), "queue0 queue1 queue2");
    d.key("N");
    d.until("the second", |a| a.list.current_index() == Some(1) && a.player.position() > 0.2);
    d.key("P");
    d.until("the first again", |a| a.list.current_index() == Some(0) && a.player.position() > 0.2);
    // It goes on by itself.
    d.until("the next by itself", |a| a.list.current_index() == Some(1));
    d.run(0.4);
    let (n, t) = (seen(&d) as f64 / 25.0, d.app.player.position());
    assert!((t - n).abs() < 0.13, "in step after the change: {n} {t}");

    // The panel: double click, drag to another place, remove.
    d.key("Ctrl+L");
    d.run(0.3);
    assert_eq!(d.app.panel, Some(Panel::Queue));
    let line = |i: usize| pos2(1100.0 - 200.0, 142.0 + 46.0 * i as f32);
    d.click(line(2));
    d.until("the third", |a| a.list.current_index() == Some(2) && a.player.position() > 0.1);
    d.key("Space");
    d.drag(line(0), line(2) + vec2(0.0, 14.0));
    assert_eq!(names(&d), "queue1 queue2 queue0");
    assert_eq!(cur(&d), 1, "what plays stays the same");
    d.move_to(line(0));
    d.frame();
    d.click(pos2(1100.0 - 32.0, 142.0));
    assert_eq!(names(&d), "queue2 queue0");

    // At the end it stops, or begins again.
    d.app.set.repeat = Repeat::All;
    d.key("Space");
    d.key("N");
    d.until("the last", |a| a.list.current_index() == Some(1) && a.player.position() > 0.1);
    d.until("round again", |a| a.list.current_index() == Some(0) && a.player.position() > 0.1);
    d.app.set.repeat = Repeat::Off;
    d.key("N");
    d.until("the end", |a| a.ended && a.list.current_index() == Some(1));
}

#[test]
fn subtitles_next_to_the_file() {
    let mut d = desk!("subs", 960, 540);
    let f = video("subs", 8.0);
    let line = "{\\an5}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}";
    std::fs::write(f.with_extension("en.srt"), format!("1\n00:00:01,000 --> 00:00:02,500\n{line}\n\n2\n00:00:05,000 --> 00:00:07,000\nfar\n")).unwrap();
    d.app.open(&[text(&f)]);
    d.until("the subtitles", |a| a.subtitle_tracks().len() == 1 && a.subtitle_active(false).is_some());
    // Full blocks are white in the middle, where neither picture nor controls are that bright.
    let white = |d: &Desk| (0..40).filter(|i| d.screen.at(420 + i * 3, 270).iter().all(|c| *c > 240)).count();
    d.until("some time", |a| a.player.position() > 0.6);
    assert_eq!(white(&d), 0);
    d.until("the line", |a| a.player.position() > 1.3);
    d.run(0.1);
    assert!(white(&d) > 30, "{}", white(&d));
    // Later by 50 ms with a key, and again until it is gone.
    d.key("Space");
    for _ in 0..12 {
        d.key("H");
    }
    d.run(0.7);
    assert!((d.app.sub_delay[0] - 0.6).abs() < 1e-6);
    assert_eq!(white(&d), 0);
    d.key("Ctrl+Shift+G");
    d.run(0.1);
    assert!(white(&d) > 30);
    d.key("V");
    d.run(0.1);
    assert_eq!(white(&d), 0, "no subtitles");
}

#[test]
fn going_on_where_it_was_left() {
    let f = video("resume", 75.0);
    let mut h = History::default();
    h.note(Played { url: text(&f), title: "resume".into(), position: 40.0, duration: Some(75.0), video: true, at: 1, ..Default::default() });
    let Some(mut d) = Desk::open(960, 540, 1.0, settings("resume"), h) else { return };
    // From the list on the first page.
    d.run(0.5);
    d.shot("resume");
    d.click(pos2(330.0, 370.0));
    d.until("going on", |a| a.player.is_ready() && a.player.position() > 40.2);
    assert!(d.app.player.position() < 42.0);
    let (n, t) = (seen_when_ready(&mut d), d.app.player.position());
    assert!((t - n).abs() < 0.2, "{n} {t}");
    d.app.seek_to(60.0);
    d.run(0.3);
    d.key("S");
    let at = d.app.history.get(&text(&f)).unwrap().position;
    assert!((at - 60.2).abs() < 0.5, "{at}");
}

fn seen_when_ready(d: &mut Desk) -> f64 {
    d.run(0.2);
    seen(d) as f64 / 25.0
}

#[test]
fn a_section_again_and_again() {
    let mut d = desk!("ab", 640, 360);
    let f = video("ab", 10.0);
    d.app.open(&[text(&f)]);
    d.until("playing", |a| a.player.position() > 1.0);
    d.key("Shift+L");
    d.until("a second later", |a| a.player.position() > 2.0);
    d.key("Shift+L");
    let (a, b) = d.app.player.loop_ab();
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(b - a > 0.8 && b - a < 1.3);
    d.run(2.5);
    let t = d.app.player.position();
    assert!(t >= a - 0.05 && t <= b + 0.1, "{t} is not between {a} and {b}");
    d.key("Shift+L");
    d.until("free again", |x| x.player.position() > b + 0.3);
}

#[test]
fn snapshots_and_recordings() {
    let mut d = desk!("snap", 640, 360);
    let f = video("snap", 8.0);
    d.app.open(&[text(&f)]);
    d.until("playing", |a| a.player.position() > 1.0);
    let from = d.app.player.position();
    d.key("Shift+R");
    d.key("Space");
    d.run(0.2);
    let n = seen(&d);
    d.key("Shift+S");
    d.run(0.4);
    let shot = std::fs::read_dir(dir()).unwrap().flatten().map(|e| e.path()).find(|p| text(p).contains("snap 0-0")).expect("a picture was saved");
    let p = vlcr::ff::decode_image(&std::fs::read(shot).unwrap()).unwrap();
    assert_eq!((p.width(), p.height()), (W, H), "as large as the video itself");
    let px = vlcr::ff::Scaler::default().rgba(&p, W, H).unwrap();
    let got: u32 = (0..16).map(|b| ((px[(((b / 8 * 88 + 44) * W + b % 8 * 40 + 20) * 4) as usize] > 125) as u32) << b).sum();
    assert_eq!(got, n);
    d.key("Space");
    d.run(1.5);
    let to = d.app.player.position();
    d.key("Shift+R");
    d.run(0.3);
    let rec = std::fs::read_dir(dir()).unwrap().flatten().map(|e| e.path()).find(|p| text(p).contains("snap recording")).expect("a recording was saved");
    let mut s = vlcr::still::Stills::open(&text(&rec), &[]).unwrap();
    // From the key picture before what was on the screen (one a second) to where it was stopped.
    let len = s.info.duration.unwrap();
    assert!((len - (to - from.floor())).abs() < 0.2, "{len} s from {from} to {to}");
    let p = s.at(0.0, W).unwrap();
    let got: u32 = (0..16).map(|b| ((p.rgba[(((b / 8 * 88 + 44) * W + b % 8 * 40 + 20) * 4) as usize] > 125) as u32) << b).sum();
    assert_eq!(got, from.floor() as u32 * 25);
}

#[test]
fn searching_commands_and_settings() {
    let mut d = desk!("search", 1000, 640);
    d.key("Ctrl+K");
    d.run(0.3);
    d.text("mini");
    d.key("Escape");
    d.run(0.2);
    assert!(d.app.dialog.is_none());
    d.key("Ctrl+K");
    d.run(0.2);
    d.text("settings");
    d.key("Enter");
    d.run(0.2);
    assert!(d.app.dialog.is_none());
    assert_eq!(d.app.page, Page::Settings);
    // Typing into a field must not trigger shortcuts.
    let before = d.app.set.clone();
    d.click(pos2(900.0, 55.0));
    for c in ["m", "r", "l", "s"] {
        d.text(c);
        d.key(&c.to_uppercase());
    }
    assert!(d.app.set == before);
}

#[test]
fn own_keys() {
    let mut d = desk!("keys", 1000, 640);
    d.app.set.keys.insert("Mute".into(), vec!["Ctrl+Shift+X".into()]);
    d.frames(3);
    d.key("M");
    assert!(!d.app.set.muted);
    d.key("Ctrl+Shift+X");
    assert!(d.app.set.muted);
}

#[test]
fn the_remote_control() {
    let mut d = desk!("remote", 640, 360);
    let f = video("remote", 30.0);
    fn ask(d: &mut Desk, kind: Kind, q: &[(&str, &str)]) -> serde_json::Value {
        let a = Ask { kind, query: q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), reply: std::sync::mpsc::channel().0 };
        match d.app.answer(&a) {
            Answer::Json(v) => v,
            _ => panic!("no answer"),
        }
    }
    let s = ask(&mut d, Kind::Status, &[]);
    assert_eq!(s["state"], "stopped");
    ask(&mut d, Kind::Status, &[("command", "in_play"), ("input", &vlcr::playlist::url_from_path(&f))]);
    d.until("playing", |a| a.player.position() > 0.3);
    let s = ask(&mut d, Kind::Status, &[("command", "seek"), ("val", "50%")]);
    assert_eq!((s["state"].as_str(), s["length"].as_i64()), (Some("playing"), Some(30)));
    d.run(0.2);
    assert!((d.app.player.position() - 15.1).abs() < 0.5);
    ask(&mut d, Kind::Status, &[("command", "seek"), ("val", "+5")]);
    d.run(0.2);
    assert!((d.app.player.position() - 20.3).abs() < 0.6, "{}", d.app.player.position());
    ask(&mut d, Kind::Status, &[("command", "volume"), ("val", "128")]);
    assert_eq!(d.app.set.volume, 0.5);
    ask(&mut d, Kind::Status, &[("command", "volume"), ("val", "+64")]);
    assert_eq!(d.app.set.volume, 0.75);
    let s = ask(&mut d, Kind::Status, &[("command", "pl_pause")]);
    assert_eq!(s["state"], "paused");
    let l = ask(&mut d, Kind::Playlist, &[]);
    assert_eq!(l["children"][0]["children"][0]["current"], "current");
    let s = ask(&mut d, Kind::Status, &[("command", "pl_stop")]);
    assert_eq!(s["state"], "stopped");
}

/// Does everything there is to do, in every state, and then presses random things.
#[test]
fn nothing_crashes() {
    let mut d = desk!("monkey", 1000, 620);
    let f = video("monkey", 4.0);
    let g = make("monkey-song.wav", &Spec { video: None, secs: 4.0, ..Default::default() });
    let h = make("silent.mkv", &Spec { audio: None, secs: 3.0, ..Default::default() });
    let all: Vec<Action> = Action::ALL.iter().copied().filter(|a| !matches!(a, Action::Quit | Action::ShowInFolder | Action::OpenClipboard)).collect();
    for open in [None, Some(&f), Some(&g), Some(&h)] {
        if let Some(p) = open {
            d.app.open(&[text(p)]);
            d.until("opening", |a| a.info.is_some());
        }
        for a in &all {
            d.app.act(*a);
            d.frames(2);
            if a.repeats() {
                d.app.act(*a);
                d.frame();
            }
            if d.app.dialog.is_some() {
                d.key("Escape");
                d.app.dialog = None;
            }
            if let (Some(p), false) = (open, d.app.player.is_open()) {
                d.app.open(&[text(p)]);
            }
        }
        d.app.stop();
    }
    d.app.set = settings("monkey");
    // Pages, panels and dialogs at several sizes.
    for scale in [1.0, 1.6, 0.75] {
        d.app.set.ui_scale = scale;
        for p in [Page::Home, Page::Files, Page::Network, Page::Devices, Page::Convert, Page::Settings] {
            d.app.go(p);
            for q in [None, Some(Panel::Queue), Some(Panel::Chapters), Some(Panel::Sound), Some(Panel::Picture), Some(Panel::Subtitles), Some(Panel::Info)] {
                d.app.panel = q;
                d.frames(2);
            }
        }
    }
    d.app.set.ui_scale = 1.0;
    let mut seed = 20261222u32;
    let mut rnd = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    let keys = ["Space", "Enter", "Tab", "Escape", "Left", "Right", "Up", "Down", "A", "C", "D", "Z", "O", "V", "B", "L", "R", "N", "P", "F", "Shift+L", "Ctrl+K", "Ctrl+E", "Ctrl+I", "Ctrl+B", "Ctrl+P", "Ctrl+Shift+M", "5"];
    let n = std::env::var("MONKEY").ok().and_then(|n| n.parse().ok()).unwrap_or(500);
    for i in 0..n {
        if i % 60 == 0 && !d.app.player.is_open() {
            d.app.open(&[text([&f, &g, &h][rnd(3) as usize])]);
        }
        let s = d.size();
        let p = pos2(rnd(s.x as u32) as f32, rnd(s.y as u32) as f32);
        match rnd(12) {
            0..=5 => d.click(p),
            6 => d.right_click(p),
            7 => d.wheel(rnd(5) as f32 - 2.0),
            8 => d.drag(p, pos2(rnd(s.x as u32) as f32, rnd(s.y as u32) as f32)),
            9 => d.text(["a", "1", "%", "ক"][rnd(4) as usize]),
            _ => d.key(keys[rnd(keys.len() as u32) as usize]),
        }
        // Whatever it chose, the window must stay usable.
        d.app.set.ui_scale = d.app.set.ui_scale.clamp(0.75, 1.5);
        let r = d.ctx.content_rect();
        assert!(Rect::from_min_size(Pos2::ZERO, vec2(2000.0, 2000.0)).contains_rect(r), "{r:?}");
    }
    let mut c = std::mem::take(&mut d.cost);
    c.sort();
    println!("{} frames, median {:?}, 99 % {:?}", c.len(), c[c.len() / 2], c[c.len() * 99 / 100]);
}
