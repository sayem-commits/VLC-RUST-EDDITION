//! What differs between operating systems: file dialogs, power saving, opening folders.

use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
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

/// Another crash while one is being reported is not worth a word.
pub fn report_crash(what: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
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
        let mut d = rfd::AsyncFileDialog::new().set_title(ask.title).set_directory(&ask.dir);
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
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE"));
        let (z, k) = (find_program("zenity"), find_program("kdialog"));
        let start = if ask.mode == Mode::Save { ask.dir.join(&ask.name) } else { ask.dir.join("") };
        let pats = ask.ext.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(" ");
        let cmd = match (z, k) {
            (_, Some(k)) if kde => Some((k, true)),
            (Some(z), _) => Some((z, false)),
            (None, Some(k)) => Some((k, true)),
            _ => None,
        };
        let Some((prog, is_kde)) = cmd else { return false };
        let mut c = Command::new(prog);
        if is_kde {
            c.args(["--title", ask.title]);
            match ask.mode {
                Mode::Files => c.args(["--multiple", "--separate-output", "--getopenfilename"]),
                Mode::Folder => c.arg("--getexistingdirectory"),
                Mode::Save => c.arg("--getsavefilename"),
            };
            c.arg(&start);
            if ask.mode != Mode::Folder && !pats.is_empty() {
                c.arg(format!("{} ({pats})", ask.what));
            }
        } else {
            c.args(["--file-selection", "--title", ask.title, "--filename"]).arg(&start);
            match ask.mode {
                Mode::Files => c.args(["--multiple", "--separator", "\n"]),
                Mode::Folder => c.arg("--directory"),
                // Old versions only ask before they replace a file if they are told to.
                Mode::Save => c.args(["--save", "--confirm-overwrite"]),
            };
            if ask.mode != Mode::Folder && !pats.is_empty() {
                c.arg(format!("--file-filter={} | {pats} {}", ask.what, pats.to_uppercase())).arg("--file-filter=All files | *");
            }
        }
        std::thread::spawn(move || {
            let out = c.stderr(Stdio::null()).output();
            let v = out.map(|o| String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect()).unwrap_or_default();
            let _ = tx.send(v);
            wake();
        });
        true
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn find_program(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|f| f.is_file()))
}

/// Keeps the screen on for as long as it exists.
pub struct Awake {
    child: Option<Child>,
}

impl Awake {
    pub fn new() -> Awake {
        #[cfg(windows)]
        unsafe {
            power::SetThreadExecutionState(power::CONTINUOUS | power::DISPLAY | power::SYSTEM);
        }
        #[allow(unused_mut)]
        let mut cmd: Option<Command> = None;
        #[cfg(unix)]
        if let Some(p) = find_program("systemd-inhibit") {
            let mut c = Command::new(p);
            // `cat` ends as soon as our end of the pipe is gone, even after a crash.
            c.args(["--what=idle:sleep", "--who=VLC Rust Edition", "--why=Playing a video", "cat"]).stdin(Stdio::piped());
            cmd = Some(c);
        }
        let child = cmd.and_then(|mut c| c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok());
        Awake { child }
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
        unsafe {
            power::SetThreadExecutionState(power::CONTINUOUS);
        }
        if let Some(c) = &mut self.child {
            drop(c.stdin.take());
            let _ = c.wait();
        }
    }
}

#[cfg(windows)]
mod power {
    pub const SYSTEM: u32 = 1;
    pub const DISPLAY: u32 = 2;
    pub const CONTINUOUS: u32 = 0x8000_0000;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn SetThreadExecutionState(flags: u32) -> u32;
    }
}

/// Set by tests, which must not open other programs.
pub static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Opens the folder of a file in the system's file manager.
pub fn show_in_folder(p: &Path) {
    if QUIET.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut c;
    if cfg!(windows) {
        c = Command::new("explorer");
        c.arg(format!("/select,{}", p.display()));
    } else {
        c = Command::new("xdg-open");
        c.arg(p.parent().unwrap_or(p));
    }
    if let Err(e) = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        log::warn!("cannot open the file manager: {e}");
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveKind {
    Disk,
    Stick,
    Disc,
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
    let mut v = vec![Drive { name: "Computer".into(), path: "/".into(), kind: DriveKind::Disk }];
    let user = std::env::var("USER").unwrap_or_default();
    for r in [PathBuf::from("/media").join(&user), PathBuf::from("/run/media").join(&user), "/mnt".into()] {
        for e in std::fs::read_dir(r).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                v.push(Drive { name: e.file_name().to_string_lossy().into_owned(), path: e.path(), kind: DriveKind::Stick });
            }
        }
    }
    v
}
