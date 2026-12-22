//! A screen in memory: drawn by ANGLE on Windows, the way the player does it without a driver for
//! OpenGL, and by Mesa elsewhere. Tests that need it are skipped where the library is missing.
#![allow(dead_code)]

use eframe::glow::{self, HasContext as _};
use libloading::Library;
use std::borrow::Cow;
use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::sync::Arc;

type Ptr = *mut c_void;

enum Back {
    Mesa(Vec<u8>),
    Egl { display: Ptr, context: Ptr, surface: Ptr },
}

pub struct Screen {
    pub gl: Arc<glow::Context>,
    pub w: usize,
    pub h: usize,
    back: Back,
    lib: Library,
}

impl Screen {
    pub fn open(w: usize, h: usize) -> Option<Screen> {
        let s = unsafe { if cfg!(windows) { Self::angle(w, h) } else { Self::mesa(w, h) } };
        if s.is_none() {
            eprintln!("there is nothing here that draws without a window, skipping");
        }
        s
    }

    unsafe fn mesa(w: usize, h: usize) -> Option<Screen> {
        unsafe {
            let lib = ["libOSMesa.so", "libOSMesa.so.8"].iter().find_map(|n| Library::new(n).ok())?;
            let create = *lib.get::<unsafe extern "C" fn(*const c_int, Ptr) -> Ptr>(b"OSMesaCreateContextAttribs").ok()?;
            let current = *lib.get::<unsafe extern "C" fn(Ptr, Ptr, c_uint, c_int, c_int) -> u8>(b"OSMesaMakeCurrent").ok()?;
            let store = *lib.get::<unsafe extern "C" fn(c_int, c_int)>(b"OSMesaPixelStore").ok()?;
            let get = *lib.get::<unsafe extern "C" fn(*const c_char) -> *const c_void>(b"OSMesaGetProcAddress").ok()?;
            // RGBA, no depth or stencil, core profile 3.3.
            let ctx = create([0x22, 0x1908, 0x30, 0, 0x31, 0, 0x33, 0x34, 0x36, 3, 0x37, 3, 0].as_ptr(), std::ptr::null_mut());
            assert!(!ctx.is_null(), "OSMesa gave no context");
            let mut buf = vec![0u8; w * h * 4];
            assert_ne!(current(ctx, buf.as_mut_ptr().cast(), 0x1401, w as c_int, h as c_int), 0);
            // First row on top.
            store(0x11, 0);
            let gl = Arc::new(glow::Context::from_loader_function(|n| get(CString::new(n).unwrap().as_ptr())));
            Some(Screen { gl, w, h, back: Back::Mesa(buf), lib })
        }
    }

    unsafe fn angle(w: usize, h: usize) -> Option<Screen> {
        unsafe {
            let lib = Library::new("libEGL.dll").ok()?;
            macro_rules! f {
                ($name:literal, $t:ty) => {
                    *lib.get::<$t>($name.as_bytes()).expect($name)
                };
            }
            let get = f!("eglGetProcAddress", unsafe extern "system" fn(*const c_char) -> *const c_void);
            let platform: unsafe extern "system" fn(c_uint, Ptr, *const c_int) -> Ptr = std::mem::transmute(get(c"eglGetPlatformDisplayEXT".as_ptr()));
            // ANGLE, on Direct3D 11.
            let display = platform(0x3202, std::ptr::null_mut(), [0x3203, 0x3208, 0x3038].as_ptr());
            let start = f!("eglInitialize", unsafe extern "system" fn(Ptr, *mut c_int, *mut c_int) -> c_uint);
            assert_eq!(start(display, std::ptr::null_mut(), std::ptr::null_mut()), 1, "ANGLE does not start");
            f!("eglBindAPI", unsafe extern "system" fn(c_uint) -> c_uint)(0x30A0);
            let (mut config, mut n) = (std::ptr::null_mut(), 0);
            // Eight bits each, for surfaces in memory and OpenGL ES 3.
            let want = [0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, 0x3033, 1, 0x3040, 0x40, 0x3038];
            f!("eglChooseConfig", unsafe extern "system" fn(Ptr, *const c_int, *mut Ptr, c_int, *mut c_int) -> c_uint)(display, want.as_ptr(), &mut config, 1, &mut n);
            assert_eq!(n, 1, "no fitting configuration");
            let context = f!("eglCreateContext", unsafe extern "system" fn(Ptr, Ptr, Ptr, *const c_int) -> Ptr)(display, config, std::ptr::null_mut(), [0x3098, 3, 0x3038].as_ptr());
            let size = [0x3057, w as c_int, 0x3056, h as c_int, 0x3038];
            let surface = f!("eglCreatePbufferSurface", unsafe extern "system" fn(Ptr, Ptr, *const c_int) -> Ptr)(display, config, size.as_ptr());
            assert_eq!(f!("eglMakeCurrent", unsafe extern "system" fn(Ptr, Ptr, Ptr, Ptr) -> c_uint)(display, surface, surface, context), 1);
            let gl = Arc::new(glow::Context::from_loader_function(|n| get(CString::new(n).unwrap().as_ptr())));
            Some(Screen { gl, w, h, back: Back::Egl { display, context, surface }, lib })
        }
    }

    pub fn clear(&self) {
        unsafe {
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    fn read(&self, x: usize, y: usize, w: usize, h: usize) -> Vec<u8> {
        let mut b = vec![0; w * h * 4];
        unsafe {
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(x as i32, y as i32, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut b)));
            assert_eq!(self.gl.get_error(), glow::NO_ERROR);
        }
        b
    }

    /// What is on the screen, in RGBA from the top left.
    pub fn pixels(&self) -> Cow<'_, [u8]> {
        match &self.back {
            Back::Mesa(buf) => {
                unsafe {
                    self.gl.finish();
                    assert_eq!(self.gl.get_error(), glow::NO_ERROR);
                }
                // OSMesa writes behind the compiler's back.
                Cow::Borrowed(std::hint::black_box(buf))
            }
            Back::Egl { .. } => Cow::Owned(self.read(0, 0, self.w, self.h).chunks_exact(self.w * 4).rev().flatten().copied().collect()),
        }
    }
    pub fn at(&self, x: usize, y: usize) -> [u8; 3] {
        match self.back {
            Back::Mesa(_) => {
                let i = (y * self.w + x) * 4;
                self.pixels()[i..i + 3].try_into().unwrap()
            }
            Back::Egl { .. } => self.read(x, self.h - 1 - y, 1, 1)[..3].try_into().unwrap(),
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let Back::Egl { display, context, surface } = self.back else { return };
        type Two = unsafe extern "system" fn(Ptr, Ptr) -> c_uint;
        unsafe {
            let none = std::ptr::null_mut();
            if let Ok(f) = self.lib.get::<unsafe extern "system" fn(Ptr, Ptr, Ptr, Ptr) -> c_uint>(b"eglMakeCurrent") {
                f(display, none, none, none);
            }
            for (name, x) in [(&b"eglDestroySurface"[..], surface), (b"eglDestroyContext", context)] {
                if let Ok(f) = self.lib.get::<Two>(name) {
                    f(display, x);
                }
            }
        }
    }
}
