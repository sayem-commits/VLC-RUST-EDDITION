//! What only Windows has: names of drives and reports of crashes.

use crate::app::system::{Drive, DriveKind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{EXCEPTION_STACK_OVERFLOW, HMODULE};
use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SEM_FAILCRITICALERRORS, SetErrorMode, SetUnhandledExceptionFilter};
use windows::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};
use windows::Win32::System::WindowsProgramming::{DRIVE_CDROM, DRIVE_REMOTE, DRIVE_REMOVABLE};
use windows::core::{HSTRING, PCWSTR, PWSTR};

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

/// Keeps Windows from asking for a disc when an empty drive is looked at, and has faults outside of
/// Rust code reported: without this, the window would just vanish.
pub fn prepare() {
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS);
        SetUnhandledExceptionFilter(Some(fault));
    }
}

unsafe extern "system" fn fault(p: *const EXCEPTION_POINTERS) -> i32 {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return 1;
    }
    let r = unsafe { *(*p).ExceptionRecord };
    let code = r.ExceptionCode;
    let mut text = format!("Fault {:08X} in {}", code.0, place(r.ExceptionAddress as usize));
    if code == windows::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION && r.NumberParameters > 1 {
        text += &format!(", access to address {:X}", r.ExceptionInformation[1]);
    }
    if code != EXCEPTION_STACK_OVERFLOW {
        text += &format!("\n\n{}", std::backtrace::Backtrace::force_capture());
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
