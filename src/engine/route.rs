//! Connects sessions to the sound device and keeps the sound settings applied to it.

use crate::audio::dsp::{DspParams, EqCoefs, db_to_lin};
use crate::audio::{Output, Request, Sink};
use crate::ff::Coded;
use crate::settings::{AudioFx, Settings};
use parking_lot::Mutex;
use std::sync::Arc;

pub struct Route {
    out: Output,
    st: Mutex<St>,
}

struct St {
    sink: Option<Arc<Sink>>,
    req: Option<Request>,
    settings: Arc<Settings>,
    speed: f64,
    /// What the user has been told about the device already, and about sound for a receiver.
    told: [Option<String>; 2],
}

/// The form of the sound that is to be played.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub rate: u32,
    pub channels: usize,
    /// A bit for each, or 0.
    pub speakers: u32,
    pub coded: Option<(Coded, u32, usize)>,
}
impl Shape {
    pub const SILENCE: Shape = Shape { rate: 48000, channels: 2, speakers: 0, coded: None };
}

/// VLC's volume curve: loudness follows the cube of the slider.
pub fn volume_gain(v: f32) -> f32 {
    v.max(0.0).powi(3)
}

pub fn dsp_params(s: &Settings, rate: u32) -> DspParams {
    let f: &AudioFx = &s.audio_fx;
    DspParams {
        gain: if s.muted { 0.0 } else { volume_gain(s.volume) },
        balance: f.balance,
        stereo: f.stereo,
        width: f.width,
        eq: f.eq_on.then(|| EqCoefs::design(rate as f64, &f.eq, f.preamp, f.auto_preamp)),
        compressor: f.compressor_on.then_some(f.compressor),
        reverb: f.reverb_on.then_some(f.reverb),
        normalize: f.normalize.then_some(f.normalize_target),
    }
}

impl Route {
    pub fn new(settings: Arc<Settings>) -> Arc<Route> {
        Arc::new(Route { out: Output::new(), st: Mutex::new(St { sink: None, req: None, settings, speed: 1.0, told: [None, None] }) })
    }

    fn apply(st: &St) {
        if let Some(k) = &st.sink {
            k.set_params(dsp_params(&st.settings, k.rate));
            k.set_speed(st.speed, st.settings.audio_fx.pitch, st.settings.keep_pitch);
        }
    }

    /// Returns true if playback must be restarted for the change to take effect.
    pub fn set_settings(&self, s: Arc<Settings>) -> bool {
        let mut st = self.st.lock();
        let (a, b) = (&st.settings, &s);
        let reopen = a.audio_device != b.audio_device || a.audio_exclusive != b.audio_exclusive || a.audio_channels != b.audio_channels;
        let remix = a.center_boost_db != b.center_boost_db || a.replay_gain != b.replay_gain || a.replay_gain_preamp != b.replay_gain_preamp;
        st.settings = s;
        if reopen {
            st.sink = None;
        }
        Self::apply(&st);
        reopen || remix
    }
    pub fn set_speed(&self, v: f64) {
        let mut st = self.st.lock();
        st.speed = v;
        Self::apply(&st);
    }
    pub fn sink(&self) -> Option<Arc<Sink>> {
        self.st.lock().sink.clone()
    }
    /// What to ask of the device for this source, and whether it can stay open the way it is.
    fn plan(st: &St, src: Shape) -> (Request, bool) {
        let s = &st.settings;
        let req = Request {
            device: s.audio_device.clone(),
            source_rate: src.rate.max(8000),
            source_channels: src.channels,
            source_speakers: src.speakers,
            exclusive: s.audio_exclusive,
            channels: s.audio_channels as usize,
            coded: src.coded,
        };
        let fits = match (&st.sink, &st.req) {
            (Some(k), Some(old)) => {
                // On its own a device runs the way the source is, so another source may need another start.
                let same = *old == req || (!req.exclusive && !old.exclusive && req.coded.is_none() && old.coded.is_none() && old.device == req.device && old.channels == req.channels);
                // Without sound there is always hope that the device has come back.
                same && !k.is_dead() && k.audible
            }
            _ => false,
        };
        (req, fits)
    }
    pub fn fits(&self, src: Shape) -> bool {
        Self::plan(&self.st.lock(), src).1
    }
    /// A sink fit for this source, and what the user should know about it. The device stays open
    /// between files whenever possible.
    /// `None` if `ok` no longer holds: a stopped session must not change the device.
    pub fn acquire(&self, src: Shape, ok: impl FnOnce() -> bool) -> Option<(Arc<Sink>, Option<String>)> {
        let mut st = self.st.lock();
        if !ok() {
            return None;
        }
        let (req, fits) = Self::plan(&st, src);
        if fits {
            return st.sink.clone().map(|k| (k, None));
        }
        let k = self.out.open(req.clone());
        let told = std::mem::replace(&mut st.told[req.coded.is_some() as usize], k.note.clone());
        let news = k.note.clone().filter(|n| told.as_ref() != Some(n));
        st.sink = Some(k.clone());
        st.req = Some(req);
        Self::apply(&st);
        Some((k, news))
    }
    /// Forgets a device that stopped working.
    pub fn invalidate(&self) {
        self.st.lock().sink = None;
    }
    pub fn idle(&self, on: bool) {
        self.out.idle(on);
    }
    pub fn close(&self) {
        self.st.lock().sink = None;
        self.out.close();
    }
    /// Closes the device and waits until it is done.
    pub fn shutdown(&self) {
        self.st.lock().sink = None;
        self.out.close_now();
    }
}

/// Linear gain for a file's ReplayGain tags.
pub fn replay_gain(s: &Settings, tag: impl Fn(&str) -> Option<String>) -> f32 {
    use crate::settings::ReplayGain as R;
    let num = |k: &str| tag(k).and_then(|v| v.split_whitespace().next().and_then(|x| x.parse::<f32>().ok()));
    let (g, p) = match s.replay_gain {
        R::Off => return 1.0,
        R::Track => (num("REPLAYGAIN_TRACK_GAIN"), num("REPLAYGAIN_TRACK_PEAK")),
        R::Album => (num("REPLAYGAIN_ALBUM_GAIN").or_else(|| num("REPLAYGAIN_TRACK_GAIN")), num("REPLAYGAIN_ALBUM_PEAK").or_else(|| num("REPLAYGAIN_TRACK_PEAK"))),
    };
    let Some(g) = g.or_else(|| num("R128_TRACK_GAIN").map(|q| q / 256.0 + 5.0)) else { return 1.0 };
    let lin = db_to_lin(g + s.replay_gain_preamp);
    // Do not push known peaks over full scale.
    p.filter(|p| *p > 0.0).map_or(lin, |p| lin.min(1.0 / p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ReplayGain;

    #[test]
    fn replay_gain_respects_peaks() {
        let s = Settings { replay_gain: ReplayGain::Track, ..Default::default() };
        let tags = |g: &'static str, p: &'static str| move |k: &str| match k {
            "REPLAYGAIN_TRACK_GAIN" => Some(g.to_string()),
            "REPLAYGAIN_TRACK_PEAK" => Some(p.to_string()),
            _ => None,
        };
        assert!((replay_gain(&s, tags("-6.02 dB", "1.0")) - 0.5).abs() < 0.001);
        assert!((replay_gain(&s, tags("+6.0 dB", "0.8")) - 1.25).abs() < 0.001);
        assert_eq!(replay_gain(&Settings::default(), tags("-6 dB", "1")), 1.0);
    }
}
