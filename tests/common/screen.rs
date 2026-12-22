//! A screen in memory, drawn by OSMesa. Tests that need it are skipped where it is missing.

use eframe::glow;
use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::sync::Arc;

pub struct Screen {
    pub gl: Arc<glow::Context>,
    pub w: usize,
    pub h: usize,
    buf: Vec<u8>,
    _lib: libloading::Library,
}

impl Screen {
    pub fn open(w: usize, h: usize) -> Option<Screen> {
        unsafe {
            let lib = ["libOSMesa.so", "libOSMesa.so.8"].iter().find_map(|n| libloading::Library::new(n).ok());
            let Some(lib) = lib else {
                eprintln!("OSMesa is not installed, skipping");
                return None;
            };
            let create: libloading::Symbol<unsafe extern "C" fn(*const c_int, *mut c_void) -> *mut c_void> = lib.get(b"OSMesaCreateContextAttribs").ok()?;
            let current: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint, c_int, c_int) -> u8> = lib.get(b"OSMesaMakeCurrent").ok()?;
            let store: libloading::Symbol<unsafe extern "C" fn(c_int, c_int)> = lib.get(b"OSMesaPixelStore").ok()?;
            let get: libloading::Symbol<unsafe extern "C" fn(*const c_char) -> *const c_void> = lib.get(b"OSMesaGetProcAddress").ok()?;
            // RGBA, no depth or stencil, core profile 3.3.
            let ctx = create([0x22, 0x1908, 0x30, 0, 0x31, 0, 0x33, 0x34, 0x36, 3, 0x37, 3, 0].as_ptr(), std::ptr::null_mut());
            assert!(!ctx.is_null(), "OSMesa gave no context");
            let mut buf = vec![0u8; w * h * 4];
            assert_ne!(current(ctx, buf.as_mut_ptr().cast(), 0x1401, w as c_int, h as c_int), 0);
            // First row on top.
            store(0x11, 0);
            let gl = Arc::new(glow::Context::from_loader_function(|n| get(CString::new(n).unwrap().as_ptr())));
            drop((create, current, store, get));
            Some(Screen { gl, w, h, buf, _lib: lib })
        }
    }

    pub fn clear(&self) {
        use glow::HasContext as _;
        unsafe {
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    /// What is on the screen, in RGBA from the top left.
    pub fn pixels(&self) -> &[u8] {
        use glow::HasContext as _;
        unsafe {
            self.gl.finish();
            assert_eq!(self.gl.get_error(), glow::NO_ERROR);
        }
        // OSMesa writes behind the compiler's back.
        std::hint::black_box(&self.buf)
    }
    #[allow(dead_code)]
    pub fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.w + x) * 4;
        self.pixels()[i..i + 3].try_into().unwrap()
    }
}
