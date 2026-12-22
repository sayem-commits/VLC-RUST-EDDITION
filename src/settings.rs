//! User preferences, stored as JSON in the platform's configuration folder.

use crate::audio::dsp::{CompressorParams, ReverbParams, StereoMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

macro_rules! choices {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $label:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
        pub enum $name { $($(#[$vm])* $v),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),+];
            pub fn label(self) -> &'static str {
                match self { $($name::$v => $label),+ }
            }
        }
    };
}
#[allow(unused_imports)]
pub(crate) use choices;

choices!(Resume { Ask = "Ask", #[default] Always = "Always", Never = "Never" });
choices!(Theme { #[default] Dark = "Dark", Black = "Black", Light = "Light", System = "Follow system" });
choices!(WheelAction { #[default] Volume = "Volume", Seek = "Seek", None = "Nothing" });
choices!(Repeat { #[default] Off = "Off", All = "Repeat all", One = "Repeat one" });
choices!(SnapshotFormat { #[default] Png = "PNG", Jpeg = "JPEG" });
choices!(Scaler { Bilinear = "Bilinear (fastest)", #[default] Bicubic = "Bicubic", Lanczos = "Lanczos (sharpest)" });
choices!(ToneMap { #[default] Bt2390 = "BT.2390", Hable = "Hable", Reinhard = "Reinhard", Clip = "Clip" });
choices!(Deinterlace { Off = "Off", #[default] Auto = "Automatic", On = "On" });
choices!(DeinterlaceMode {
    #[default] Bwdif = "BWDIF",
    Bwdif2x = "BWDIF ×2 (smooth)",
    Yadif = "Yadif",
    Yadif2x = "Yadif ×2 (smooth)",
    W3fdif = "W3FDIF",
    Blend = "Blend",
    Bob = "Bob",
    Discard = "Discard one field",
    Ivtc = "Film (inverse telecine)",
});
choices!(Passthrough { #[default] Off = "Off", Spdif = "Dolby Digital and DTS", Hdmi = "Everything HDMI can carry" });
choices!(ReplayGain { #[default] Off = "Off", Track = "Track", Album = "Album" });
choices!(SubBackground { #[default] Outline = "Outline", Box = "Box", Shadow = "Shadow only" });
choices!(Visualizer { Off = "Off", #[default] Spectrum = "Spectrum", Scope = "Oscilloscope", Vu = "VU meter", Radial = "Radial", Aurora = "Aurora" });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // Interface
    pub theme: Theme,
    pub accent: [u8; 3],
    pub ui_scale: f32,
    pub system_title_bar: bool,
    pub hide_controls_after: f32,
    pub show_osd: bool,
    pub show_title_on_start: bool,
    pub show_remaining: bool,
    pub seek_previews: bool,
    pub resize_to_video: bool,
    pub always_on_top: bool,
    pub start_fullscreen: bool,
    pub pause_when_minimized: bool,
    pub pause_on_click: bool,
    pub wheel: WheelAction,
    pub vsync: bool,
    pub panel_width: f32,

    // Playback
    pub resume: Resume,
    pub single_instance: bool,
    pub keep_history: bool,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub autoplay_folder: bool,
    pub quit_at_end: bool,
    pub jump_short: f64,
    pub jump_medium: f64,
    pub jump_long: f64,
    pub jump_very_short: f64,
    pub fast_seek: bool,
    pub keep_awake: bool,
    pub image_seconds: f64,
    pub snapshot_dir: Option<PathBuf>,
    pub snapshot_format: SnapshotFormat,
    pub record_dir: Option<PathBuf>,

    // Video
    pub hw_decoding: bool,
    /// A specific device type, or empty for the platform's usual order.
    pub hw_device: String,
    pub decoder_threads: i32,
    pub skip_late_frames: bool,
    pub skip_loop_filter: bool,
    pub deinterlace: Deinterlace,
    pub deinterlace_mode: DeinterlaceMode,
    pub scaler: Scaler,
    pub tone_map: ToneMap,
    pub sdr_white: f32,
    pub deband: bool,
    pub video_filter: String,

    // Audio
    pub volume: f32,
    pub muted: bool,
    pub max_volume: f32,
    pub volume_step: f32,
    pub audio_device: Option<String>,
    pub audio_exclusive: bool,
    pub passthrough: Passthrough,
    pub audio_channels: u8,
    pub audio_languages: String,
    pub keep_pitch: bool,
    pub replay_gain: ReplayGain,
    pub replay_gain_preamp: f32,
    pub center_boost_db: f32,
    pub gapless: bool,
    pub visualizer: Visualizer,

    // Subtitles
    pub subs_enabled: bool,
    pub subs_autoload: bool,
    pub sub_languages: String,
    pub sub_encoding: String,
    /// Move dialogue up while the controls are visible.
    pub subs_lift: bool,
    pub sub_style: SubStyle,

    // Network
    pub network_caching_ms: u32,
    pub user_agent: String,
    pub http_proxy: String,
    pub rtsp_tcp: bool,
    pub remote_enabled: bool,
    pub remote_port: u16,
    pub remote_password: String,
    pub opensubtitles_key: String,

    pub audio_fx: AudioFx,
    pub video_fx: VideoFx,
    pub keys: BTreeMap<String, Vec<String>>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: Theme::default(),
            accent: [255, 122, 26],
            ui_scale: 1.0,
            system_title_bar: false,
            hide_controls_after: 2.5,
            show_osd: true,
            show_title_on_start: true,
            show_remaining: false,
            seek_previews: true,
            resize_to_video: true,
            always_on_top: false,
            start_fullscreen: false,
            pause_when_minimized: false,
            pause_on_click: true,
            wheel: WheelAction::default(),
            vsync: true,
            panel_width: 340.0,
            resume: Resume::default(),
            single_instance: true,
            keep_history: true,
            repeat: Repeat::Off,
            shuffle: false,
            autoplay_folder: true,
            quit_at_end: false,
            jump_short: 10.0,
            jump_medium: 60.0,
            jump_long: 300.0,
            jump_very_short: 3.0,
            fast_seek: false,
            keep_awake: true,
            image_seconds: 10.0,
            snapshot_dir: None,
            snapshot_format: SnapshotFormat::default(),
            record_dir: None,
            hw_decoding: true,
            hw_device: String::new(),
            decoder_threads: 0,
            skip_late_frames: true,
            skip_loop_filter: false,
            deinterlace: Deinterlace::default(),
            deinterlace_mode: DeinterlaceMode::default(),
            scaler: Scaler::default(),
            tone_map: ToneMap::default(),
            sdr_white: 203.0,
            deband: false,
            video_filter: String::new(),
            volume: 1.0,
            muted: false,
            max_volume: 1.25,
            volume_step: 0.05,
            audio_device: None,
            audio_exclusive: false,
            passthrough: Passthrough::default(),
            audio_channels: 0,
            audio_languages: String::new(),
            keep_pitch: true,
            replay_gain: ReplayGain::default(),
            replay_gain_preamp: 0.0,
            center_boost_db: 0.0,
            gapless: true,
            visualizer: Visualizer::default(),
            subs_enabled: true,
            subs_autoload: true,
            sub_languages: String::new(),
            sub_encoding: String::new(),
            subs_lift: true,
            sub_style: SubStyle::default(),
            network_caching_ms: 1500,
            user_agent: String::new(),
            http_proxy: String::new(),
            rtsp_tcp: true,
            remote_enabled: false,
            remote_port: 8080,
            remote_password: String::new(),
            opensubtitles_key: String::new(),
            audio_fx: AudioFx::default(),
            video_fx: VideoFx::default(),
            keys: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubStyle {
    pub font: String,
    /// Relative to the picture height; 1.0 is about 5.5 % of it.
    pub scale: f32,
    pub color: [u8; 3],
    pub opacity: f32,
    pub bold: bool,
    pub outline_color: [u8; 3],
    pub outline: f32,
    pub shadow: f32,
    pub background: SubBackground,
    pub background_opacity: f32,
    /// Distance from the bottom, as a fraction of the picture height.
    pub margin: f32,
    /// Apply this style to ASS subtitles too, instead of the one their author chose.
    pub override_ass: bool,
}
impl Default for SubStyle {
    fn default() -> Self {
        SubStyle {
            font: String::new(),
            scale: 1.0,
            color: [255; 3],
            opacity: 1.0,
            bold: false,
            outline_color: [0; 3],
            outline: 1.0,
            shadow: 0.5,
            background: SubBackground::Outline,
            background_opacity: 0.6,
            margin: 0.05,
            override_ass: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioFx {
    pub eq_on: bool,
    pub eq: [f32; 10],
    pub preamp: f32,
    pub auto_preamp: bool,
    pub eq_presets: BTreeMap<String, ([f32; 10], f32)>,
    pub compressor_on: bool,
    pub compressor: CompressorParams,
    pub reverb_on: bool,
    pub reverb: ReverbParams,
    pub normalize: bool,
    pub normalize_target: f32,
    pub stereo: StereoMode,
    pub width: f32,
    pub balance: f32,
    pub pitch: f32,
}
impl Default for AudioFx {
    fn default() -> Self {
        AudioFx {
            eq_on: false,
            eq: [0.0; 10],
            preamp: 0.0,
            auto_preamp: true,
            eq_presets: BTreeMap::new(),
            compressor_on: false,
            compressor: CompressorParams::default(),
            reverb_on: false,
            reverb: ReverbParams::default(),
            normalize: false,
            normalize_target: -16.0,
            stereo: StereoMode::Stereo,
            width: 1.0,
            balance: 0.0,
            pitch: 0.0,
        }
    }
}

choices!(Stereo3d {
    #[default] Off = "Off",
    SbsLeft = "Side by side → 2D",
    TabLeft = "Top and bottom → 2D",
    SbsAnaglyph = "Side by side → red/cyan",
    TabAnaglyph = "Top and bottom → red/cyan",
});
choices!(Look {
    #[default] None = "None",
    Grayscale = "Black and white",
    Sepia = "Sepia",
    Invert = "Negative",
    Posterize = "Posterise",
    Edges = "Edges",
    Cartoon = "Cartoon",
    Warm = "Warm film",
    Cool = "Cool",
    Vintage = "Vintage",
    Psychedelic = "Psychedelic",
    Threshold = "Threshold",
});
choices!(Distort { #[default] None = "None", Water = "Water", Wave = "Waves", Mirror = "Mirror", Kaleidoscope = "Kaleidoscope", Wall = "Wall 3×3", Fisheye = "Fisheye" });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoFx {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub hue: f32,
    pub gamma: f32,
    pub temperature: f32,
    pub sharpen: f32,
    pub blur: f32,
    pub grain: f32,
    pub vignette: f32,
    pub denoise: f32,
    pub look: Look,
    pub distort: Distort,
    pub stereo3d: Stereo3d,
    pub logo: Option<PathBuf>,
    pub logo_opacity: f32,
    pub marquee: String,
}
impl Default for VideoFx {
    fn default() -> Self {
        VideoFx {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            hue: 0.0,
            gamma: 1.0,
            temperature: 0.0,
            sharpen: 0.0,
            blur: 0.0,
            grain: 0.0,
            vignette: 0.0,
            denoise: 0.0,
            look: Look::None,
            distort: Distort::None,
            stereo3d: Stereo3d::Off,
            logo: None,
            logo_opacity: 0.8,
            marquee: String::new(),
        }
    }
}

// ---------------------------------------------------------------- folders

fn env_dir(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    env_dir(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_else(|| PathBuf::from("."))
}

const APP: &str = "vlc-rust";

pub fn config_dir() -> PathBuf {
    if let Some(d) = env_dir("VLC_RUST_HOME") {
        return d;
    }
    if cfg!(windows) {
        env_dir("APPDATA").unwrap_or_else(home).join(APP)
    } else {
        env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config")).join(APP)
    }
}

pub fn cache_dir() -> PathBuf {
    if let Some(d) = env_dir("VLC_RUST_HOME") {
        return d.join("cache");
    }
    if cfg!(windows) {
        env_dir("LOCALAPPDATA").unwrap_or_else(home).join(APP).join("cache")
    } else {
        env_dir("XDG_CACHE_HOME").unwrap_or_else(|| home().join(".cache")).join(APP)
    }
}

/// A user folder such as Pictures, honouring the desktop's own setting on Linux.
pub fn user_dir(kind: &str) -> PathBuf {
    let h = home();
    if cfg!(unix) {
        let key = format!("XDG_{}_DIR=", kind.to_uppercase());
        let cfg = env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| h.join(".config")).join("user-dirs.dirs");
        if let Ok(t) = std::fs::read_to_string(cfg)
            && let Some(v) = t.lines().find_map(|l| l.trim().strip_prefix(&key))
        {
            return PathBuf::from(v.trim_matches('"').replace("$HOME", &h.to_string_lossy()));
        }
    }
    let name = match kind {
        "videos" => "Videos",
        "music" => "Music",
        "pictures" => "Pictures",
        "download" => "Downloads",
        _ => "Documents",
    };
    let d = h.join(name);
    if d.is_dir() { d } else { h }
}

/// Writes through a temporary file, so a crash cannot leave half a file behind.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

pub fn load_json<T: for<'a> Deserialize<'a> + Default>(name: &str) -> T {
    let p = config_dir().join(name);
    match std::fs::read(&p) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
            log::warn!("{}: {e}; starting fresh and keeping the old file", p.display());
            let _ = std::fs::rename(&p, p.with_extension("broken"));
            T::default()
        }),
        Err(_) => T::default(),
    }
}

pub fn save_json<T: Serialize>(name: &str, v: &T) {
    let p = config_dir().join(name);
    match serde_json::to_vec_pretty(v) {
        Ok(b) => {
            if let Err(e) = write_atomic(&p, &b) {
                log::warn!("cannot save {}: {e}", p.display());
            }
        }
        Err(e) => log::warn!("cannot save {name}: {e}"),
    }
}

impl Settings {
    pub fn load() -> Self {
        load_json("settings.json")
    }
    pub fn save(&self) {
        save_json("settings.json", self);
    }
    /// These settings without what the command line asked for this one time. `loaded` is what was
    /// saved before, `started` the same with the options applied. What was changed since stays.
    pub fn without_options(&self, loaded: &Settings, started: &Settings) -> Settings {
        let Ok([mut now, old, first]) = [self, loaded, started].map(serde_json::to_value).into_iter().collect::<Result<Vec<_>, _>>().map(|v| <[_; 3]>::try_from(v).unwrap()) else {
            return self.clone();
        };
        for (k, v) in now.as_object_mut().into_iter().flatten() {
            if first[k] != old[k] && *v == first[k] {
                *v = old[k].clone();
            }
        }
        serde_json::from_value(now).unwrap_or_else(|_| self.clone())
    }
    pub fn snapshot_folder(&self) -> PathBuf {
        self.snapshot_dir.clone().unwrap_or_else(|| user_dir("pictures"))
    }
    pub fn record_folder(&self) -> PathBuf {
        self.record_dir.clone().unwrap_or_else(|| user_dir("videos"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_not_kept() {
        let old = Settings { volume: 0.4, shuffle: true, ..Default::default() };
        let first = Settings { volume: 1.0, quit_at_end: true, ..old.clone() };
        // The user leaves the volume alone, but turns on repeat and hardware decoding off.
        let now = Settings { repeat: Repeat::All, hw_decoding: false, ..first.clone() };
        let kept = now.without_options(&old, &first);
        assert_eq!(kept, Settings { repeat: Repeat::All, hw_decoding: false, ..old.clone() });
        let now = Settings { volume: 0.7, ..first.clone() };
        assert_eq!(now.without_options(&old, &first).volume, 0.7);
    }

    #[test]
    fn unknown_and_missing_fields_are_tolerated() {
        let s: Settings = serde_json::from_str(r#"{"volume":0.5,"no_such_option":1,"audio_fx":{"pitch":2.0}}"#).unwrap();
        assert_eq!(s.volume, 0.5);
        assert_eq!(s.audio_fx.pitch, 2.0);
        assert_eq!(s.jump_short, 10.0);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
