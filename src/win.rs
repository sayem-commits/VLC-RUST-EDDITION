//! What only Windows has: sound, discs, names of drives, reports of crashes, and what belongs to a window.

pub mod disc;
mod media;
pub mod sound;
mod taskbar;

use crate::app::playing::{Now, Presser};
use crate::app::system::{Drive, DriveKind};
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::{EXCEPTION_STACK_OVERFLOW, HANDLE, HMODULE};
use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, RtlCaptureStackBackTrace, SEM_FAILCRITICALERRORS, SetErrorMode, SetUnhandledExceptionFilter};
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, INFINITE, SetEvent, Sleep, TerminateProcess, WaitForSingleObject};
use windows::Win32::System::WindowsProgramming::{DRIVE_CDROM, DRIVE_REMOTE, DRIVE_REMOVABLE};
use windows::Win32::UI::Shell::{SHARD_PATHW, SHAddToRecentDocs, SetCurrentProcessExplicitAppUserModelID};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Remembers the window, so that dialogs can be put on top of it.
pub fn own_window(w: &impl HasWindowHandle) {
    if let Ok(RawWindowHandle::Win32(h)) = w.window_handle().map(|h| h.as_raw()) {
        WINDOW.store(h.hwnd.get(), Ordering::Relaxed);
    }
}

/// The window, as the owner of a dialog.
pub struct Owner;
impl HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let h = NonZeroIsize::new(WINDOW.load(Ordering::Relaxed)).ok_or(HandleError::Unavailable)?;
        // The window lives as long as the program.
        Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(h).into()) })
    }
}
impl HasDisplayHandle for Owner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

/// The places outside of the window that show what plays and have buttons for it.
pub struct Controls {
    media: Option<std::sync::mpsc::Sender<media::News>>,
    taskbar: Option<&'static taskbar::Taskbar>,
}

impl Controls {
    /// Has to be called on the thread of the window, before it is shown.
    pub fn new(press: Presser) -> Option<Controls> {
        let w = WINDOW.load(Ordering::Relaxed);
        if w == 0 {
            return None;
        }
        let taskbar = taskbar::Taskbar::new(w, press.clone()).inspect_err(|e| log::warn!("no buttons in the taskbar: {e}")).ok();
        Some(Controls { media: media::start(w, press), taskbar })
    }
    pub fn tell(&self, now: &Now, at: f64) {
        if let Some(t) = self.taskbar {
            t.tell(now);
        }
        if let Some(m) = &self.media {
            let _ = m.send((now.clone(), at));
        }
    }
}

pub fn stay_awake(on: bool) {
    unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
}

/// Opens the folder of a file, with the file selected.
pub fn show_in_folder(p: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // The Explorer has its own rules for quotes.
    std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", p.display())).spawn().map(drop)
}

pub fn remember_file(p: &std::path::Path) {
    let p = HSTRING::from(p);
    // Slow if the file is far away.
    std::thread::spawn(move || unsafe { SHAddToRecentDocs(SHARD_PATHW.0 as u32, Some(p.as_ptr().cast())) });
}

/// The user has just started this program, which gives it the right to bring a window to the front.
/// Passes that right on to the player that is already open.
pub fn let_others_come_to_front() {
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// The drives that have something in them, named the way the Explorer does it.
pub fn list_drives() -> Vec<Drive> {
    let there = unsafe { GetLogicalDrives() };
    let mut v = vec![];
    for i in (0..26).filter(|i| there >> i & 1 == 1) {
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let mut b = [0u16; 261];
        let kind = match unsafe { GetDriveTypeW(&HSTRING::from(&root)) } {
            DRIVE_REMOVABLE => DriveKind::Stick,
            DRIVE_CDROM => DriveKind::Disc,
            DRIVE_REMOTE => DriveKind::Network,
            _ => DriveKind::Disk,
        };
        if kind == DriveKind::Network {
            // Asking the drive itself could take long if its server is gone.
            let mut n = b.len() as u32;
            let _ = unsafe { WNetGetConnectionW(&HSTRING::from(&root[..2]), Some(PWSTR(b.as_mut_ptr())), &mut n) };
        } else if unsafe { GetVolumeInformationW(&HSTRING::from(&root), Some(&mut b), None, None, None, None) }.is_err() {
            continue;
        }
        let name = String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]);
        // From \\server\share.
        let name = match name.strip_prefix(r"\\").and_then(|n| n.split_once('\\')) {
            Some((server, share)) => format!("{share} on {server}"),
            None => name,
        };
        let name = match (name.trim(), kind) {
            ("", DriveKind::Disk) => "Local disk",
            ("", DriveKind::Stick) => "USB drive",
            ("", DriveKind::Network) => "Network drive",
            ("", _) => "Disc",
            (n, _) => n,
        };
        v.push(Drive { name: format!("{name} ({letter}:)"), path: PathBuf::from(root), kind });
    }
    v
}

/// Goes off when a crash is to be reported.
static ALARM: AtomicIsize = AtomicIsize::new(0);
static REPORTED: AtomicBool = AtomicBool::new(false);

/// A crash may happen where everything else then waits for it, such as in the middle of handing out
/// memory. The report would wait as well, forever. This ends the program in any case.
fn start_last_resort() {
    let Ok(e) = (unsafe { CreateEventW(None, true, false, None) }) else { return };
    let e = e.0 as isize;
    ALARM.store(e, Ordering::Release);
    let _ = std::thread::Builder::new().name("last resort".into()).stack_size(1 << 16).spawn(move || unsafe {
        WaitForSingleObject(HANDLE(e as *mut _), INFINITE);
        Sleep(15_000);
        if !REPORTED.load(Ordering::Acquire) {
            let _ = TerminateProcess(GetCurrentProcess(), 3);
        }
    });
}

/// The report is written. Now there may be a dialog, which can stay for as long as the user likes.
pub fn reported() {
    REPORTED.store(true, Ordering::Release);
}

/// Keeps Windows from asking for a disc when an empty drive is looked at, and has faults outside of
/// Rust code reported: without this, the window would just vanish.
pub fn prepare() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if ONCE.is_completed() {
        return;
    }
    ONCE.call_once(start_last_resort);
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS);
        // The same name as in the shortcuts of the installer. Windows takes the title and the icon for
        // its media controls from there, so without them it is better to have no name.
        let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from));
        if dir.is_some_and(|d| d.join("unins000.exe").exists()) {
            let _ = SetCurrentProcessExplicitAppUserModelID(w!("sayem-commits.VLCRustEdition"));
        }
        SetUnhandledExceptionFilter(Some(fault));
    }
}

unsafe extern "system" fn fault(p: *const EXCEPTION_POINTERS) -> i32 {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return 1;
    }
    let _ = unsafe { SetEvent(HANDLE(ALARM.load(Ordering::Acquire) as *mut _)) };
    let r = unsafe { *(*p).ExceptionRecord };
    let code = r.ExceptionCode;
    let mut text = format!("Fault {:08X} in {}", code.0, place(r.ExceptionAddress as usize));
    if code == windows::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION && r.NumberParameters > 1 {
        text += &format!(", access to address {:X}", r.ExceptionInformation[1]);
    }
    if code != EXCEPTION_STACK_OVERFLOW {
        // The libraries have no names in them, so the places have to do.
        let mut at = [std::ptr::null_mut(); 62];
        let n = unsafe { RtlCaptureStackBackTrace(0, &mut at, None) } as usize;
        text += &format!("\n\nCalled from {}\n\n{}", at[..n].iter().map(|p| place(*p as usize)).collect::<Vec<_>>().join(", "), std::backtrace::Backtrace::force_capture());
    }
    crate::app::system::report_crash(&text);
    // Ends the program.
    1
}

/// Module and offset of an address in the code.
fn place(at: usize) -> String {
    let mut m = HMODULE::default();
    let mut b = [0u16; 1024];
    let n = unsafe {
        let _ = GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(at as *const u16), &mut m);
        if m.is_invalid() { 0 } else { GetModuleFileNameW(Some(m), &mut b) as usize }
    };
    let name = String::from_utf16_lossy(&b[..n]);
    let name = name.rsplit('\\').next().filter(|n| !n.is_empty()).unwrap_or("unknown code");
    format!("{name}+{:X}", at.wrapping_sub(m.0 as usize))
}
