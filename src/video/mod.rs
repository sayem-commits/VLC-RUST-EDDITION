//! Shows pictures: colour conversion, scaling and effects on the graphics card.

pub mod color;
pub mod gl;

use crate::settings::{Distort, Look, Scaler, Settings, ToneMap, VideoFx};

/// Where and how to show the picture.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Placement {
    /// Left, top, width and height on screen, in pixels.
    pub rect: [f32; 4],
    /// The part of the picture to show: left, top, right, bottom from 0 to 1.
    pub crop: [f32; 4],
    /// Clockwise quarter turns.
    pub turns: u8,
    pub flip_h: bool,
    pub flip_v: bool,
    /// Looks around inside a 360° picture: yaw, pitch, roll and field of view in degrees.
    pub sphere: Option<[f32; 4]>,
}

impl Default for Placement {
    fn default() -> Self {
        Placement { rect: [0.0; 4], crop: [0.0, 0.0, 1.0, 1.0], turns: 0, flip_h: false, flip_v: false, sphere: None }
    }
}

/// The settings that matter for drawing.
#[derive(Clone, PartialEq, Debug)]
pub struct Quality {
    pub scaler: Scaler,
    /// Draw in one pass if at all possible, even if fine detail then flickers.
    pub fast: bool,
    pub tone_map: ToneMap,
    pub sdr_white: f32,
    pub deband: bool,
    pub fx: VideoFx,
}

impl From<&Settings> for Quality {
    fn from(s: &Settings) -> Self {
        Quality { scaler: s.scaler, fast: false, tone_map: s.tone_map, sdr_white: s.sdr_white, deband: s.deband, fx: s.video_fx.clone() }
    }
}

impl Default for Quality {
    fn default() -> Self {
        Quality::from(&Settings::default())
    }
}

impl Quality {
    fn adjusted(&self) -> bool {
        let f = &self.fx;
        f.brightness != 0.0 || f.contrast != 1.0 || f.saturation != 1.0 || f.hue != 0.0 || f.gamma != 1.0 || f.temperature != 0.0
    }
    /// True if the picture needs a pass of its own after scaling.
    fn effects(&self) -> bool {
        let f = &self.fx;
        f.sharpen > 0.0 || f.grain > 0.0 || f.vignette > 0.0 || f.look != Look::None || f.distort != Distort::None
    }
    /// True if the picture changes even while it stands still.
    pub fn animated(&self) -> bool {
        self.fx.grain > 0.0 || matches!(self.fx.distort, Distort::Water | Distort::Wave) || self.fx.look == Look::Psychedelic
    }
}

/// Size of the picture as it should appear, given the shape of its pixels.
pub fn display_size(w: u32, h: u32, sar: (i32, i32), turns: u8) -> (f32, f32) {
    let k = if sar.0 > 0 && sar.1 > 0 { sar.0 as f32 / sar.1 as f32 } else { 1.0 };
    // Stretch rather than shrink, so that no detail is lost.
    let (w, h) = if k >= 1.0 { (w as f32 * k, h as f32) } else { (w as f32, h as f32 / k) };
    if turns % 2 == 1 { (h, w) } else { (w, h) }
}
