//! Small pictures made in the background: seek previews and posters for lists.

use crate::ff;
use crate::settings::{Settings, cache_dir, write_atomic};
use crate::still::{Still, Stills, shrink};
use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use parking_lot::{Condvar, Mutex};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

const PREVIEW: i32 = 256;
const POSTER: i32 = 400;

#[derive(Clone)]
pub struct Poster {
    pub picture: Option<TextureHandle>,
    pub duration: Option<f64>,
    pub title: String,
    pub artist: String,
    pub size: (i32, i32),
}

#[derive(Default)]
struct Shared {
    st: Mutex<State>,
    cv: Condvar,
}

#[derive(Default)]
struct State {
    /// Media whose previews are wanted, and the moments, newest last.
    media: String,
    options: Vec<(String, String)>,
    moments: Vec<i64>,
    previews: HashMap<i64, Option<TextureHandle>>,
    /// Newest last, so that what is on screen now comes first.
    files: Vec<String>,
    queued: HashSet<String>,
    posters: HashMap<String, Poster>,
    quit: bool,
}

pub struct Thumbs {
    sh: Arc<Shared>,
    step: f64,
}

fn texture(ctx: &Context, name: &str, s: &Still) -> TextureHandle {
    let img = ColorImage::from_rgba_unmultiplied([s.w as usize, s.h as usize], &s.rgba);
    ctx.load_texture(name, img, TextureOptions::LINEAR)
}

impl Thumbs {
    pub fn new(ctx: &Context) -> Thumbs {
        let sh = Arc::<Shared>::default();
        let (a, c) = (sh.clone(), ctx.clone());
        std::thread::Builder::new().name("previews".into()).spawn(move || previews(a, c)).expect("cannot start a thread");
        let (a, c) = (sh.clone(), ctx.clone());
        std::thread::Builder::new().name("posters".into()).spawn(move || posters(a, c)).expect("cannot start a thread");
        Thumbs { sh, step: 1.0 }
    }

    /// Previews are for this media from now on.
    pub fn set_media(&mut self, url: &str, options: Vec<(String, String)>, duration: f64) {
        self.step = (duration / 180.0).clamp(1.0, 30.0);
        let mut s = self.sh.st.lock();
        if s.media != url || s.options != options {
            s.media = url.to_string();
            s.options = options;
            s.moments.clear();
            s.previews.clear();
        }
    }

    /// The picture for a moment, or the nearest one there is while it is being made.
    pub fn preview(&self, t: f64) -> Option<TextureHandle> {
        let k = (t / self.step) as i64;
        let mut s = self.sh.st.lock();
        if let Some(p) = s.previews.get(&k) {
            return p.clone();
        }
        s.moments.retain(|m| *m != k);
        s.moments.push(k);
        self.sh.cv.notify_all();
        s.previews.iter().filter(|(_, p)| p.is_some()).min_by_key(|(m, _)| (*m - k).abs()).filter(|(m, _)| (*m - k).abs() < 12).and_then(|(_, p)| p.clone())
    }
    pub fn seconds(&self) -> f64 {
        self.step
    }

    pub fn poster(&self, url: &str) -> Option<Poster> {
        let mut s = self.sh.st.lock();
        if let Some(p) = s.posters.get(url) {
            return Some(p.clone());
        }
        if s.queued.insert(url.to_string()) {
            s.files.push(url.to_string());
            self.sh.cv.notify_all();
        }
        None
    }
    pub fn forget_posters(&self) {
        let mut s = self.sh.st.lock();
        s.files.clear();
        s.queued.clear();
        if s.posters.len() > 600 {
            s.posters.clear();
        }
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.sh.st.lock().quit = true;
        self.sh.cv.notify_all();
    }
}

fn previews(sh: Arc<Shared>, ctx: Context) {
    let mut open: Option<(String, Option<Stills>)> = None;
    loop {
        let (url, opts, k) = {
            let mut s = sh.st.lock();
            loop {
                if s.quit {
                    return;
                }
                if let Some(k) = s.moments.pop() {
                    // Moments the pointer merely swept over are not worth much.
                    if s.moments.len() > 12 {
                        let n = s.moments.len() - 12;
                        s.moments.drain(..n);
                    }
                    break (s.media.clone(), s.options.clone(), k);
                }
                sh.cv.wait(&mut s);
            }
        };
        if open.as_ref().is_none_or(|o| o.0 != url) {
            open = Some((url.clone(), Stills::open(&url, &opts).filter(|s| s.has_picture() && s.info.seekable)));
        }
        let still = open.as_mut().unwrap().1.as_mut();
        let step = still.as_ref().map_or(1.0, |s| (s.info.duration.unwrap_or(0.0) / 180.0).clamp(1.0, 30.0));
        let tex = still.and_then(|s| s.at((k as f64 + 0.5) * step, PREVIEW)).map(|s| texture(&ctx, "preview", &s));
        let mut s = sh.st.lock();
        if s.media == url {
            s.previews.insert(k, tex);
            ctx.request_repaint();
        }
    }
}

fn cache_file(url: &str) -> Option<PathBuf> {
    let meta = std::fs::metadata(url).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (url, meta.len(), meta.modified().ok()).hash(&mut h);
    Some(cache_dir().join("posters").join(format!("{:016x}", h.finish())))
}

fn posters(sh: Arc<Shared>, ctx: Context) {
    #[derive(serde::Serialize, serde::Deserialize, Default)]
    struct Meta {
        duration: Option<f64>,
        title: String,
        artist: String,
        size: (i32, i32),
    }
    loop {
        let url = {
            let mut s = sh.st.lock();
            loop {
                if s.quit {
                    return;
                }
                if let Some(f) = s.files.pop() {
                    break f;
                }
                sh.cv.wait(&mut s);
            }
        };
        let cache = cache_file(&url);
        let kept = cache.as_ref().and_then(|c| {
            let m: Meta = serde_json::from_slice(&std::fs::read(c.with_extension("json")).ok()?).ok()?;
            let still = std::fs::read(c.with_extension("jpg")).ok().and_then(|d| {
                let f = ff::decode_image(&d).ok()?;
                shrink(&mut Default::default(), &f, 1.0, 0, POSTER)
            });
            Some((m, still))
        });
        let (m, still) = kept.unwrap_or_else(|| {
            let opts = crate::engine::demux::input_options(&url, &Settings::default(), &[]);
            let mut s = Stills::open(&url, &opts);
            let still = s.as_mut().and_then(|s| s.poster(POSTER));
            let m = s.map(|s| Meta {
                duration: s.info.duration,
                title: s.info.tag("title").unwrap_or_default().to_string(),
                artist: s.info.tag("artist").unwrap_or_default().to_string(),
                size: s.info.of(crate::engine::Kind::Video).next().map_or((0, 0), |v| (v.width, v.height)),
            });
            let m = m.unwrap_or_default();
            if let Some(c) = &cache {
                let jpg = still.as_ref().and_then(|s| {
                    let mut f = ff::Frame::video(ff::sys::AVPixelFormat::AV_PIX_FMT_RGBA, s.w as i32, s.h as i32).ok()?;
                    let (d, st) = f.plane_mut(0, s.h as usize)?;
                    for (y, row) in s.rgba.chunks_exact(s.w as usize * 4).enumerate() {
                        d[y * st..][..row.len()].copy_from_slice(row);
                    }
                    ff::encode_image(&f, ff::ImageFormat::Jpeg, 85).ok()
                });
                if let Some(j) = jpg {
                    let _ = write_atomic(&c.with_extension("jpg"), &j);
                }
                let _ = write_atomic(&c.with_extension("json"), &serde_json::to_vec(&m).unwrap_or_default());
            }
            (m, still)
        });
        let p = Poster { picture: still.map(|s| texture(&ctx, "poster", &s)), duration: m.duration, title: m.title, artist: m.artist, size: m.size };
        let mut s = sh.st.lock();
        s.posters.insert(url, p);
        ctx.request_repaint();
    }
}
