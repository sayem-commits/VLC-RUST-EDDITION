//! What the system does for the player: file dialogs, power saving, drives, reports of crashes. The
//! player is made for Windows. On other systems this does nothing, which is enough to test the rest.

use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Files,
    Folder,
    Save,
}

#[derive(Clone, Debug)]
pub struct Ask {
    pub title: &'static str,
    pub mode: Mode,
    /// Suggested file name when saving.
    pub name: String,
    pub dir: PathBuf,
    /// Extensions to offer; empty for all files.
    pub ext: Vec<&'static str>,
    pub what: &'static str,
}

/// Runs `f` and calls `done` with its result from another thread.
#[cfg(windows)]
fn wait_for<F: std::future::Future + Send + 'static>(f: F, done: impl FnOnce(F::Output) + Send + 'static) {
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake};
    struct T(std::thread::Thread);
    impl Wake for T {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    std::thread::spawn(move || {
        let w = Arc::new(T(std::thread::current())).into();
        let mut cx = Context::from_waker(&w);
        let mut f = std::pin::pin!(f);
        loop {
            if let Poll::Ready(r) = f.as_mut().poll(&mut cx) {
                return done(r);
            }
            std::thread::park();
        }
    });
}

/// Has crashes written to a file and told to the user, since a program without a console would just
/// vanish.
pub fn watch_for_crashes() {
    #[cfg(windows)]
    crate::win::prepare();
    let main = std::thread::current().id();
    let old = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        old(i);
        // The others only stop what they were doing.
        if std::thread::current().id() == main {
            report_crash(&format!("{i}\n\n{}", std::backtrace::Backtrace::force_capture()));
        }
    }));
}

/// For tests: a crash says on the console where it happened, instead of in a dialog.
pub fn tell_crashes() {
    QUIET.store(true, std::sync::atomic::Ordering::Relaxed);
    #[cfg(windows)]
    crate::win::prepare();
}

/// Another crash while one is being reported is not worth a word.
pub fn report_crash(what: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    if QUIET.load(Ordering::Relaxed) {
        use std::io::Write;
        // Not with a macro: what those print is kept back while a test runs.
        let _ = writeln!(std::io::stderr(), "\ncrash: {what}");
        #[cfg(windows)]
        crate::win::reported();
        return;
    }
    let what = what.to_string();
    // From a thread of its own: a dialog hands out messages for the windows of its thread, and ours is
    // not fit to take any.
    let t = std::thread::spawn(move || {
        let log: String = crate::logging::lines().iter().rev().take(60).rev().map(|l| format!("{:9.3} {} {}: {}\n", l.at, l.level, l.from, l.text)).collect();
        let p = crate::settings::config_dir().join("crash.txt");
        let _ = std::fs::create_dir_all(crate::settings::config_dir());
        let saved = std::fs::write(&p, format!("{}\n\n{what}\n\nLast messages:\n{log}", crate::versions())).is_ok();
        #[cfg(windows)]
        crate::win::reported();
        let first = what.lines().next().unwrap_or_default();
        alert(&format!("The player has to stop because of a fault in the program.\n\n{first}{}", if saved { format!("\n\nMore about it is in {}", p.display()) } else { String::new() }));
    });
    let _ = t.join();
}

/// Starts the program once more. `env` tells the new one what the old one knows.
pub fn start_again(args: &[String], env: &[(&str, &str)]) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    Command::new(exe).args(args).envs(env.iter().copied()).spawn().is_ok()
}

/// Tells the user why the program cannot start. There is no window yet to say it in.
pub fn alert(text: &str) {
    eprintln!("vlc-rust: {text}");
    #[cfg(windows)]
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("VLC Rust Edition").set_description(text).show();
}

/// Lets a program without a console of its own print to the one it was started from.
pub fn use_console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process: u32) -> i32;
        }
        // The parent's console. Output that was redirected stays where it goes.
        unsafe { AttachConsole(u32::MAX) };
    }
}

/// Shows the system's own file dialog. False if there is none, so that ours has to do.
pub fn native_dialog(ask: &Ask, tx: Sender<Vec<PathBuf>>, wake: impl Fn() + Send + 'static) -> bool {
    #[cfg(windows)]
    {
        let mut d = rfd::AsyncFileDialog::new().set_parent(&crate::win::Owner).set_title(ask.title).set_directory(&ask.dir);
        if !ask.ext.is_empty() {
            d = d.add_filter(ask.what, &ask.ext);
            if ask.mode == Mode::Files {
                d = d.add_filter("All files", &["*"]);
            }
        }
        match ask.mode {
            Mode::Files => wait_for(d.pick_files(), move |r| {
                let _ = tx.send(r.unwrap_or_default().iter().map(|h| h.path().to_path_buf()).collect());
                wake();
            }),
            Mode::Folder => wait_for(d.pick_folder(), move |r| {
                let _ = tx.send(r.iter().map(|h| h.path().to_path_buf()).collect());
                wake();
            }),
            Mode::Save => wait_for(d.set_file_name(&ask.name).save_file(), move |r| {
                let _ = tx.send(r.iter().map(|h| h.path().to_path_buf()).collect());
                wake();
            }),
        }
        true
    }
    #[cfg(not(windows))]
    {
        let _ = (ask, tx, wake);
        false
    }
}

/// Keeps the screen on for as long as it exists. Has to be used on one thread only.
pub struct Awake;

impl Awake {
    pub fn new() -> Awake {
        #[cfg(windows)]
        crate::win::stay_awake(true);
        Awake
    }
}
impl Default for Awake {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(windows)]
        crate::win::stay_awake(false);
    }
}

/// Set by tests, which must not open other programs.
pub static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Shows a file in the Explorer.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn show_in_folder(p: &Path) {
    if QUIET.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    #[cfg(windows)]
    if let Err(e) = crate::win::show_in_folder(p) {
        log::warn!("cannot open the Explorer: {e}");
    }
}

/// Puts a file on the list of recent ones that the taskbar offers.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn remember_file(p: &Path) {
    if QUIET.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    #[cfg(windows)]
    crate::win::remember_file(p);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveKind {
    Disk,
    Stick,
    Disc,
    AudioCd,
    Dvd,
    BluRay,
    Network,
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub name: String,
    pub path: PathBuf,
    pub kind: DriveKind,
}
impl Drive {
    pub fn icon(&self) -> &'static str {
        match self.kind {
            DriveKind::Disk => super::icons::HARD_DRIVE,
            DriveKind::Stick => super::icons::USB,
            DriveKind::Network => super::icons::GLOBE,
            DriveKind::AudioCd => super::icons::VINYL_RECORD,
            _ => super::icons::DISC,
        }
    }
}

static DRIVES: Mutex<(Vec<Drive>, bool)> = Mutex::new((vec![], false));

/// Disks, sticks and discs, as they were when `look_for_drives` last had a look.
pub fn drives() -> Vec<Drive> {
    DRIVES.lock().0.clone()
}

/// Leaves the looking to a thread: a disc that has to start turning takes seconds to answer.
pub fn look_for_drives(done: impl FnOnce() + Send + 'static) {
    if std::mem::replace(&mut DRIVES.lock().1, true) {
        return;
    }
    std::thread::spawn(move || {
        let mut v = list_drives();
        for d in v.iter_mut().filter(|d| !matches!(d.kind, DriveKind::Disk | DriveKind::Network)) {
            if d.path.join("VIDEO_TS").is_dir() {
                d.kind = DriveKind::Dvd;
            } else if d.path.join("BDMV").is_dir() {
                d.kind = DriveKind::BluRay;
            } else if d.kind == DriveKind::Disc && std::fs::read_dir(&d.path).into_iter().flatten().flatten().any(|e| crate::playlist::ext_of(&e.path()) == "cda") {
                d.kind = DriveKind::AudioCd;
            }
        }
        *DRIVES.lock() = (v, false);
        done();
    });
}

#[cfg(windows)]
use crate::win::list_drives;

#[cfg(not(windows))]
fn list_drives() -> Vec<Drive> {
    vec![Drive { name: "Computer".into(), path: "/".into(), kind: DriveKind::Disk }]
}
