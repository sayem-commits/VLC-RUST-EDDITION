//! What goes over the network: the web remote, files handed to an open window, online subtitles.
//! The first two use the whole interface and pass unchecked where OSMesa is missing.

mod common;
#[path = "common/desk.rs"]
mod desk;
#[path = "common/screen.rs"]
mod screen;

use common::{Spec, dir, make};
use desk::Desk;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, MutexGuard, Once};
use vlcr::app::history::History;
use vlcr::instance;
use vlcr::online;
use vlcr::settings::Settings;

/// The tests share one folder for settings, so only one of them runs at a time.
fn alone() -> MutexGuard<'static, ()> {
    static M: Mutex<()> = Mutex::new(());
    static ONCE: Once = Once::new();
    let g = M.lock().unwrap_or_else(|e| e.into_inner());
    ONCE.call_once(|| {
        vlcr::logging::init(log::LevelFilter::Warn);
        // Before any other thread exists that could read it.
        unsafe { std::env::set_var("VLC_RUST_HOME", dir().join("home")) };
    });
    g
}

fn settings(tag: &str) -> Settings {
    Settings { audio_device: Some(format!("file:{}", dir().join(format!("{tag}.wav")).display())), hw_decoding: false, autoplay_folder: false, ..Default::default() }
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn files_go_to_the_open_window() {
    let _g = alone();
    let f = make("handed.mkv", &Spec { secs: 20.0, ..Default::default() });
    let g = make("second.mkv", &Spec { secs: 2.0, ..Default::default() });
    assert!(!instance::hand_over(&[text(&f)]), "there is no window yet");
    let Some(mut d) = Desk::open(640, 360, 1.0, settings("handed"), History::default()) else { return };
    let (tx, woken) = channel();
    d.app.others = instance::listen(move || tx.send(()).unwrap());
    let give = |v: Vec<String>| std::thread::spawn(move || instance::hand_over(&v)).join().unwrap();
    assert!(give(vec![text(&f)]));
    assert!(woken.recv().is_ok(), "the window is told to look");
    d.until("the file plays", |a| a.player.position() > 0.2);
    assert!(give(vec!["--enqueue".into(), text(&g)]));
    d.until("the second one waits", |a| a.list.items.len() == 2);
    assert_eq!(d.app.list.current_index(), Some(0));
    // Without the secret word nobody gets in.
    let file = std::fs::read_to_string(vlcr::settings::config_dir().join("instance")).unwrap();
    let port: u16 = file.split(' ').next().unwrap().parse().unwrap();
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.write_all(b"wrong [\"x\"]\n").unwrap();
    let mut s = String::new();
    assert_eq!(c.read_to_string(&mut s).unwrap(), 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(vlcr::settings::config_dir().join("instance")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    instance::forget();
    assert!(!instance::hand_over(&[text(&f)]));
}

struct Reply {
    code: u16,
    head: String,
    body: Vec<u8>,
}
impl Reply {
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

/// Sends one request over a connection that stays open.
fn get(c: &mut BufReader<TcpStream>, path: &str) -> Reply {
    // The password is "geheim".
    write!(c.get_mut(), "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Basic OmdlaGVpbQ==\r\n\r\n").unwrap();
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert!(c.read_line(&mut head).unwrap() > 0, "closed after {head:?}");
    }
    let n = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).unwrap().parse().unwrap();
    let mut body = vec![0; n];
    c.read_exact(&mut body).unwrap();
    Reply { code: head.split(' ').nth(1).unwrap().parse().unwrap(), head, body }
}

#[test]
fn a_browser_controls_the_player() {
    let _g = alone();
    let f = make("web.mkv", &Spec { secs: 30.0, ..Default::default() });
    let port = free_port();
    let set = Settings { remote_enabled: true, remote_port: port, remote_password: "geheim".into(), ..settings("web") };
    let Some(mut d) = Desk::open(640, 360, 1.0, set, History::default()) else { return };
    d.app.offline = false;
    d.run(1.2);
    let url = vlcr::playlist::url_from_path(&f);
    let t = std::thread::spawn(move || {
        let mut c = BufReader::new(TcpStream::connect(("127.0.0.1", port)).unwrap());
        let r = get(&mut c, "/");
        assert!(r.code == 200 && r.head.contains("text/html") && r.body.starts_with(b"<!doctype html>"));
        assert_eq!(get(&mut c, "/requests/status.json").json()["state"], "stopped");
        assert_eq!(get(&mut c, "/art").code, 404);
        get(&mut c, &format!("/requests/status.xml?command=in_play&input={}", url.replace(':', "%3A").replace('/', "%2F")));
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let s = get(&mut c, "/requests/status.json").json();
        assert_eq!((s["state"].as_str(), s["length"].as_i64()), (Some("playing"), Some(30)));
        assert_eq!(s["information"]["category"]["Stream 0"]["Video_resolution"], "320x176");
        get(&mut c, "/requests/status.json?command=seek&val=50%25");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let s = get(&mut c, "/requests/status.json").json();
        assert!((15..=16).contains(&s["time"].as_i64().unwrap()), "{s}");
        let s = get(&mut c, "/requests/status.json?command=volume&val=128").json();
        assert_eq!(s["volume"], 128);
        let s = get(&mut c, "/requests/status.json?command=pl_pause").json();
        assert_eq!(s["state"], "paused");
        let x = String::from_utf8(get(&mut c, "/requests/status.xml").body).unwrap();
        assert!(x.contains("<state>paused</state>") && x.contains("<volume>128</volume>"), "{x}");
        let l = get(&mut c, "/requests/playlist.json").json();
        assert_eq!(l["children"][0]["children"][0]["current"], "current");
        assert_eq!(get(&mut c, "/requests/status.json?command=pl_stop").json()["state"], "stopped");
    });
    while !t.is_finished() {
        d.run(0.05);
    }
    t.join().unwrap();
    // Turned off, the port is free again.
    d.app.set.remote_enabled = false;
    d.run(1.0);
    assert!(TcpListener::bind(("0.0.0.0", port)).is_ok());
}

/// Answers each request with the next of `replies` and passes on what was asked.
fn server(replies: Vec<(u16, String)>) -> (u16, Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut left = replies.into_iter();
        for c in l.incoming().flatten() {
            let mut r = BufReader::new(c);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") && r.read_line(&mut head).unwrap_or(0) > 0 {}
            let n = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
            let mut body = vec![0; n];
            r.read_exact(&mut body).unwrap();
            let Some((code, text)) = left.next() else { return };
            let _ = tx.send(head + &String::from_utf8(body).unwrap());
            let text = text.replace("PORT", &port.to_string());
            write!(r.get_mut(), "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
        }
    });
    (port, rx)
}

#[test]
fn subtitles_from_the_internet() {
    let _g = alone();
    let folder = dir().join("films");
    std::fs::create_dir_all(&folder).unwrap();
    let film: PathBuf = folder.join("The.Quiet.Lake.2026.mkv");
    std::fs::write(&film, vec![1u8; 200_000]).unwrap();
    let srt = "1\n00:00:01,000 --> 00:00:02,000\nHello\n";
    let list = r#"{"data": [{"attributes": {"language": "en", "download_count": 7, "release": "Lake", "moviehash_match": true, "files": [{"file_id": 42}], "feature_details": {"movie_name": "The Quiet Lake"}}}]}"#;
    let (port, asked) = server(vec![(200, list.into()), (200, r#"{"link": "http://127.0.0.1:PORT/file.srt", "remaining": 9}"#.into()), (200, srt.into()), (401, r#"{"message": "no"}"#.into()), (406, r#"{"message": "limit"}"#.into())]);
    unsafe { std::env::set_var("VLC_RUST_OPENSUBTITLES", format!("http://127.0.0.1:{port}")) };

    let l = online::search("the key", "The Quiet Lake 2026", "en, BN", Some(&film)).unwrap();
    assert_eq!((l.len(), l[0].id, l[0].exact, l[0].title.as_str()), (1, 42, true, "The Quiet Lake"));
    let q = asked.recv().unwrap();
    // Every eight bytes are 0x0101010101010101 and there are 2 × 8192 of them, plus the size.
    let hash = format!("{:016x}", 0x0101010101010101u64.wrapping_mul(16384).wrapping_add(200_000));
    assert!(q.starts_with(&format!("GET /api/v1/subtitles?languages=bn,en&moviehash={hash}&query=the%20quiet%20lake%202026 ")), "{q}");
    assert!(q.contains("Api-Key: the key\r\n") && q.contains("User-Agent: VLC-Rust v"), "{q}");

    let f = online::download("the key", 42, Some(&film), "en").unwrap();
    assert_eq!(f, folder.join("The.Quiet.Lake.2026.en.srt"));
    assert_eq!(std::fs::read_to_string(&f).unwrap(), srt);
    let q = asked.recv().unwrap();
    assert!(q.starts_with("POST /api/v1/download ") && q.ends_with(r#"{"file_id":42,"sub_format":"srt"}"#) && q.contains("Content-Type: application/json\r\n"), "{q}");
    assert!(asked.recv().unwrap().starts_with("GET /file.srt "));
    // The player finds it by itself from now on.
    assert!(vlcr::subtitle::load_file(&f, "").is_ok());

    assert_eq!(online::search("bad", "x", "", None).unwrap_err(), "The key was refused. Check it in the settings.");
    let e = online::download("the key", 42, None, "en").unwrap_err();
    assert!(e.contains("daily limit"), "{e}");
    drop(asked);
    let e = online::search("the key", "x", "", None).unwrap_err();
    assert!(e.starts_with("The server cannot be reached"), "{e}");
}
