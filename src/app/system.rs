//! What differs between operating systems: file dialogs, power saving, opening folders.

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
#[cfg(any(windows, target_os = "macos"))]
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

/// Tells the user why the program cannot start. There is no window yet to say it in.
pub fn alert(text: &str) {
    eprintln!("vlc-rust: {text}");
    #[cfg(any(windows, target_os = "macos"))]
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
    #[cfg(any(windows, target_os = "macos"))]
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
    #[cfg(not(any(windows, target_os = "macos")))]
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
                Mode::Save => c.arg("--save"),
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

#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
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
        #[cfg(target_os = "macos")]
        {
            let mut c = Command::new("caffeinate");
            c.args(["-d", "-i", "-w", &std::process::id().to_string()]).stdin(Stdio::null());
            cmd = Some(c);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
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
            if cfg!(target_os = "macos") {
                let _ = c.kill();
            }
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
    } else if cfg!(target_os = "macos") {
        c = Command::new("open");
        c.arg("-R").arg(p);
    } else {
        c = Command::new("xdg-open");
        c.arg(p.parent().unwrap_or(p));
    }
    if let Err(e) = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        log::warn!("cannot open the file manager: {e}");
    }
}

/// Drives, sticks and discs, with a name for each.
pub fn volumes() -> Vec<(String, PathBuf)> {
    let mut v = vec![];
    if cfg!(windows) {
        for l in b'A'..=b'Z' {
            let p = PathBuf::from(format!("{}:\\", l as char));
            if p.exists() {
                v.push((format!("Drive {}:", l as char), p));
            }
        }
        return v;
    }
    let user = std::env::var("USER").unwrap_or_default();
    let roots = if cfg!(target_os = "macos") { vec![PathBuf::from("/Volumes")] } else { vec![PathBuf::from("/media").join(&user), PathBuf::from("/run/media").join(&user), "/mnt".into()] };
    for r in roots {
        for e in std::fs::read_dir(r).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                v.push((e.file_name().to_string_lossy().into_owned(), e.path()));
            }
        }
    }
    v
}
