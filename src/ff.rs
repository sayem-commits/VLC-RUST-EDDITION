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
}
unsafe impl Send for Input {}

impl Input {
    pub fn open(url: &str, format: Option<&str>, options: &[(String, String)], interrupt: Arc<Interrupt>) -> Result<Input> {
        init();
        unsafe {
            let mut ctx = sys::avformat_alloc_context();
            if ctx.is_null() {
                return Err(no_mem());
            }
            (*ctx).interrupt_callback =
                sys::AVIOInterruptCB { callback: Some(interrupt_cb), opaque: Arc::as_ptr(&interrupt) as *mut c_void };
            (*ctx).flags |= sys::AVFMT_FLAG_GENPTS;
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
            Ok(Input { ctx, interrupt })
        }
    }

    pub fn find_streams(&mut self) -> Result<()> {
        check(unsafe { sys::avformat_find_stream_info(self.ctx, ptr::null_mut()) }).map(|_| ())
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
        unsafe { sys::avformat_close_input(&mut self.ctx) }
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
        unsafe {
            let il = Layout::copy_of(in_layout);
            let ol = if il.0.nb_channels as usize == out_channels { Layout::copy_of(&il.0) } else { Layout::default_for(out_channels) };
            let mut ctx = ptr::null_mut();
            let flt = AVSampleFormat::AV_SAMPLE_FMT_FLT;
            check(sys::swr_alloc_set_opts2(&mut ctx, &ol.0, flt, out_rate, &il.0, in_fmt, in_rate, 0, ptr::null_mut()))?;
            let mut r = Resampler {
                ctx,
                in_rate,
                out_rate,
                out_channels,
                passthrough: in_rate == out_rate && il.0.nb_channels as usize == out_channels,
            };
            let set = |k: &CStr, v: String| sys::av_opt_set(ctx as *mut c_void, k.as_ptr(), c(&v).as_ptr(), 0);
            let lin = |db: f32| if db <= -100.0 { 0.0 } else { 10f64.powf(db as f64 / 20.0) };
            if il.0.nb_channels as usize > out_channels {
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

#[derive(Default)]
pub struct Scaler {
    ctx: usize,
}

impl Scaler {
    /// Converts `src` to `fmt` at `w`×`h`, keeping the source's colour matrix and range.
    pub fn convert(&mut self, src: &Frame, fmt: AVPixelFormat, w: i32, h: i32, flags: c_int) -> Result<Frame> {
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
            let to_rgb = pix_desc(fmt).is_some_and(|d| d.flags & sys::AV_PIX_FMT_FLAG_RGB as u64 != 0);
            let full = s.color_range == sys::AVColorRange::AVCOL_RANGE_JPEG;
            let coef = sys::sws_getCoefficients(match s.colorspace {
                sys::AVColorSpace::AVCOL_SPC_BT709 => 1,
                sys::AVColorSpace::AVCOL_SPC_BT2020_NCL | sys::AVColorSpace::AVCOL_SPC_BT2020_CL => 9,
                sys::AVColorSpace::AVCOL_SPC_UNSPECIFIED if s.height >= 700 => 1,
                _ => 5,
            });
            sys::sws_setColorspaceDetails(ctx, coef, full as c_int, coef, (to_rgb || full) as c_int, 0, 1 << 16, 1 << 16);
            if to_rgb {
                out.raw_mut().color_range = sys::AVColorRange::AVCOL_RANGE_JPEG;
                out.raw_mut().colorspace = sys::AVColorSpace::AVCOL_SPC_RGB;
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
        let mut pic = Scaler::default().convert(src, fmt, src.width(), src.height(), SWS_BICUBIC | SWS_ACCURATE_RND | SWS_FULL_CHR_H_INT)?;
        if let ImageFormat::Jpeg = format {
            pic.raw_mut().color_range = sys::AVColorRange::AVCOL_RANGE_JPEG;
        }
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
