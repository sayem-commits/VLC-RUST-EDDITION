//! VLC Rust Edition: a media player built on FFmpeg, egui and a native audio engine.

pub mod audio;
pub mod engine;
pub mod ff;
pub mod logging;
pub mod playlist;
pub mod settings;
pub mod subtitle;
pub mod video;

/// Version of the player and of the FFmpeg it runs on.
pub fn versions() -> String {
    format!("VLC Rust Edition {} (FFmpeg {})", env!("CARGO_PKG_VERSION"), ff::version())
}
