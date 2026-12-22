//! Skeleton used to prove the dependency set on every platform.
pub fn versions() -> String {
    let v = unsafe { ffmpeg_sys_next::avcodec_version() };
    format!("libavcodec {}.{}.{}", v >> 16, (v >> 8) & 255, v & 255)
}
