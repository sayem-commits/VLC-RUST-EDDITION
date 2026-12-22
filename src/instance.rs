//! Hands files to a window that is already open.

use crate::settings::config_dir;
use parking_lot::Mutex;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

fn file() -> PathBuf {
    config_dir().join("instance")
}

/// Held by a program that is about to open its window. The Explorer starts one for every file that
/// was chosen, all at the same time, and they should end up in the same window.
pub struct Turn(#[allow(dead_code)] std::fs::File);

/// Waits until no other start of the program is about to open a window.
fn turn() -> Option<Turn> {
    std::fs::create_dir_all(config_dir()).ok()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(config_dir().join("starting")).ok()?;
    let end = Instant::now() + Duration::from_secs(10);
    // The system gives the lock back when a program ends, whatever the reason.
    while f.try_lock().is_err() {
        if Instant::now() > end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Some(Turn(f))
}

/// Gives `args` to the window that is open, or allows to open one until the `Turn` is dropped.
pub fn hand_over_or_start(args: &[String]) -> Result<Option<Turn>, ()> {
    let known = std::fs::read(file()).ok();
    if hand_over(args) {
        return Err(());
    }
    let turn = turn();
    if std::fs::read(file()).ok() != known && hand_over(args) {
        return Err(());
    }
    Ok(turn)
}

/// Gives `args` to the running player. False if there is none.
pub fn hand_over(args: &[String]) -> bool {
    let Ok(s) = std::fs::read_to_string(file()) else { return false };
    let Some((port, token)) = s.trim().split_once(' ') else { return false };
    let Ok(port) = port.parse::<u16>() else { return false };
    let Ok(mut c) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)) else { return false };
    let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
    #[cfg(windows)]
    crate::win::let_others_come_to_front();
    let msg = format!("{token} {}\n", serde_json::to_string(args).unwrap_or_default());
    let mut ok = [0u8; 2];
    c.write_all(msg.as_bytes()).is_ok() && c.read_exact(&mut ok).is_ok() && &ok == b"ok"
}

/// What a later start of the program was given, and when.
pub type Given = (Instant, Vec<String>);

/// What the file says while this program listens.
static OURS: Mutex<String> = Mutex::new(String::new());

/// Waits for later starts of the program. What they were given arrives through the channel.
pub fn listen(wake: impl Fn() + Send + 'static) -> Option<Receiver<Given>> {
    let l = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let r = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    // Only programs that can read this file, and so belong to the same user, know the word.
    let token = format!("{:016x}{:016x}", r(), r());
    let text = format!("{} {token}", l.local_addr().ok()?.port());
    write_private(&text).ok()?;
    *OURS.lock() = text;
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            for c in l.incoming().flatten() {
                let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
                let mut s = String::new();
                if BufReader::new(&c).take(1 << 20).read_line(&mut s).is_err() {
                    continue;
                }
                let Some((t, args)) = s.trim_end().split_once(' ') else { continue };
                if t != token {
                    continue;
                }
                if let Ok(a) = serde_json::from_str::<Vec<String>>(args) {
                    let _ = (&c).write_all(b"ok");
                    if tx.send((Instant::now(), a)).is_err() {
                        return;
                    }
                    wake();
                }
            }
        })
        .ok()?;
    Some(rx)
}

fn write_private(s: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(config_dir())?;
    let _ = std::fs::remove_file(file());
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(file())?.write_all(s.as_bytes())
}

/// Called when the program ends. The file may belong to a newer window by now.
pub fn forget() {
    let ours = std::mem::take(&mut *OURS.lock());
    if !ours.is_empty() && std::fs::read_to_string(file()).is_ok_and(|s| s == ours) {
        let _ = std::fs::remove_file(file());
    }
}
