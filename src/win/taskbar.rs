//! Buttons under the preview of the window in the taskbar, and the progress of conversions on its icon.
//! All of this happens on the thread of the window.

use crate::app::playing::{Now, Press, Presser, State};
use std::cell::Cell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{DefSubclassProc, ITaskbarList3, SetWindowSubclass, TBPF_NOPROGRESS, TBPF_NORMAL, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_DISABLED, THBF_ENABLED, THBN_CLICKED, THUMBBUTTON, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{CreateIcon, GetSystemMetrics, HICON, RegisterWindowMessageW, SM_CXSMICON, WM_COMMAND};
use windows::core::{Result, w};

pub struct Taskbar {
    window: HWND,
    list: ITaskbarList3,
    /// Previous, play, pause and next.
    icons: [HICON; 4],
    press: Presser,
    /// What the taskbar sends once there is a button for the window, and again if it was started anew.
    created: u32,
    there: Cell<bool>,
    look: Cell<Look>,
    progress: Cell<Option<f32>>,
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Look {
    playing: bool,
    open: bool,
    next: bool,
}

impl Taskbar {
    /// Has to come before the window is shown. It is there for as long as the program runs.
    pub fn new(window: isize, press: Presser) -> Result<&'static Taskbar> {
        let window = HWND(window as *mut _);
        let list: ITaskbarList3 = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)? };
        unsafe { list.HrInit()? };
        let n = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64);
        let back = |x: f32, y: f32| (0.16..0.27).contains(&x) && (y - 0.5).abs() < 0.32 || (0.3..0.86).contains(&x) && (y - 0.5).abs() < 0.34 * (x - 0.3) / 0.56;
        let icons = [
            draw(n, back)?,
            draw(n, |x, y| (0.22..0.88).contains(&x) && (y - 0.5).abs() < 0.4 * (0.88 - x) / 0.66)?,
            draw(n, |x, y| ((0.22..0.42).contains(&x) || (0.58..0.78).contains(&x)) && (y - 0.5).abs() < 0.36)?,
            draw(n, |x, y| back(1.0 - x, y))?,
        ];
        let created = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
        let t: &'static Taskbar = Box::leak(Box::new(Taskbar { window, list, icons, press, created, there: Cell::new(false), look: Cell::default(), progress: Cell::new(None) }));
        unsafe { SetWindowSubclass(window, Some(message), 1, t as *const Taskbar as usize).ok()? };
        Ok(t)
    }

    pub fn tell(&self, now: &Now) {
        let look = Look { playing: now.state == State::Playing, open: now.state != State::Stopped, next: now.next };
        if self.look.replace(look) != look && self.there.get() {
            let _ = unsafe { self.list.ThumbBarUpdateButtons(self.window, &self.buttons()) };
        }
        if self.progress.replace(now.progress) != now.progress {
            self.show_progress();
        }
    }

    fn buttons(&self) -> [THUMBBUTTON; 3] {
        let l = self.look.get();
        let one = |id: u32, icon: usize, tip: &str, on: bool| {
            let mut b = THUMBBUTTON { dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS, iId: id, hIcon: self.icons[icon], dwFlags: if on { THBF_ENABLED } else { THBF_DISABLED }, ..Default::default() };
            b.szTip.iter_mut().zip(tip.encode_utf16()).for_each(|(d, c)| *d = c);
            b
        };
        [one(0, 0, "Previous", l.open), if l.playing { one(1, 2, "Pause", true) } else { one(1, 1, "Play", true) }, one(2, 3, "Next", l.next)]
    }

    fn show_progress(&self) {
        let p = self.progress.get();
        unsafe {
            let _ = self.list.SetProgressState(self.window, if p.is_some() { TBPF_NORMAL } else { TBPF_NOPROGRESS });
            if let Some(p) = p {
                let _ = self.list.SetProgressValue(self.window, (p.clamp(0.0, 1.0) * 1000.0) as u64, 1000);
            }
        }
    }
}

unsafe extern "system" fn message(window: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, me: usize) -> LRESULT {
    // It was given a `Taskbar` that is never freed.
    let t = unsafe { &*(me as *const Taskbar) };
    if msg == t.created {
        t.there.set(unsafe { t.list.ThumbBarAddButtons(window, &t.buttons()) }.is_ok());
        t.show_progress();
    } else if msg == WM_COMMAND && (w.0 >> 16) as u32 & 0xffff == THBN_CLICKED {
        match w.0 & 0xffff {
            0 => (t.press)(Press::Previous),
            1 => (t.press)(Press::Toggle),
            2 => (t.press)(Press::Next),
            _ => {}
        }
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(window, msg, w, l) }
}

/// An icon with `n` pixels a side. `inside` gets places from 0 to 1. Orange can be seen on light and on
/// dark taskbars.
fn draw(n: i32, inside: impl Fn(f32, f32) -> bool) -> Result<HICON> {
    const S: i32 = 4;
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let at = |v: i32, i: i32| (v as f32 + (i as f32 + 0.5) / S as f32) / n as f32;
            let hits = (0..S * S).filter(|i| inside(at(x, i % S), at(y, i / S))).count() as i32;
            px.extend([26, 138, 255, (hits * 255 / (S * S)) as u8]);
        }
    }
    // One bit for each pixel, in rows of whole 16 bits. The transparency above takes its place.
    let mask = vec![0u8; ((n + 15) / 16 * 2 * n) as usize];
    unsafe { CreateIcon(None, n, n, 1, 32, mask.as_ptr(), px.as_ptr()) }
}
