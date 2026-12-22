//! VLC Rust Edition: a media player built on FFmpeg, egui and a native audio engine.

pub mod app;
pub mod audio;
pub mod cd;
pub mod convert;
pub mod engine;
pub mod ff;
pub mod instance;
pub mod logging;
pub mod online;
pub mod playlist;
pub mod remote;
pub mod settings;
pub mod still;
pub mod subtitle;
pub mod upnp;
pub mod video;
#[cfg(windows)]
pub mod win;

/// Version of the player and of the FFmpeg it runs on.
pub fn versions() -> String {
    format!("VLC Rust Edition {} (FFmpeg {})", env!("CARGO_PKG_VERSION"), ff::version())
}
