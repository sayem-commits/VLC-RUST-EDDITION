//! Reading the sound of an audio CD from a drive.

use crate::cd::{Disc, SECTOR};
use std::io;
use std::path::Path;
use windows::Win32::Devices::Cdrom::{CDDA, CDROM_READ_TOC_EX, CDROM_READ_TOC_EX_FORMAT_CDTEXT, IOCTL_CDROM_RAW_READ, IOCTL_CDROM_READ_TOC_EX, RAW_READ_INFO};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::HSTRING;

pub struct Drive(HANDLE);
unsafe impl Send for Drive {}

impl Drive {
    /// The drive a file is on.
    pub fn of(path: &Path) -> io::Result<Drive> {
        let p = std::path::absolute(path)?;
        let p = p.to_string_lossy();
        let letter = p.chars().next().filter(|c| c.is_ascii_alphabetic() && p[1..].starts_with(':')).ok_or_else(|| io::Error::other("not on a drive of this computer"))?;
        let name = HSTRING::from(format!(r"\\.\{letter}:"));
        let h = unsafe { CreateFileW(&name, GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }?;
        Ok(Drive(h))
    }

    fn ask<T>(&self, code: u32, what: &T, out: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        unsafe { DeviceIoControl(self.0, code, Some((what as *const T).cast()), size_of::<T>() as u32, Some(out.as_mut_ptr().cast()), out.len() as u32, Some(&mut n), None) }?;
        Ok(n as usize)
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Disc for Drive {
    fn read(&mut self, first: u32, out: &mut [u8]) -> io::Result<()> {
        // Places are given as if every sector held 2048 bytes, as those with files on them do.
        let what = RAW_READ_INFO { DiskOffset: first as i64 * 2048, SectorCount: (out.len() / SECTOR) as u32, TrackMode: CDDA };
        let n = self.ask(IOCTL_CDROM_RAW_READ, &what, out)?;
        if n == out.len() { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
    }

    fn text(&mut self) -> Vec<u8> {
        let what = CDROM_READ_TOC_EX { _bitfield: CDROM_READ_TOC_EX_FORMAT_CDTEXT as u8, SessionTrack: 0, Reserved2: 0, Reserved3: 0 };
        let mut b = vec![0; 4 + 18 * 256 * 8];
        // Most discs have none.
        let n = self.ask(IOCTL_CDROM_READ_TOC_EX, &what, &mut b).unwrap_or(0);
        b.truncate(n);
        b.drain(..n.min(4));
        b
    }
}
