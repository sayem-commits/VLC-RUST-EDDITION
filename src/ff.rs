//! Small RAII wrappers over the FFmpeg C API.
//!
//! Everything `unsafe` about FFmpeg lives here. The rest of the player works with owned
//! values that free themselves and return `Result`s.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use std::{fmt, ptr};

pub use ffmpeg_sys_next as sys;
use sys::{AVCodecID, AVMediaType, AVPixelFormat, AVRational, AVSampleFormat};

pub const SWS_BILINEAR: c_int = 2;
pub const SWS_BICUBIC: c_int = 4;
pub const SWS_ACCURATE_RND: c_int = 0x40000;
pub const SWS_FULL_CHR_H_INT: c_int = 0x2000;
const HW_DEVICE_CTX: c_int = 1;

// ---------------------------------------------------------------- errors

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Error(pub c_int);
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub const EOF: Error = Error(sys::AVERROR_EOF);
    /// Not one of FFmpeg's.
    pub const PROTECTED: Error = Error(-0x4C4F434B);
    pub fn again() -> Error {
        Error(sys::AVERROR(libc::EAGAIN))
    }
    pub fn is_eof(self) -> bool {
        self.0 == sys::AVERROR_EOF
    }
    pub fn is_again(self) -> bool {
        self == Self::again()
    }
    pub fn is_exit(self) -> bool {
        self.0 == sys::AVERROR_EXIT
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Error::PROTECTED {
            return write!(f, "this disc is protected against copying, which this player cannot undo");
        }
        let mut buf = [0 as c_char; 256];
        unsafe { sys::av_strerror(self.0, buf.as_mut_ptr(), buf.len()) };
        write!(f, "{}", cstr(buf.as_ptr()))
    }
}
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FFmpeg error {}: {self}", self.0)
    }
}
impl std::error::Error for Error {}

fn check(code: c_int) -> Result<c_int> {
    if code < 0 { Err(Error(code)) } else { Ok(code) }
}
fn no_mem() -> Error {
    Error(sys::AVERROR(libc::ENOMEM))
}

/// Copies a C string, replacing invalid UTF-8. Null becomes an empty string.
pub fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

// ---------------------------------------------------------------- global setup

#[cfg(all(target_arch = "x86_64", not(windows)))]
type VaList = *mut sys::__va_list_tag;
#[cfg(not(all(target_arch = "x86_64", not(windows))))]
type VaList = sys::va_list;

unsafe extern "C" fn log_callback(avcl: *mut c_void, level: c_int, fmt: *const c_char, vl: VaList) {
    if level > unsafe { sys::av_log_get_level() } {
        return;
    }
    let mut buf = [0 as c_char; 1024];
    let mut prefix = 1;
    unsafe { sys::av_log_format_line2(avcl, level, fmt, vl, buf.as_mut_ptr(), buf.len() as c_int, &mut prefix) };
    let line = cstr(buf.as_ptr());
    let line = line.trim_end();
    if line.is_empty() {
        return;
    }
    let lv = match level {
        l if l <= sys::AV_LOG_ERROR => log::Level::Warn,
        l if l <= sys::AV_LOG_WARNING => log::Level::Info,
        _ => log::Level::Debug,
    };
    log::log!(target: "ffmpeg", lv, "{line}");
}

/// Prepares FFmpeg. Safe to call more than once.
pub fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        sys::av_log_set_level(sys::AV_LOG_WARNING);
        sys::av_log_set_callback(Some(log_callback));
        sys::avformat_network_init();
        sys::avdevice_register_all();
    });
}

pub fn version() -> String {
    cstr(unsafe { sys::av_version_info() })
}
/// The options FFmpeg was built with, which tell what it can do.
pub fn configuration() -> String {
    cstr(unsafe { sys::avutil_configuration() })
}

pub fn q2d(r: AVRational) -> f64 {
    if r.den == 0 { 0.0 } else { r.num as f64 / r.den as f64 }
}

/// Converts a stream timestamp to seconds; `None` when unset.
pub fn ts_secs(ts: i64, tb: AVRational) -> Option<f64> {
    (ts != sys::AV_NOPTS_VALUE).then(|| ts as f64 * q2d(tb))
}

pub fn us_secs(us: i64) -> Option<f64> {
    (us != sys::AV_NOPTS_VALUE).then(|| us as f64 / 1e6)
}

// ---------------------------------------------------------------- dictionaries

pub struct Dict(*mut sys::AVDictionary);

impl Dict {
    pub fn new() -> Self {
        Dict(ptr::null_mut())
    }
    pub fn from(items: &[(String, String)]) -> Self {
        let mut d = Self::new();
        for (k, v) in items {
            d.set(k, v);
        }
        d
    }
    pub fn set(&mut self, k: &str, v: &str) {
        unsafe { sys::av_dict_set(&mut self.0, c(k).as_ptr(), c(v).as_ptr(), 0) };
    }
    pub fn as_mut(&mut self) -> *mut *mut sys::AVDictionary {
        &mut self.0
    }
}
impl Default for Dict {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for Dict {
    fn drop(&mut self) {
        unsafe { sys::av_dict_free(&mut self.0) }
    }
}

pub fn set_tag(d: &mut *mut sys::AVDictionary, k: &str, v: &str) {
    if !v.is_empty() {
        unsafe { sys::av_dict_set(d, c(k).as_ptr(), c(v).as_ptr(), 0) };
    }
}

/// Gives a stream the data its decoder starts with.
pub fn set_extradata(p: &mut sys::AVCodecParameters, d: &[u8]) {
    unsafe {
        sys::av_freep(&mut p.extradata as *mut _ as *mut c_void);
        p.extradata_size = 0;
        p.extradata = sys::av_mallocz(d.len() + sys::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
        if !p.extradata.is_null() {
            ptr::copy_nonoverlapping(d.as_ptr(), p.extradata, d.len());
            p.extradata_size = d.len() as c_int;
        }
    }
}

pub fn dict_items(d: *const sys::AVDictionary) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut e: *const sys::AVDictionaryEntry = ptr::null();
    loop {
        e = unsafe { sys::av_dict_get(d, c"".as_ptr(), e, sys::AV_DICT_IGNORE_SUFFIX) };
        if e.is_null() {
            return out;
        }
        unsafe { out.push((cstr((*e).key), cstr((*e).value))) };
    }
}

// ---------------------------------------------------------------- packets and frames

pub struct Packet(*mut sys::AVPacket);
unsafe impl Send for Packet {}

impl Packet {
    pub fn new() -> Self {
        let p = unsafe { sys::av_packet_alloc() };
        assert!(!p.is_null(), "out of memory");
        Packet(p)
    }
    pub fn raw(&self) -> &sys::AVPacket {
        unsafe { &*self.0 }
    }
    pub fn raw_mut(&mut self) -> &mut sys::AVPacket {
        unsafe { &mut *self.0 }
    }
    pub fn as_ptr(&self) -> *mut sys::AVPacket {
        self.0
    }
    pub fn stream(&self) -> usize {
        self.raw().stream_index as usize
    }
    pub fn size(&self) -> usize {
        self.raw().size.max(0) as usize
    }
    pub fn is_key(&self) -> bool {
        self.raw().flags & sys::AV_PKT_FLAG_KEY != 0
    }
    pub fn unref(&mut self) {
        unsafe { sys::av_packet_unref(self.0) }
    }
    /// A packet holding a copy of `data`.
    pub fn from_data(data: &[u8]) -> Result<Self> {
        let p = Self::new();
        check(unsafe { sys::av_new_packet(p.0, data.len() as c_int) })?;
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), (*p.0).data, data.len()) };
        Ok(p)
    }
    /// Shares the data of a packet FFmpeg owns, such as a cover.
    pub fn copy_of(p: &sys::AVPacket) -> Result<Self> {
        let n = Packet::new();
        check(unsafe { sys::av_packet_ref(n.as_ptr(), p) })?;
        Ok(n)
    }
    pub fn data(&self) -> &[u8] {
        let r = self.raw();
        if r.data.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(r.data, r.size as usize) } }
    }
}
impl Default for Packet {
    fn default() -> Self {
        Self::new()
    }
}
impl Clone for Packet {
    fn clone(&self) -> Self {
        let p = Self::new();
        unsafe { sys::av_packet_ref(p.0, self.0) };
        p
    }
}
impl Drop for Packet {
    fn drop(&mut self) {
        unsafe { sys::av_packet_free(&mut self.0) }
    }
}

pub struct Frame(*mut sys::AVFrame);
unsafe impl Send for Frame {}
unsafe impl Sync for Frame {}

impl Frame {
    pub fn new() -> Self {
        let p = unsafe { sys::av_frame_alloc() };
        assert!(!p.is_null(), "out of memory");
        Frame(p)
    }
    pub fn raw(&self) -> &sys::AVFrame {
        unsafe { &*self.0 }
    }
    pub fn raw_mut(&mut self) -> &mut sys::AVFrame {
        unsafe { &mut *self.0 }
    }
    pub fn as_ptr(&self) -> *mut sys::AVFrame {
        self.0
    }
    pub fn unref(&mut self) {
        unsafe { sys::av_frame_unref(self.0) }
    }
    /// Another reference to the same pixel or sample buffers.
    pub fn new_ref(&self) -> Result<Frame> {
        let f = Frame::new();
        check(unsafe { sys::av_frame_ref(f.0, self.0) })?;
        Ok(f)
    }
    pub fn video(fmt: AVPixelFormat, w: i32, h: i32) -> Result<Frame> {
        let mut f = Frame::new();
        let r = f.raw_mut();
        r.format = fmt as c_int;
        r.width = w;
        r.height = h;
        check(unsafe { sys::av_frame_get_buffer(f.0, 0) })?;
        Ok(f)
    }
    pub fn audio(fmt: AVSampleFormat, rate: i32, channels: i32, samples: i32) -> Result<Frame> {
        let mut f = Frame::new();
        let r = f.raw_mut();
        r.format = fmt as c_int;
        r.sample_rate = rate;
        r.nb_samples = samples;
        unsafe { sys::av_channel_layout_default(&mut r.ch_layout, channels) };
        check(unsafe { sys::av_frame_get_buffer(f.0, 0) })?;
        Ok(f)
    }
    pub fn width(&self) -> i32 {
        self.raw().width
    }
    pub fn height(&self) -> i32 {
        self.raw().height
    }
    pub fn pix_fmt(&self) -> AVPixelFormat {
        pix_fmt_from(self.raw().format)
    }
    pub fn samples(&self) -> usize {
        self.raw().nb_samples.max(0) as usize
    }
    pub fn channels(&self) -> usize {
        self.raw().ch_layout.nb_channels.max(0) as usize
    }
    pub fn is_interlaced(&self) -> bool {
        self.raw().flags & sys::AV_FRAME_FLAG_INTERLACED != 0
    }
    pub fn is_hw(&self) -> bool {
        self.raw().width > 0 && pix_desc(self.pix_fmt()).is_some_and(|d| d.flags & sys::AV_PIX_FMT_FLAG_HWACCEL as u64 != 0)
    }
    /// Copies a hardware surface to system memory. Software frames are returned unchanged.
    pub fn download(self) -> Result<Frame> {
        if !self.is_hw() {
            return Ok(self);
        }
        let out = Frame::new();
        check(unsafe { sys::av_hwframe_transfer_data(out.0, self.0, 0) })?;
        check(unsafe { sys::av_frame_copy_props(out.0, self.0) })?;
        Ok(out)
    }
    /// Raw bytes of one plane, `rows` lines tall.
    pub fn plane(&self, i: usize, rows: usize) -> Option<(&[u8], usize)> {
        let r = self.raw();
        let stride = r.linesize[i];
        if r.data[i].is_null() || stride <= 0 {
            return None;
        }
        Some((unsafe { std::slice::from_raw_parts(r.data[i], stride as usize * rows) }, stride as usize))
    }
    pub fn plane_mut(&mut self, i: usize, rows: usize) -> Option<(&mut [u8], usize)> {
        let r = self.raw();
        let stride = r.linesize[i];
        if r.data[i].is_null() || stride <= 0 {
            return None;
        }
        Some((unsafe { std::slice::from_raw_parts_mut(r.data[i], stride as usize * rows) }, stride as usize))
    }
    pub fn side_data(&self, kind: sys::AVFrameSideDataType) -> Option<&[u8]> {
        let sd = unsafe { sys::av_frame_get_side_data(self.0, kind) };
        if sd.is_null() {
            return None;
        }
        let sd = unsafe { &*sd };
        if sd.data.is_null() { None } else { Some(unsafe { std::slice::from_raw_parts(sd.data, sd.size as usize) }) }
    }
}
impl Default for Frame {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { sys::av_frame_free(&mut self.0) }
    }
}

// ---------------------------------------------------------------- formats

pub fn pix_fmt_from(v: c_int) -> AVPixelFormat {
    // Only values that libavutil itself knows are turned into the enum.
    if v < 0 || unsafe { sys::av_pix_fmt_desc_get(std::mem::transmute::<c_int, AVPixelFormat>(v)) }.is_null() {
        AVPixelFormat::AV_PIX_FMT_NONE
    } else {
        unsafe { std::mem::transmute::<c_int, AVPixelFormat>(v) }
    }
}

pub fn sample_fmt_from(v: c_int) -> AVSampleFormat {
    if (0..=11).contains(&v) { unsafe { std::mem::transmute::<c_int, AVSampleFormat>(v) } } else { AVSampleFormat::AV_SAMPLE_FMT_NONE }
}

pub fn pix_desc(f: AVPixelFormat) -> Option<&'static sys::AVPixFmtDescriptor> {
    unsafe { sys::av_pix_fmt_desc_get(f).as_ref() }
}

pub fn pix_fmt_name(f: AVPixelFormat) -> String {
    cstr(unsafe { sys::av_get_pix_fmt_name(f) })
}

pub fn pix_fmt_by_name(name: &str) -> AVPixelFormat {
    unsafe { sys::av_get_pix_fmt(c(name).as_ptr()) }
}

/// Which speakers the channels are for, a bit for each as Windows has them. 0 if that says nothing.
pub fn speakers(l: &sys::AVChannelLayout) -> u32 {
    let l = Layout::copy_of(l);
    let mask = if l.0.order == sys::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE { unsafe { l.0.u.mask } } else { 0 };
    // Windows knows the first 18.
    if mask >> 18 == 0 { mask as u32 } else { 0 }
}

/// An owned channel layout.
pub struct Layout(pub sys::AVChannelLayout);
unsafe impl Send for Layout {}

impl Layout {
    pub fn default_for(channels: usize) -> Layout {
        let mut l: sys::AVChannelLayout = unsafe { std::mem::zeroed() };
        unsafe { sys::av_channel_layout_default(&mut l, channels as c_int) };
        Layout(l)
    }
    pub fn copy_of(src: &sys::AVChannelLayout) -> Layout {
        let mut l: sys::AVChannelLayout = unsafe { std::mem::zeroed() };
        unsafe { sys::av_channel_layout_copy(&mut l, src) };
        if l.order == sys::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC && l.nb_channels > 0 {
            return Layout::default_for(l.nb_channels as usize);
        }
        Layout(l)
    }
    pub fn of_speakers(mask: u32) -> Layout {
        let mut l: sys::AVChannelLayout = unsafe { std::mem::zeroed() };
        unsafe { sys::av_channel_layout_from_mask(&mut l, mask as u64) };
        Layout(l)
    }
    pub fn describe(l: &sys::AVChannelLayout) -> String {
        let mut b = [0 as c_char; 128];
        unsafe { sys::av_channel_layout_describe(l, b.as_mut_ptr(), b.len()) };
        cstr(b.as_ptr())
    }
}
impl Drop for Layout {
    fn drop(&mut self) {
        unsafe { sys::av_channel_layout_uninit(&mut self.0) }
    }
}

// ---------------------------------------------------------------- input

/// Lets another thread cancel blocking I/O, and bounds how long one operation may take.
#[derive(Default)]
pub struct Interrupt {
    pub abort: AtomicBool,
    deadline_ms: AtomicU64,
}

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

impl Interrupt {
    pub fn arm(&self, timeout: Option<Duration>) {
        self.deadline_ms.store(timeout.map_or(0, |t| now_ms() + t.as_millis() as u64), Ordering::Relaxed);
    }
    pub fn aborted(&self) -> bool {
        self.abort.load(Ordering::Relaxed)
    }
}

unsafe extern "C" fn interrupt_cb(p: *mut c_void) -> c_int {
    let i = unsafe { &*(p as *const Interrupt) };
    let d = i.deadline_ms.load(Ordering::Relaxed);
    (i.aborted() || (d != 0 && now_ms() > d)) as c_int
}

pub struct Input {
    ctx: *mut sys::AVFormatContext,
    pub interrupt: Arc<Interrupt>,
    /// Set if it does not read by itself.
    own: *mut sys::AVIOContext,
    /// Set for titles of DVDs.
    pub dvd: Option<crate::engine::dvd::Extra>,
}
unsafe impl Send for Input {}

/// Anything that can be read like a file.
pub trait ReadSeek: std::io::Read + std::io::Seek + Send {}
impl<T: std::io::Read + std::io::Seek + Send> ReadSeek for T {}

unsafe extern "C" fn own_read(p: *mut c_void, buf: *mut u8, n: c_int) -> c_int {
    let m = unsafe { &mut *(p as *mut Box<dyn ReadSeek>) };
    match m.read(unsafe { std::slice::from_raw_parts_mut(buf, n.max(0) as usize) }) {
        Ok(0) => sys::AVERROR_EOF,
        Ok(n) => n as c_int,
        Err(e) => {
            log::warn!("reading failed: {e}");
            sys::AVERROR(libc::EIO)
        }
    }
}
unsafe extern "C" fn own_seek(p: *mut c_void, off: i64, whence: c_int) -> i64 {
    use std::io::SeekFrom;
    const AVSEEK_SIZE: c_int = 0x10000;
    let m = unsafe { &mut *(p as *mut Box<dyn ReadSeek>) };
    let r = if whence & AVSEEK_SIZE != 0 {
        m.stream_position().and_then(|at| {
            let n = m.seek(SeekFrom::End(0))?;
            m.seek(SeekFrom::Start(at))?;
            Ok(n)
        })
    } else {
        m.seek(match whence & 0xffff {
            0 => SeekFrom::Start(off.max(0) as u64),
            1 => SeekFrom::Current(off),
            2 => SeekFrom::End(off),
            _ => return -1,
        })
    };
    r.map_or(-1, |p| p as i64)
}

impl Input {
    pub fn open(url: &str, format: Option<&str>, options: &[(String, String)], interrupt: Arc<Interrupt>) -> Result<Input> {
        init();
        if format.is_none()
            && let Some(r) = crate::engine::dvd::open(url, options, interrupt.clone())
        {
            return r;
        }
        if format.is_none() && url.to_ascii_lowercase().ends_with(".cda") {
            return match crate::cd::open(std::path::Path::new(url)) {
                Ok(t) => Self::from_reader("track.wav", None, Box::new(t), interrupt),
                Err(e) => {
                    log::warn!("{url}: {e}");
                    Err(Error(sys::AVERROR(libc::EIO)))
                }
            };
        }
        unsafe {
            let mut ctx = sys::avformat_alloc_context();
            if ctx.is_null() {
                return Err(no_mem());
            }
            (*ctx).interrupt_callback =
                sys::AVIOInterruptCB { callback: Some(interrupt_cb), opaque: Arc::as_ptr(&interrupt) as *mut c_void };
            let fmt = match format {
                Some(f) => {
                    let p = sys::av_find_input_format(c(f).as_ptr());
                    if p.is_null() {
                        sys::avformat_free_context(ctx);
                        return Err(Error(sys::AVERROR(libc::EINVAL)));
                    }
                    p
                }
                None => ptr::null(),
            };
            let mut d = Dict::from(options);
            // On failure avformat_open_input frees the context itself.
            check(sys::avformat_open_input(&mut ctx, c(url).as_ptr(), fmt as _, d.as_mut()))?;
            Ok(Input { ctx, interrupt, own: ptr::null_mut(), dvd: None })
        }
    }

    /// Opens a file already held in memory. `name` helps to recognise the format.
    pub fn from_memory(name: &str, data: Vec<u8>) -> Result<Input> {
        Self::from_reader(name, None, Box::new(std::io::Cursor::new(data)), Arc::default())
    }

    /// Opens what `from` gives as if it were a file with that name.
    pub fn from_reader(name: &str, format: Option<&str>, from: Box<dyn ReadSeek>, interrupt: Arc<Interrupt>) -> Result<Input> {
        init();
        unsafe {
            let mut ctx = sys::avformat_alloc_context();
            let buf = sys::av_malloc(16384) as *mut u8;
            let m = Box::into_raw(Box::new(from));
            let io = sys::avio_alloc_context(buf, 16384, 0, m as *mut c_void, Some(own_read), None, Some(own_seek));
            if ctx.is_null() || io.is_null() {
                return Err(no_mem());
            }
            (*ctx).pb = io;
            (*ctx).interrupt_callback = sys::AVIOInterruptCB { callback: Some(interrupt_cb), opaque: Arc::as_ptr(&interrupt) as *mut c_void };
            let fmt = format.map_or(ptr::null(), |f| sys::av_find_input_format(c(f).as_ptr()));
            let r = check(sys::avformat_open_input(&mut ctx, c(name).as_ptr(), fmt as _, ptr::null_mut()));
            let me = Input { ctx, interrupt, own: io, dvd: None };
            r.map(|_| me)
        }
    }

    pub fn find_streams(&mut self) -> Result<()> {
        check(unsafe { sys::avformat_find_stream_info(self.ctx, ptr::null_mut()) })?;
        if let Some(d) = &self.dvd {
            d.apply(self);
        }
        Ok(())
    }
    pub fn raw(&self) -> &sys::AVFormatContext {
        unsafe { &*self.ctx }
    }
    pub fn raw_mut(&mut self) -> &mut sys::AVFormatContext {
        unsafe { &mut *self.ctx }
    }
    pub fn as_ptr(&self) -> *mut sys::AVFormatContext {
        self.ctx
    }
    pub fn streams(&self) -> &[*mut sys::AVStream] {
        let r = self.raw();
        if r.streams.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(r.streams, r.nb_streams as usize) } }
    }
    pub fn stream(&self, i: usize) -> &sys::AVStream {
        unsafe { &*self.streams()[i] }
    }
    pub fn set_discard(&mut self, i: usize, discard: bool) {
        let s = self.streams()[i];
        unsafe { (*s).discard = if discard { sys::AVDiscard::AVDISCARD_ALL } else { sys::AVDiscard::AVDISCARD_DEFAULT } };
    }
    pub fn best_stream(&self, kind: AVMediaType, related: Option<usize>) -> Option<usize> {
        let r = unsafe { sys::av_find_best_stream(self.ctx, kind, -1, related.map_or(-1, |i| i as c_int), ptr::null_mut(), 0) };
        (r >= 0).then_some(r as usize)
    }
    pub fn read(&mut self, p: &mut Packet) -> Result<()> {
        check(unsafe { sys::av_read_frame(self.ctx, p.as_ptr()) }).map(|_| ())
    }
    /// Seeks to the last keyframe at or before `secs` (absolute container time).
    pub fn seek(&mut self, secs: f64) -> Result<()> {
        let ts = (secs * 1e6) as i64;
        unsafe {
            let r = sys::avformat_seek_file(self.ctx, -1, i64::MIN, ts, ts, 0);
            if r >= 0 {
                return Ok(());
            }
            // Some demuxers refuse targets before their first keyframe; let them round up instead.
            check(sys::avformat_seek_file(self.ctx, -1, i64::MIN, ts, i64::MAX, 0)).map(|_| ())
        }
    }
    pub fn seek_byte_ratio(&mut self, ratio: f64) -> Result<()> {
        unsafe {
            let pb = (*self.ctx).pb;
            if pb.is_null() {
                return Err(Error(sys::AVERROR(libc::EINVAL)));
            }
            let size = check64(sys::avio_size(pb))?;
            check(sys::av_seek_frame(self.ctx, -1, (size as f64 * ratio.clamp(0.0, 1.0)) as i64, sys::AVSEEK_FLAG_BYTE)).map(|_| ())
        }
    }
    pub fn start_time(&self) -> f64 {
        us_secs(self.raw().start_time).unwrap_or(0.0)
    }
    pub fn duration(&self) -> Option<f64> {
        us_secs(self.raw().duration).filter(|d| *d > 0.0)
    }
    pub fn format_name(&self) -> String {
        unsafe { cstr((*self.raw().iformat).name) }
    }
    pub fn format_long_name(&self) -> String {
        unsafe { cstr((*self.raw().iformat).long_name) }
    }
    pub fn format_flags(&self) -> c_int {
        unsafe { (*self.raw().iformat).flags }
    }
    pub fn is_seekable(&self) -> bool {
        unsafe {
            let r = self.raw();
            r.pb.is_null() || (*r.pb).seekable != 0 || r.iformat.as_ref().is_some_and(|f| f.read_seek_available())
        }
    }
    pub fn metadata(&self) -> Vec<(String, String)> {
        dict_items(self.raw().metadata)
    }
    /// Tags that changed since the last call, as they do in live streams.
    pub fn new_metadata(&mut self) -> Option<Vec<(String, String)>> {
        let c = self.raw_mut();
        let mut m = None;
        if std::mem::take(&mut c.event_flags) & sys::AVFMT_EVENT_FLAG_METADATA_UPDATED as c_int != 0 {
            m = Some(dict_items(c.metadata));
        }
        for s in self.streams() {
            let s = unsafe { &mut **s };
            if s.event_flags & sys::AVSTREAM_EVENT_FLAG_METADATA_UPDATED as c_int != 0 {
                s.event_flags = 0;
                m.get_or_insert_default().extend(dict_items(s.metadata));
            }
        }
        m
    }
    pub fn bytes_read(&self) -> u64 {
        unsafe { self.raw().pb.as_ref().map_or(0, |p| p.bytes_read.max(0) as u64) }
    }
}

trait SeekHint {
    fn read_seek_available(&self) -> bool;
}
impl SeekHint for sys::AVInputFormat {
    fn read_seek_available(&self) -> bool {
        // Segmented network formats can seek although their byte stream cannot.
        let n = cstr(self.name);
        ["hls", "dash", "rtsp", "concat"].iter().any(|x| n.split(',').any(|y| y == *x))
    }
}

fn check64(v: i64) -> Result<i64> {
    if v < 0 { Err(Error(v as c_int)) } else { Ok(v) }
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe {
            sys::avformat_close_input(&mut self.ctx);
            if !self.own.is_null() {
                drop(Box::from_raw((*self.own).opaque as *mut Box<dyn ReadSeek>));
                sys::av_freep(&mut (*self.own).buffer as *mut _ as *mut c_void);
                sys::avio_context_free(&mut self.own);
            }
        }
    }
}

/// Reads a whole resource through FFmpeg's protocols (http, https, ftp, file …).
pub fn fetch(url: &str, options: &[(String, String)], limit: usize, timeout: Duration) -> Result<Vec<u8>> {
    init();
    let int = Interrupt::default();
    int.arm(Some(timeout));
    unsafe {
        let cb = sys::AVIOInterruptCB { callback: Some(interrupt_cb), opaque: &int as *const _ as *mut c_void };
        let mut io = ptr::null_mut();
        let mut d = Dict::from(options);
        check(sys::avio_open2(&mut io, c(url).as_ptr(), sys::AVIO_FLAG_READ, &cb, d.as_mut()))?;
        let mut out = vec![];
        let mut buf = [0u8; 32768];
        let r = loop {
            let n = sys::avio_read(io, buf.as_mut_ptr(), buf.len() as c_int);
            if n == sys::AVERROR_EOF || n == 0 {
                break Ok(out);
            }
            if n < 0 {
                break Err(Error(n));
            }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > limit {
                break Err(Error(sys::AVERROR(libc::EFBIG)));
            }
        };
        sys::avio_closep(&mut io);
        r
    }
}

// ---------------------------------------------------------------- hardware devices

pub fn hw_device_types() -> Vec<String> {
    let mut out = vec![];
    let mut t = sys::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE;
    loop {
        t = unsafe { sys::av_hwdevice_iterate_types(t) };
        if t == sys::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE {
            return out;
        }
        out.push(cstr(unsafe { sys::av_hwdevice_get_type_name(t) }));
    }
}

struct HwState {
    want: AVPixelFormat,
    failed: AtomicBool,
}

unsafe extern "C" fn pick_format(ctx: *mut sys::AVCodecContext, fmts: *const AVPixelFormat) -> AVPixelFormat {
    unsafe {
        let hw = ((*ctx).opaque as *const HwState).as_ref();
        let mut p = fmts;
        let mut software = AVPixelFormat::AV_PIX_FMT_NONE;
        while *p != AVPixelFormat::AV_PIX_FMT_NONE {
            if hw.is_some_and(|h| h.want == *p) {
                return *p;
            }
            if software == AVPixelFormat::AV_PIX_FMT_NONE && pix_desc(*p).is_some_and(|d| d.flags & sys::AV_PIX_FMT_FLAG_HWACCEL as u64 == 0) {
                software = *p;
            }
            p = p.add(1);
        }
        if let Some(h) = hw {
            h.failed.store(true, Ordering::Relaxed);
        }
        software
    }
}

// ---------------------------------------------------------------- decoder

pub struct Decoder {
    ctx: *mut sys::AVCodecContext,
    hw: Option<Box<HwState>>,
    pub hw_name: Option<String>,
}
unsafe impl Send for Decoder {}

#[derive(Clone, Default)]
pub struct DecoderOptions {
    /// 0 lets FFmpeg choose.
    pub threads: i32,
    /// Hardware device types to try, in order.
    pub hw: Vec<String>,
    pub low_delay: bool,
    pub skip_loop_filter: bool,
    pub fast: bool,
}

pub fn find_decoder(id: AVCodecID) -> Option<*const sys::AVCodec> {
    unsafe {
        // FFmpeg's own AV1 decoder only works with hardware; prefer a complete one.
        if id == AVCodecID::AV_CODEC_ID_AV1 {
            for n in ["libdav1d", "libaom-av1"] {
                let p = sys::avcodec_find_decoder_by_name(c(n).as_ptr());
                if !p.is_null() {
                    return Some(p);
                }
            }
        }
        let p = sys::avcodec_find_decoder(id);
        (!p.is_null()).then_some(p as *const _)
    }
}

impl Decoder {
    pub fn open(st: &sys::AVStream, opts: &DecoderOptions) -> Result<Decoder> {
        let par = unsafe { &*st.codecpar };
        let is_video = par.codec_type == AVMediaType::AVMEDIA_TYPE_VIDEO;
        if is_video {
            for name in &opts.hw {
                if let Ok(d) = Self::open_with(st, opts, Some(name)) {
                    return Ok(d);
                }
            }
        }
        Self::open_with(st, opts, None)
    }

    fn open_with(st: &sys::AVStream, opts: &DecoderOptions, hw: Option<&str>) -> Result<Decoder> {
        unsafe {
            let par = st.codecpar;
            let missing = Error(sys::AVERROR(libc::ENOSYS));
            let mut codec = find_decoder((*par).codec_id).ok_or(missing)?;
            let mut hw_state = None;
            let mut hw_type = sys::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE;
            if let Some(name) = hw {
                hw_type = sys::av_hwdevice_find_type_by_name(c(name).as_ptr());
                if hw_type == sys::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE {
                    return Err(missing);
                }
                let native = sys::avcodec_find_decoder((*par).codec_id);
                for cand in [codec, native as *const _] {
                    let mut i = 0;
                    while hw_state.is_none() && !cand.is_null() {
                        let cfg = sys::avcodec_get_hw_config(cand, i);
                        if cfg.is_null() {
                            break;
                        }
                        if (*cfg).methods as c_int & HW_DEVICE_CTX != 0 && (*cfg).device_type == hw_type {
                            hw_state = Some(Box::new(HwState { want: (*cfg).pix_fmt, failed: AtomicBool::new(false) }));
                            codec = cand;
                        }
                        i += 1;
                    }
                }
                if hw_state.is_none() {
                    return Err(missing);
                }
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(no_mem());
            }
            let mut d = Decoder { ctx, hw: hw_state, hw_name: hw.map(str::to_owned) };
            check(sys::avcodec_parameters_to_context(ctx, par))?;
            (*ctx).pkt_timebase = st.time_base;
            if let Some(h) = &mut d.hw {
                let mut dev = ptr::null_mut();
                check(sys::av_hwdevice_ctx_create(&mut dev, hw_type, ptr::null(), ptr::null_mut(), 0))?;
                (*ctx).hw_device_ctx = dev;
                (*ctx).opaque = &mut **h as *mut HwState as *mut c_void;
                (*ctx).get_format = Some(pick_format);
                (*ctx).thread_count = 1;
                (*ctx).extra_hw_frames = 6;
            } else if (*par).codec_type == AVMediaType::AVMEDIA_TYPE_VIDEO {
                (*ctx).thread_count = opts.threads;
                if opts.low_delay {
                    (*ctx).flags |= sys::AV_CODEC_FLAG_LOW_DELAY as c_int;
                    (*ctx).thread_type = sys::FF_THREAD_SLICE;
                }
            }
            if opts.fast {
                (*ctx).flags2 |= sys::AV_CODEC_FLAG2_FAST as c_int;
            }
            if opts.skip_loop_filter {
                (*ctx).skip_loop_filter = sys::AVDiscard::AVDISCARD_ALL;
            }
            check(sys::avcodec_open2(ctx, codec, ptr::null_mut()))?;
            Ok(d)
        }
    }

    pub fn raw(&self) -> &sys::AVCodecContext {
        unsafe { &*self.ctx }
    }
    pub fn raw_mut(&mut self) -> &mut sys::AVCodecContext {
        unsafe { &mut *self.ctx }
    }
    pub fn as_ptr(&self) -> *mut sys::AVCodecContext {
        self.ctx
    }
    pub fn codec_name(&self) -> String {
        unsafe { self.raw().codec.as_ref().map_or(String::new(), |c| cstr(c.name)) }
    }
    /// `None` drains the decoder.
    pub fn send(&mut self, p: Option<&Packet>) -> Result<()> {
        check(unsafe { sys::avcodec_send_packet(self.ctx, p.map_or(ptr::null(), |p| p.as_ptr() as *const _)) }).map(|_| ())
    }
    pub fn receive(&mut self) -> Result<Frame> {
        let f = Frame::new();
        check(unsafe { sys::avcodec_receive_frame(self.ctx, f.as_ptr()) })?;
        Ok(f)
    }
    pub fn flush(&mut self) {
        unsafe { sys::avcodec_flush_buffers(self.ctx) }
    }
    pub fn set_skip(&mut self, d: sys::AVDiscard) {
        unsafe { (*self.ctx).skip_frame = d }
    }
    /// Decodes one subtitle packet.
    pub fn subtitle(&mut self, p: &Packet) -> Result<Option<Subtitle>> {
        unsafe {
            let mut s: sys::AVSubtitle = std::mem::zeroed();
            let mut got = 0;
            check(sys::avcodec_decode_subtitle2(self.ctx, &mut s, &mut got, p.as_ptr()))?;
            if got == 0 {
                return Ok(None);
            }
            let mut out = Subtitle { start: s.start_display_time as f64 / 1000.0, end: None, items: vec![] };
            if s.end_display_time != 0 && s.end_display_time != u32::MAX {
                out.end = Some(s.end_display_time as f64 / 1000.0);
            }
            let rects = if s.rects.is_null() { &[] } else { std::slice::from_raw_parts(s.rects, s.num_rects as usize) };
            for r in rects.iter().map(|r| &**r) {
                match r.type_ {
                    sys::AVSubtitleType::SUBTITLE_ASS => out.items.push(SubItem::Ass(cstr(r.ass))),
                    sys::AVSubtitleType::SUBTITLE_TEXT => out.items.push(SubItem::Ass(format!("0,0,Default,,0,0,0,,{}", cstr(r.text).replace('\n', "\\N")))),
                    sys::AVSubtitleType::SUBTITLE_BITMAP if r.w > 0 && r.h > 0 && !r.data[0].is_null() && !r.data[1].is_null() => {
                        let (w, h, st) = (r.w as usize, r.h as usize, r.linesize[0] as usize);
                        let pal = std::slice::from_raw_parts(r.data[1] as *const u32, 256);
                        let mut rgba = Vec::with_capacity(w * h * 4);
                        for y in 0..h {
                            for i in std::slice::from_raw_parts(r.data[0].add(y * st), w) {
                                let c = pal[*i as usize];
                                let a = c >> 24;
                                // Premultiplied, as the renderer expects.
                                let m = |v: u32| ((v & 255) * a / 255) as u8;
                                rgba.extend([m(c >> 16), m(c >> 8), m(c), a as u8]);
                            }
                        }
                        out.items.push(SubItem::Bitmap { x: r.x, y: r.y, w, h, rgba });
                    }
                    _ => {}
                }
            }
            sys::avsubtitle_free(&mut s);
            Ok(Some(out))
        }
    }
    /// The ASS script header describing styles, for text subtitles.
    pub fn subtitle_header(&self) -> String {
        let r = self.raw();
        if r.subtitle_header.is_null() || r.subtitle_header_size <= 0 {
            return String::new();
        }
        let b = unsafe { std::slice::from_raw_parts(r.subtitle_header, r.subtitle_header_size as usize) };
        String::from_utf8_lossy(b).trim_end_matches('\0').to_string()
    }
    /// A decoder that is not tied to a stream, e.g. for closed captions carried in the picture.
    pub fn bare(id: AVCodecID, options: &[(&str, &str)]) -> Result<Decoder> {
        unsafe {
            let codec = sys::avcodec_find_decoder(id);
            if codec.is_null() {
                return Err(Error(sys::AVERROR(libc::ENOSYS)));
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            let d = Decoder { ctx, hw: None, hw_name: None };
            (*ctx).pkt_timebase = AVRational { num: 1, den: 1000 };
            let mut o = Dict::new();
            for (k, v) in options {
                o.set(k, v);
            }
            check(sys::avcodec_open2(ctx, codec, o.as_mut()))?;
            Ok(d)
        }
    }
    /// True once the hardware path turned out to be unusable for this stream.
    pub fn hw_failed(&self) -> bool {
        self.hw.as_ref().is_some_and(|h| h.failed.load(Ordering::Relaxed))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { sys::avcodec_free_context(&mut self.ctx) }
    }
}

pub enum SubItem {
    /// An event line without its timing: `ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text`.
    Ass(String),
    Bitmap { x: i32, y: i32, w: usize, h: usize, rgba: Vec<u8> },
}
/// Decoded subtitle; times are relative to the packet.
pub struct Subtitle {
    pub start: f64,
    /// `None`: until the next one replaces it.
    pub end: Option<f64>,
    pub items: Vec<SubItem>,
}

// ---------------------------------------------------------------- audio resampling

#[derive(Clone, PartialEq, Debug)]
pub struct AudioSpec {
    pub rate: i32,
    pub channels: usize,
    pub fmt: AVSampleFormat,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MixOptions {
    /// Gain of the centre channel when folding surround to fewer speakers, in dB.
    pub center_db: f32,
    pub surround_db: f32,
    pub lfe_db: f32,
    /// Scale the mix so that it can never exceed full scale (quieter).
    pub normalize: bool,
}
impl Default for MixOptions {
    fn default() -> Self {
        Self { center_db: -3.0, surround_db: -3.0, lfe_db: -120.0, normalize: false }
    }
}

/// Converts decoded audio to interleaved `f32` at another rate and layout.
pub struct Resampler {
    ctx: *mut sys::SwrContext,
    pub in_rate: i32,
    pub out_rate: i32,
    pub out_channels: usize,
    passthrough: bool,
}
unsafe impl Send for Resampler {}

impl Resampler {
    pub fn new(
        in_layout: &sys::AVChannelLayout,
        in_fmt: AVSampleFormat,
        in_rate: i32,
        out_rate: i32,
        out_channels: usize,
        mix: MixOptions,
    ) -> Result<Self> {
        Self::for_speakers(in_layout, in_fmt, in_rate, out_rate, out_channels, 0, mix)
    }

    /// For a device that has said which speakers its channels are, or 0.
    pub fn for_speakers(in_layout: &sys::AVChannelLayout, in_fmt: AVSampleFormat, in_rate: i32, out_rate: i32, out_channels: usize, speakers: u32, mix: MixOptions) -> Result<Self> {
        unsafe {
            let il = Layout::copy_of(in_layout);
            let ol = if speakers != 0 {
                Layout::of_speakers(speakers)
            } else if il.0.nb_channels as usize == out_channels {
                Layout::copy_of(&il.0)
            } else {
                Layout::default_for(out_channels)
            };
            // Channels without speakers of their own, or that no speaker is there for, go through in order.
            let ol = if il.0.nb_channels as usize == out_channels && self::speakers(&il.0) == 0 { Layout::copy_of(&il.0) } else { ol };
            let mut ctx = ptr::null_mut();
            let flt = AVSampleFormat::AV_SAMPLE_FMT_FLT;
            check(sys::swr_alloc_set_opts2(&mut ctx, &ol.0, flt, out_rate, &il.0, in_fmt, in_rate, 0, ptr::null_mut()))?;
            let same = sys::av_channel_layout_compare(&il.0, &ol.0) == 0;
            let mut r = Resampler { ctx, in_rate, out_rate, out_channels, passthrough: in_rate == out_rate && same };
            let set = |k: &CStr, v: String| sys::av_opt_set(ctx as *mut c_void, k.as_ptr(), c(&v).as_ptr(), 0);
            let lin = |db: f32| if db <= -100.0 { 0.0 } else { 10f64.powf(db as f64 / 20.0) };
            const LEFT_RIGHT: u32 = 3;
            const CENTER: u32 = 4;
            if self::speakers(&il.0) == CENTER && self::speakers(&ol.0) & (LEFT_RIGHT | CENTER) == LEFT_RIGHT {
                // One voice for both sides: the very same samples, not 3 dB less as FFmpeg would have it.
                let mut m = vec![0f64; out_channels];
                m[..2].fill(1.0);
                check(sys::swr_set_matrix(ctx, m.as_ptr(), 1))?;
            } else if !same {
                set(c"center_mix_level", lin(mix.center_db).to_string());
                set(c"surround_mix_level", lin(mix.surround_db).to_string());
                set(c"lfe_mix_level", lin(mix.lfe_db).to_string());
                // Float output is not normalised by default; the limiter catches rare peaks.
                set(c"rematrix_maxval", if mix.normalize { "1.0" } else { "1000.0" }.into());
            }
            if in_rate != out_rate {
                // A long, steep filter: flat to 20 kHz with stop-band and distortion below 24-bit noise.
                set(c"filter_size", "128".into());
                set(c"phase_shift", "12".into());
                set(c"linear_interp", "1".into());
                set(c"exact_rational", "1".into());
                set(c"filter_type", "kaiser".into());
                set(c"kaiser_beta", "13".into());
                set(c"cutoff", "0.955".into());
                set(c"internal_sample_fmt", "dblp".into());
            }
            if let Err(e) = check(sys::swr_init(ctx)) {
                sys::swr_free(&mut r.ctx);
                return Err(e);
            }
            Ok(r)
        }
    }

    /// Converts one frame (or drains with `None`), appending interleaved samples to `out`.
    pub fn convert(&mut self, f: Option<&Frame>, out: &mut Vec<f32>) -> Result<usize> {
        unsafe {
            let (data, n) = match f {
                Some(f) => (f.raw().extended_data as *mut *const u8, f.raw().nb_samples),
                None => (ptr::null_mut(), 0),
            };
            let cap = sys::swr_get_out_samples(self.ctx, n).max(0) as usize + 32;
            let start = out.len();
            out.resize(start + cap * self.out_channels, 0.0);
            let mut dst = out.as_mut_ptr().add(start) as *mut u8;
            let got = sys::swr_convert(self.ctx, &mut dst as *mut *mut u8 as _, cap as c_int, data as _, n);
            out.truncate(start + got.max(0) as usize * self.out_channels);
            check(got).map(|n| n as usize)
        }
    }
    /// Seconds of audio still inside the filter.
    pub fn delay(&self) -> f64 {
        unsafe { sys::swr_get_delay(self.ctx, 1_000_000) as f64 / 1e6 }
    }
    pub fn is_passthrough(&self) -> bool {
        self.passthrough
    }
}
impl Drop for Resampler {
    fn drop(&mut self) {
        unsafe { sys::swr_free(&mut self.ctx) }
    }
}

// ---------------------------------------------------------------- picture scaling

/// The formats that mean "full range" by their name alone.
pub fn is_yuvj(f: AVPixelFormat) -> bool {
    use AVPixelFormat::*;
    matches!(f, AV_PIX_FMT_YUVJ420P | AV_PIX_FMT_YUVJ422P | AV_PIX_FMT_YUVJ444P | AV_PIX_FMT_YUVJ440P | AV_PIX_FMT_YUVJ411P)
}

fn is_rgb(f: AVPixelFormat) -> bool {
    pix_desc(f).is_some_and(|d| d.flags & (sys::AV_PIX_FMT_FLAG_RGB | sys::AV_PIX_FMT_FLAG_PAL) as u64 != 0)
}

/// True if black is 0 rather than 16.
pub fn full_range(f: &Frame) -> bool {
    use sys::AVColorRange::*;
    let r = f.raw().color_range;
    is_yuvj(f.pix_fmt()) || r == AVCOL_RANGE_JPEG || (is_rgb(f.pix_fmt()) && r != AVCOL_RANGE_MPEG)
}

#[derive(Default)]
pub struct Scaler {
    ctx: usize,
}

impl Scaler {
    /// Converts `src` to `fmt` at `w`×`h`, keeping the source's colour matrix and range.
    pub fn convert(&mut self, src: &Frame, fmt: AVPixelFormat, w: i32, h: i32, flags: c_int) -> Result<Frame> {
        self.convert_to(src, fmt, w, h, flags, None)
    }

    /// The same, with a colour matrix of its own for the result.
    pub fn convert_to(&mut self, src: &Frame, fmt: AVPixelFormat, w: i32, h: i32, flags: c_int, matrix: Option<sys::AVColorSpace>) -> Result<Frame> {
        unsafe {
            let s = src.raw();
            let ctx = sys::sws_getCachedContext(
                self.ctx as *mut sys::SwsContext,
                s.width,
                s.height,
                src.pix_fmt(),
                w,
                h,
                fmt,
                flags,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            self.ctx = ctx as usize;
            if ctx.is_null() {
                return Err(Error(sys::AVERROR(libc::EINVAL)));
            }
            let mut out = Frame::video(fmt, w, h)?;
            check(sys::av_frame_copy_props(out.as_ptr(), src.as_ptr()))?;
            let (from_rgb, to_rgb) = (is_rgb(src.pix_fmt()), is_rgb(fmt));
            let full = full_range(src);
            let to_full = to_rgb || is_yuvj(fmt) || (full && !from_rgb);
            use sys::AVColorSpace as S;
            let coef = |m: S| {
                sys::sws_getCoefficients(match m {
                    S::AVCOL_SPC_BT709 => 1,
                    S::AVCOL_SPC_BT2020_NCL | S::AVCOL_SPC_BT2020_CL => 9,
                    _ => 5,
                })
            };
            let from = match s.colorspace {
                S::AVCOL_SPC_UNSPECIFIED | S::AVCOL_SPC_RGB if s.height > 576 => S::AVCOL_SPC_BT709,
                S::AVCOL_SPC_UNSPECIFIED | S::AVCOL_SPC_RGB => S::AVCOL_SPC_SMPTE170M,
                m => m,
            };
            let to = matrix.unwrap_or(from);
            sys::sws_setColorspaceDetails(ctx, coef(from), full as c_int, coef(to), to_full as c_int, 0, 1 << 16, 1 << 16);
            let o = out.raw_mut();
            if to_full {
                o.color_range = sys::AVColorRange::AVCOL_RANGE_JPEG;
            } else if from_rgb {
                o.color_range = sys::AVColorRange::AVCOL_RANGE_MPEG;
            }
            if to_rgb {
                o.colorspace = S::AVCOL_SPC_RGB;
            } else if from_rgb || matrix.is_some() {
                o.colorspace = to;
            }
            out.raw_mut().width = w;
            out.raw_mut().height = h;
            check(sys::sws_scale(
                ctx,
                s.data.as_ptr() as *const *const u8,
                s.linesize.as_ptr(),
                0,
                s.height,
                out.raw().data.as_ptr() as *const *mut u8,
                out.raw().linesize.as_ptr(),
            ))?;
            Ok(out)
        }
    }

    /// Convenience: tightly packed RGBA pixels.
    pub fn rgba(&mut self, src: &Frame, w: i32, h: i32) -> Result<Vec<u8>> {
        let f = self.convert(src, AVPixelFormat::AV_PIX_FMT_RGBA, w, h, SWS_BICUBIC | SWS_ACCURATE_RND | SWS_FULL_CHR_H_INT)?;
        let (data, stride) = f.plane(0, h as usize).ok_or(Error(sys::AVERROR(libc::EINVAL)))?;
        let row = w as usize * 4;
        let mut out = Vec::with_capacity(row * h as usize);
        for y in 0..h as usize {
            out.extend_from_slice(&data[y * stride..y * stride + row]);
        }
        Ok(out)
    }
}
impl Drop for Scaler {
    fn drop(&mut self) {
        unsafe { sys::sws_freeContext(self.ctx as *mut sys::SwsContext) }
    }
}

// ---------------------------------------------------------------- filters

/// A one-input, one-output libavfilter video chain.
pub struct VideoFilter {
    graph: *mut sys::AVFilterGraph,
    src: *mut sys::AVFilterContext,
    sink: *mut sys::AVFilterContext,
    pub key: (i32, i32, i32, String),
    in_tb: AVRational,
}
unsafe impl Send for VideoFilter {}

impl VideoFilter {
    pub fn key_for(f: &Frame, chain: &str) -> (i32, i32, i32, String) {
        (f.width(), f.height(), f.raw().format, chain.to_owned())
    }

    pub fn new(f: &Frame, tb: AVRational, chain: &str) -> Result<Self> {
        unsafe {
            let graph = sys::avfilter_graph_alloc();
            if graph.is_null() {
                return Err(no_mem());
            }
            let mut me = VideoFilter { graph, src: ptr::null_mut(), sink: ptr::null_mut(), key: Self::key_for(f, chain), in_tb: tb };
            (*graph).nb_threads = 0;
            let r = f.raw();
            let sar = r.sample_aspect_ratio;
            let mut args = format!(
                "video_size={}x{}:pix_fmt={}:time_base={}/{}:pixel_aspect={}/{}",
                r.width,
                r.height,
                r.format,
                tb.num,
                tb.den,
                sar.num.max(0),
                sar.den.max(1)
            );
            if sys::avfilter_version() >> 16 >= 10 {
                args += &format!(":colorspace={}:range={}", r.colorspace as c_int, r.color_range as c_int);
            }
            let bsrc = sys::avfilter_get_by_name(c"buffer".as_ptr());
            let bsink = sys::avfilter_get_by_name(c"buffersink".as_ptr());
            check(sys::avfilter_graph_create_filter(&mut me.src, bsrc, c"in".as_ptr(), c(&args).as_ptr(), ptr::null_mut(), graph))?;
            check(sys::avfilter_graph_create_filter(&mut me.sink, bsink, c"out".as_ptr(), ptr::null(), ptr::null_mut(), graph))?;
            let mut outputs = sys::avfilter_inout_alloc();
            let mut inputs = sys::avfilter_inout_alloc();
            (*outputs).name = sys::av_strdup(c"in".as_ptr());
            (*outputs).filter_ctx = me.src;
            (*outputs).pad_idx = 0;
            (*outputs).next = ptr::null_mut();
            (*inputs).name = sys::av_strdup(c"out".as_ptr());
            (*inputs).filter_ctx = me.sink;
            (*inputs).pad_idx = 0;
            (*inputs).next = ptr::null_mut();
            let r = sys::avfilter_graph_parse_ptr(graph, c(chain).as_ptr(), &mut inputs, &mut outputs, ptr::null_mut());
            sys::avfilter_inout_free(&mut inputs);
            sys::avfilter_inout_free(&mut outputs);
            check(r)?;
            check(sys::avfilter_graph_config(graph, ptr::null_mut()))?;
            Ok(me)
        }
    }
    pub fn push(&mut self, f: Option<&Frame>) -> Result<()> {
        const KEEP_REF: c_int = 8;
        check(unsafe { sys::av_buffersrc_add_frame_flags(self.src, f.map_or(ptr::null_mut(), |f| f.as_ptr()), KEEP_REF) }).map(|_| ())
    }
    /// Returns the next filtered frame with its time in seconds, if one is ready.
    pub fn pull(&mut self) -> Option<(Frame, Option<f64>)> {
        let f = Frame::new();
        let r = unsafe { sys::av_buffersink_get_frame(self.sink, f.as_ptr()) };
        if r < 0 {
            return None;
        }
        let tb = unsafe { sys::av_buffersink_get_time_base(self.sink) };
        let t = ts_secs(f.raw().pts, if tb.den == 0 { self.in_tb } else { tb });
        Some((f, t))
    }
}
impl Drop for VideoFilter {
    fn drop(&mut self) {
        unsafe { sys::avfilter_graph_free(&mut self.graph) }
    }
}

pub fn is_hw_format(f: AVPixelFormat) -> bool {
    pix_desc(f).is_some_and(|d| d.flags & sys::AV_PIX_FMT_FLAG_HWACCEL as u64 != 0)
}

/// Cameras and sound inputs: address, name, and whether it has a picture.
pub fn capture_devices() -> Vec<(String, String, bool)> {
    init();
    let mut out = vec![];
    for (fmt, only_video) in [("v4l2", true), ("dshow", false), ("pulse", false), ("alsa", false), ("avfoundation", false)] {
        let f = unsafe { sys::av_find_input_format(c(fmt).as_ptr()) };
        if f.is_null() {
            continue;
        }
        if fmt == "avfoundation" {
            // It cannot be asked for a list, but knows its default devices.
            out.push(("capture://avfoundation/default:default".into(), "Camera and microphone".into(), true));
            out.push(("capture://avfoundation/none:default".into(), "Microphone".into(), false));
            continue;
        }
        unsafe {
            let mut l = ptr::null_mut();
            if sys::avdevice_list_input_sources(f, ptr::null(), ptr::null_mut(), &mut l) >= 0 && !l.is_null() {
                for i in 0..(*l).nb_devices.max(0) as usize {
                    let d = &**(*l).devices.add(i);
                    let (id, name) = (cstr(d.device_name), cstr(d.device_description));
                    let kinds: Vec<AVMediaType> = (0..d.nb_media_types.max(0) as usize).map(|k| *d.media_types.add(k)).collect();
                    let video = only_video || kinds.contains(&AVMediaType::AVMEDIA_TYPE_VIDEO);
                    let dev = match (fmt, video) {
                        ("dshow", true) => format!("video={id}"),
                        ("dshow", false) => format!("audio={id}"),
                        _ => id.clone(),
                    };
                    out.push((format!("capture://{fmt}/{dev}"), if name.is_empty() { id } else { name }, video));
                }
            }
            sys::avdevice_free_list_devices(&mut l);
        }
        // PulseAudio and ALSA list the same microphones.
        if fmt == "pulse" && out.iter().any(|d| d.0.starts_with("capture://pulse")) {
            break;
        }
    }
    out
}

pub fn has_filter(name: &str) -> bool {
    unsafe { !sys::avfilter_get_by_name(c(name).as_ptr()).is_null() }
}
pub fn has_input_format(name: &str) -> bool {
    init();
    unsafe { !sys::av_find_input_format(c(name).as_ptr()).is_null() }
}
pub fn has_encoder(name: &str) -> bool {
    unsafe { !sys::avcodec_find_encoder_by_name(c(name).as_ptr()).is_null() }
}

pub fn codec_names(id: AVCodecID) -> (String, String) {
    unsafe {
        let d = sys::avcodec_descriptor_get(id);
        if d.is_null() { (cstr(sys::avcodec_get_name(id)), String::new()) } else { (cstr((*d).name), cstr((*d).long_name)) }
    }
}

// ---------------------------------------------------------------- still images

/// Encodes a frame as PNG or JPEG.
pub fn encode_image(src: &Frame, format: ImageFormat, quality: u8) -> Result<Vec<u8>> {
    let (name, fmt) = match format {
        ImageFormat::Png => ("png", AVPixelFormat::AV_PIX_FMT_RGB24),
        ImageFormat::Jpeg => ("mjpeg", AVPixelFormat::AV_PIX_FMT_YUVJ444P),
    };
    unsafe {
        let codec = sys::avcodec_find_encoder_by_name(c(name).as_ptr());
        if codec.is_null() {
            return Err(Error(sys::AVERROR(libc::ENOSYS)));
        }
        // JPEG files know only one matrix.
        let mut pic = Scaler::default().convert_to(src, fmt, src.width(), src.height(), SWS_BICUBIC | SWS_ACCURATE_RND | SWS_FULL_CHR_H_INT, Some(sys::AVColorSpace::AVCOL_SPC_SMPTE170M))?;
        let mut ctx = sys::avcodec_alloc_context3(codec);
        (*ctx).width = src.width();
        (*ctx).height = src.height();
        (*ctx).pix_fmt = fmt;
        (*ctx).color_range = pic.raw().color_range;
        (*ctx).time_base = AVRational { num: 1, den: 25 };
        if let ImageFormat::Jpeg = format {
            let q = 1 + (31 * (100 - quality.min(100) as i32)) / 100;
            (*ctx).flags |= sys::AV_CODEC_FLAG_QSCALE as c_int;
            (*ctx).global_quality = q * 118;
            pic.raw_mut().quality = q * 118;
        }
        let run = || -> Result<Vec<u8>> {
            check(sys::avcodec_open2(ctx, codec, ptr::null_mut()))?;
            pic.raw_mut().pts = 0;
            check(sys::avcodec_send_frame(ctx, pic.as_ptr()))?;
            check(sys::avcodec_send_frame(ctx, ptr::null()))?;
            let pkt = Packet::new();
            check(sys::avcodec_receive_packet(ctx, pkt.as_ptr()))?;
            Ok(pkt.data().to_vec())
        };
        let mut run = run;
        let r = run();
        sys::avcodec_free_context(&mut ctx);
        r
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageFormat {
    Png,
    Jpeg,
}

/// Wraps tightly packed RGBA pixels in a frame.
pub fn frame_from_rgba(px: &[u8], w: usize, h: usize) -> Result<Frame> {
    let mut f = Frame::video(AVPixelFormat::AV_PIX_FMT_RGBA, w as i32, h as i32)?;
    f.raw_mut().color_range = sys::AVColorRange::AVCOL_RANGE_JPEG;
    f.raw_mut().colorspace = sys::AVColorSpace::AVCOL_SPC_RGB;
    let (dst, stride) = f.plane_mut(0, h).ok_or(no_mem())?;
    for y in 0..h {
        dst[y * stride..y * stride + w * 4].copy_from_slice(&px[y * w * 4..(y + 1) * w * 4]);
    }
    Ok(f)
}

/// Decodes the first picture of an image file held in memory (cover art, cached thumbnails).
pub fn decode_image(data: &[u8]) -> Result<Frame> {
    init();
    let id = match data {
        [0x89, b'P', b'N', b'G', ..] => AVCodecID::AV_CODEC_ID_PNG,
        [0xFF, 0xD8, ..] => AVCodecID::AV_CODEC_ID_MJPEG,
        [b'G', b'I', b'F', ..] => AVCodecID::AV_CODEC_ID_GIF,
        [b'B', b'M', ..] => AVCodecID::AV_CODEC_ID_BMP,
        [b'R', b'I', b'F', b'F', ..] => AVCodecID::AV_CODEC_ID_WEBP,
        _ => return Err(Error(sys::AVERROR(libc::EINVAL))),
    };
    unsafe {
        let codec = sys::avcodec_find_decoder(id);
        let ctx = sys::avcodec_alloc_context3(codec);
        if ctx.is_null() {
            return Err(no_mem());
        }
        let mut d = Decoder { ctx, hw: None, hw_name: None };
        (*ctx).thread_count = 1;
        check(sys::avcodec_open2(ctx, codec, ptr::null_mut()))?;
        d.send(Some(&Packet::from_data(data)?))?;
        let _ = d.send(None);
        d.receive()
    }
}

pub fn has_protocol(name: &str) -> bool {
    let u = c(&format!("{name}:"));
    let p = cstr(unsafe { sys::avio_find_protocol_name(u.as_ptr()) });
    p == name
}

// ---------------------------------------------------------------- output files

pub struct Muxer {
    ctx: *mut sys::AVFormatContext,
    started: bool,
    int: Arc<Interrupt>,
}
unsafe impl Send for Muxer {}

impl Muxer {
    pub fn create(url: &str, format: Option<&str>, int: Arc<Interrupt>) -> Result<Muxer> {
        init();
        unsafe {
            let mut ctx = ptr::null_mut();
            let f = format.map(c);
            check(sys::avformat_alloc_output_context2(&mut ctx, ptr::null_mut(), f.as_ref().map_or(ptr::null(), |f| f.as_ptr()), c(url).as_ptr()))?;
            (*ctx).interrupt_callback = sys::AVIOInterruptCB { callback: Some(interrupt_cb), opaque: Arc::as_ptr(&int) as *mut c_void };
            Ok(Muxer { ctx, started: false, int })
        }
    }
    pub fn raw(&self) -> &sys::AVFormatContext {
        unsafe { &*self.ctx }
    }
    pub fn format_name(&self) -> String {
        unsafe { cstr((*self.raw().oformat).name) }
    }
    pub fn wants_global_header(&self) -> bool {
        unsafe { (*self.raw().oformat).flags & sys::AVFMT_GLOBALHEADER != 0 }
    }
    pub fn accepts(&self, id: AVCodecID) -> bool {
        unsafe { sys::avformat_query_codec(self.raw().oformat, id, 0) != 0 }
    }
    fn new_stream(&mut self) -> Result<*mut sys::AVStream> {
        let st = unsafe { sys::avformat_new_stream(self.ctx, ptr::null()) };
        if st.is_null() { Err(no_mem()) } else { Ok(st) }
    }
    /// Adds a stream whose packets are copied unchanged.
    pub fn add_copy(&mut self, from: &sys::AVStream) -> Result<usize> {
        let st = self.new_stream()?;
        unsafe {
            check(sys::avcodec_parameters_copy((*st).codecpar, from.codecpar))?;
            (*(*st).codecpar).codec_tag = 0;
            (*st).time_base = from.time_base;
            (*st).sample_aspect_ratio = from.sample_aspect_ratio;
            (*st).avg_frame_rate = from.avg_frame_rate;
            (*st).disposition = from.disposition;
            sys::av_dict_copy(&mut (*st).metadata, from.metadata, 0);
            Ok((*st).index as usize)
        }
    }
    pub fn add_encoder(&mut self, e: &Encoder, meta: &[(String, String)]) -> Result<usize> {
        let st = self.new_stream()?;
        unsafe {
            check(sys::avcodec_parameters_from_context((*st).codecpar, e.ctx))?;
            (*st).time_base = (*e.ctx).time_base;
            (*st).avg_frame_rate = (*e.ctx).framerate;
            (*st).sample_aspect_ratio = (*e.ctx).sample_aspect_ratio;
            if let Some((f, w, h)) = &e.cut {
                check(sys::avcodec_parameters_copy((*st).codecpar, (*f.ctx).par_out))?;
                ((*(*st).codecpar).width, (*(*st).codecpar).height) = (*w, *h);
            }
            for (k, v) in meta {
                sys::av_dict_set(&mut (*st).metadata, c(k).as_ptr(), c(v).as_ptr(), 0);
            }
            Ok((*st).index as usize)
        }
    }
    /// Start, end and title of each chapter.
    pub fn set_chapters(&mut self, list: &[(f64, f64, String)]) {
        for (i, (a, b, title)) in list.iter().enumerate() {
            unsafe {
                let ch = sys::av_mallocz(size_of::<sys::AVChapter>()) as *mut sys::AVChapter;
                if ch.is_null() {
                    return;
                }
                (*ch).id = i as _;
                (*ch).time_base = AVRational { num: 1, den: 1000 };
                (*ch).start = (a * 1000.0).round() as i64;
                (*ch).end = (b.max(*a) * 1000.0).round() as i64;
                sys::av_dict_set(&mut (*ch).metadata, c"title".as_ptr(), c(title).as_ptr(), 0);
                let x = &mut *self.ctx;
                let mut n = x.nb_chapters as c_int;
                sys::av_dynarray_add(&mut x.chapters as *mut _ as *mut c_void, &mut n, ch as *mut c_void);
                x.nb_chapters = n as _;
            }
        }
    }
    pub fn set_metadata(&mut self, meta: &[(String, String)]) {
        for (k, v) in meta {
            unsafe { sys::av_dict_set(&mut (*self.ctx).metadata, c(k).as_ptr(), c(v).as_ptr(), 0) };
        }
    }
    pub fn start(&mut self, options: &[(String, String)]) -> Result<()> {
        unsafe {
            let mut d = Dict::from(options);
            if (*self.raw().oformat).flags & sys::AVFMT_NOFILE == 0 {
                let url = self.raw().url;
                let cb = (*self.ctx).interrupt_callback;
                check(sys::avio_open2(&mut (*self.ctx).pb, url, sys::AVIO_FLAG_WRITE, &cb, d.as_mut()))?;
            }
            check(sys::avformat_write_header(self.ctx, d.as_mut()))?;
            self.started = true;
            Ok(())
        }
    }
    /// Writes a packet whose timestamps are in `tb`.
    pub fn write(&mut self, mut p: Packet, stream: usize, tb: AVRational) -> Result<()> {
        unsafe {
            let st = *self.raw().streams.add(stream);
            sys::av_packet_rescale_ts(p.as_ptr(), tb, (*st).time_base);
            p.raw_mut().stream_index = stream as c_int;
            p.raw_mut().pos = -1;
            check(sys::av_interleaved_write_frame(self.ctx, p.as_ptr())).map(|_| ())
        }
    }
    pub fn finish(mut self) -> Result<()> {
        self.close()
    }
    fn close(&mut self) -> Result<()> {
        let mut r = Ok(());
        unsafe {
            if std::mem::take(&mut self.started) {
                // The trailer must be written even when the job was cancelled.
                self.int.abort.store(false, Ordering::Relaxed);
                self.int.arm(Some(Duration::from_secs(10)));
                r = check(sys::av_write_trailer(self.ctx)).map(|_| ());
            }
            if !self.raw().pb.is_null() && (*self.raw().oformat).flags & sys::AVFMT_NOFILE == 0 {
                let r2 = check(sys::avio_closep(&mut (*self.ctx).pb)).map(|_| ());
                r = r.and(r2);
            }
        }
        r
    }
}
impl Drop for Muxer {
    fn drop(&mut self) {
        let _ = self.close();
        unsafe { sys::avformat_free_context(self.ctx) }
    }
}

/// Changes coded data on its way, such as a note in its headers.
struct BitFilter {
    ctx: *mut sys::AVBSFContext,
}
impl BitFilter {
    fn new(what: &str, e: &Encoder) -> Result<BitFilter> {
        unsafe {
            let mut f = BitFilter { ctx: ptr::null_mut() };
            check(sys::av_bsf_list_parse_str(c(what).as_ptr(), &mut f.ctx))?;
            check(sys::avcodec_parameters_from_context((*f.ctx).par_in, e.ctx))?;
            (*f.ctx).time_base_in = (*e.ctx).time_base;
            check(sys::av_bsf_init(f.ctx))?;
            Ok(f)
        }
    }
    fn apply(&mut self, p: Packet) -> Result<Packet> {
        unsafe {
            check(sys::av_bsf_send_packet(self.ctx, p.as_ptr()))?;
            check(sys::av_bsf_receive_packet(self.ctx, p.as_ptr()))?;
        }
        Ok(p)
    }
}
impl Drop for BitFilter {
    fn drop(&mut self) {
        unsafe { sys::av_bsf_free(&mut self.ctx) }
    }
}

pub struct Encoder {
    pub ctx: *mut sys::AVCodecContext,
    /// Says in the headers that only this much of the picture is to be shown.
    cut: Option<(BitFilter, c_int, c_int)>,
}
unsafe impl Send for Encoder {}

impl Encoder {
    /// Allocates an encoder; `setup` fills in size, format and rate before it is opened.
    pub fn open(name: &str, options: &[(String, String)], global_header: bool, setup: impl FnOnce(&mut sys::AVCodecContext)) -> Result<Encoder> {
        unsafe {
            let codec = sys::avcodec_find_encoder_by_name(c(name).as_ptr());
            if codec.is_null() {
                return Err(Error(sys::AVERROR(libc::ENOSYS)));
            }
            let e = Encoder { ctx: sys::avcodec_alloc_context3(codec), cut: None };
            if e.ctx.is_null() {
                return Err(no_mem());
            }
            setup(&mut *e.ctx);
            if global_header {
                (*e.ctx).flags |= sys::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
            }
            (*e.ctx).strict_std_compliance = -2;
            let mut d = Dict::from(options);
            check(sys::avcodec_open2(e.ctx, codec, d.as_mut()))?;
            Ok(e)
        }
    }
    pub fn raw(&self) -> &sys::AVCodecContext {
        unsafe { &*self.ctx }
    }
    pub fn send(&mut self, f: Option<&Frame>) -> Result<()> {
        check(unsafe { sys::avcodec_send_frame(self.ctx, f.map_or(ptr::null(), |f| f.as_ptr())) }).map(|_| ())
    }
    pub fn receive(&mut self) -> Result<Packet> {
        let p = Packet::new();
        check(unsafe { sys::avcodec_receive_packet(self.ctx, p.as_ptr()) })?;
        match &mut self.cut {
            Some((f, ..)) => f.apply(p),
            None => Ok(p),
        }
    }
    /// Shows only the first `w` columns and `h` lines of an H.265 picture.
    pub fn cut_to(&mut self, w: c_int, h: c_int) -> Result<()> {
        let (dx, dy) = (self.raw().width - w, self.raw().height - h);
        self.cut = Some((BitFilter::new(&format!("hevc_metadata=crop_right={dx}:crop_bottom={dy}"), self)?, w, h));
        Ok(())
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { sys::avcodec_free_context(&mut self.ctx) }
    }
}

/// What an encoder accepts; empty means anything.
#[cfg(ffmpeg_7_1)]
mod accepted {
    use super::*;
    use sys::AVCodecConfig as C;
    fn list<T: Copy>(name: &str, what: C) -> Vec<T> {
        unsafe {
            let codec = sys::avcodec_find_encoder_by_name(c(name).as_ptr());
            let mut p = ptr::null();
            let mut n = 0;
            if codec.is_null() || sys::avcodec_get_supported_config(ptr::null(), codec, what, 0, &mut p, &mut n) < 0 || p.is_null() {
                return vec![];
            }
            std::slice::from_raw_parts(p as *const T, n.max(0) as usize).to_vec()
        }
    }
    pub fn encoder_pix_fmts(name: &str) -> Vec<AVPixelFormat> {
        list(name, C::AV_CODEC_CONFIG_PIX_FORMAT)
    }
    pub fn encoder_sample_fmts(name: &str) -> Vec<AVSampleFormat> {
        list(name, C::AV_CODEC_CONFIG_SAMPLE_FORMAT)
    }
    pub fn encoder_rates(name: &str) -> Vec<c_int> {
        list(name, C::AV_CODEC_CONFIG_SAMPLE_RATE)
    }
}
#[cfg(not(ffmpeg_7_1))]
mod accepted {
    use super::*;
    fn list<T: Copy + PartialEq>(name: &str, get: impl Fn(&sys::AVCodec) -> *const T, end: T) -> Vec<T> {
        let mut out = vec![];
        unsafe {
            let Some(codec) = sys::avcodec_find_encoder_by_name(c(name).as_ptr()).as_ref() else { return out };
            let mut p = get(codec);
            while !p.is_null() && *p != end {
                out.push(*p);
                p = p.add(1);
            }
        }
        out
    }
    pub fn encoder_pix_fmts(name: &str) -> Vec<AVPixelFormat> {
        list(name, |c| c.pix_fmts, AVPixelFormat::AV_PIX_FMT_NONE)
    }
    pub fn encoder_sample_fmts(name: &str) -> Vec<AVSampleFormat> {
        list(name, |c| c.sample_fmts, AVSampleFormat::AV_SAMPLE_FMT_NONE)
    }
    pub fn encoder_rates(name: &str) -> Vec<c_int> {
        list(name, |c| c.supported_samplerates, 0)
    }
}
pub use accepted::*;

// ---------------------------------------------------------------- sound for a receiver

/// Compressed sound that receivers decode themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coded {
    Ac3,
    Dts,
    Eac3,
    TrueHd,
    DtsHd,
}

impl Coded {
    /// What a stream can be sent as. Only HDMI has room for everything.
    pub fn of(par: &sys::AVCodecParameters, hdmi: bool) -> Option<Coded> {
        use AVCodecID as C;
        // What comes after the plain kinds of DTS in the list of profiles.
        const DTS_HD_HRA: c_int = 50;
        match par.codec_id {
            C::AV_CODEC_ID_AC3 => Some(Coded::Ac3),
            C::AV_CODEC_ID_DTS if hdmi && par.profile >= DTS_HD_HRA => Some(Coded::DtsHd),
            C::AV_CODEC_ID_DTS => Some(Coded::Dts),
            C::AV_CODEC_ID_EAC3 if hdmi => Some(Coded::Eac3),
            C::AV_CODEC_ID_TRUEHD if hdmi => Some(Coded::TrueHd),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Coded::Ac3 => "Dolby Digital",
            Coded::Dts => "DTS",
            Coded::Eac3 => "Dolby Digital Plus",
            Coded::TrueHd => "Dolby TrueHD",
            Coded::DtsHd => "DTS-HD",
        }
    }
}

/// Wraps packets of compressed sound so that they travel like 16-bit samples (IEC 61937).
pub struct Bursts {
    pub coded: Coded,
    /// Of the samples they travel as.
    pub rate: u32,
    pub channels: usize,
    pub source_rate: u32,
    pub source_channels: usize,
    ctx: *mut sys::AVFormatContext,
}
unsafe impl Send for Bursts {}

impl Bursts {
    pub fn open(st: &sys::AVStream, hdmi: bool) -> Result<Bursts> {
        init();
        let par = unsafe { &*st.codecpar };
        let coded = Coded::of(par, hdmi).ok_or(Error(sys::AVERROR(libc::EINVAL)))?;
        let source_rate = par.sample_rate.max(0) as u32;
        let (rate, channels) = match coded {
            Coded::Ac3 | Coded::Dts => (source_rate, 2),
            Coded::Eac3 => (source_rate * 4, 2),
            Coded::TrueHd | Coded::DtsHd => (if source_rate % 44100 == 0 { 176400 } else { 192000 }, 8),
        };
        unsafe {
            let mut ctx = ptr::null_mut();
            check(sys::avformat_alloc_output_context2(&mut ctx, ptr::null_mut(), c"spdif".as_ptr(), ptr::null()))?;
            let mut b = Bursts { coded, rate, channels, source_rate, source_channels: par.ch_layout.nb_channels.max(1) as usize, ctx };
            let new = sys::avformat_new_stream(ctx, ptr::null());
            if new.is_null() {
                return Err(no_mem());
            }
            check(sys::avcodec_parameters_copy((*new).codecpar, par))?;
            (*(*new).codecpar).codec_tag = 0;
            (*new).time_base = st.time_base;
            if coded == Coded::DtsHd {
                check(sys::av_opt_set_int((*ctx).priv_data, c"dtshd_rate".as_ptr(), rate as i64 * 4, 0))?;
            }
            b.gather(|ctx| sys::avformat_write_header(ctx, ptr::null_mut()))?;
            Ok(b)
        }
    }

    /// Starts from scratch, without what is still waiting to be complete.
    pub fn renew(&self) -> Result<Bursts> {
        let hdmi = !matches!(self.coded, Coded::Ac3 | Coded::Dts);
        Bursts::open(unsafe { &**(*self.ctx).streams }, hdmi)
    }

    /// Runs `f` and returns what it has written.
    fn gather(&mut self, f: impl FnOnce(*mut sys::AVFormatContext) -> c_int) -> Result<Vec<u8>> {
        unsafe {
            check(sys::avio_open_dyn_buf(&mut (*self.ctx).pb))?;
            let r = f(self.ctx);
            let mut data = ptr::null_mut();
            let n = sys::avio_close_dyn_buf((*self.ctx).pb, &mut data);
            (*self.ctx).pb = ptr::null_mut();
            let out = if data.is_null() || n <= 0 { vec![] } else { std::slice::from_raw_parts(data, n as usize).to_vec() };
            sys::av_free(data as *mut c_void);
            check(r)?;
            Ok(out)
        }
    }

    /// 16-bit samples for the channels in turn. Often nothing, since some kinds collect a few packets.
    pub fn pack(&mut self, p: &Packet) -> Result<Vec<u8>> {
        let mut p = p.clone();
        p.raw_mut().stream_index = 0;
        self.gather(|ctx| unsafe { sys::av_write_frame(ctx, p.as_ptr()) })
    }
}

impl Drop for Bursts {
    fn drop(&mut self) {
        unsafe {
            // Lets the muxer free what it holds.
            let _ = self.gather(|ctx| sys::av_write_trailer(ctx));
            sys::avformat_free_context(self.ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_pictures_keep_their_colours() {
        // Tall enough to be taken for HD.
        let mut f = Frame::video(AVPixelFormat::AV_PIX_FMT_RGBA, 64, 720).unwrap();
        let c = [[230u8, 40, 30, 255], [20, 200, 60, 255], [40, 50, 220, 255], [255, 255, 255, 255], [0, 0, 0, 255]];
        let (d, st) = f.plane_mut(0, 720).unwrap();
        for y in 0..720 {
            for x in 0..64 {
                d[y * st + x * 4..][..4].copy_from_slice(&c[y / 144]);
            }
        }
        for (fmt, most) in [(ImageFormat::Png, 0), (ImageFormat::Jpeg, 3)] {
            let back = decode_image(&encode_image(&f, fmt, 95).unwrap()).unwrap();
            let px = Scaler::default().rgba(&back, 64, 720).unwrap();
            for (i, want) in c.iter().enumerate() {
                let got = &px[((i * 144 + 72) * 64 + 30) * 4..][..3];
                assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= most), "{got:?} instead of {want:?}");
            }
        }
    }
}
