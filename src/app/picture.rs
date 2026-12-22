//! The picture: when each frame is shown, where, and what lies on top of it.

use super::{ASPECTS, App, CROPS};
use crate::engine::Kind;
use crate::ff::Frame;
use crate::settings::Scaler;
use crate::subtitle::overlay::{Request, wanted};
use crate::subtitle::render::{Image, View as SubView};
use crate::video::gl::{Renderer, Strain};
use crate::video::{Placement, Quality, display_size};
use eframe::{egui_glow, glow};
use egui::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

type Shot = Box<dyn FnOnce(u32, u32, Vec<u8>) + Send>;

/// The part that needs the graphics context, and so runs while egui paints.
pub struct Screen {
    gl: Arc<glow::Context>,
    renderer: Option<Renderer>,
    failed: bool,
    pending: Option<Frame>,
    shot: Option<Shot>,
    /// Size as stored and shape of the pixels.
    pub stored: (u32, u32),
    pub sar: (i32, i32),
    shown: bool,
    pub driver: String,
    strain: Strain,
    /// The kind of scaling that has turned out to be too much for this graphics card.
    beyond: Option<Scaler>,
}

/// These draw with the processor.
fn without_card(driver: &str) -> bool {
    ["Basic Render", "llvmpipe", "softpipe", "SwiftShader", "GDI Generic"].iter().any(|n| driver.contains(n))
}

struct Job {
    place: Placement,
    quality: Quality,
    time: f32,
    images: Arc<Vec<Image>>,
    logo: Option<Image>,
    lift: f32,
}

impl Screen {
    pub fn new(gl: Arc<glow::Context>) -> Screen {
        Screen { gl, renderer: None, failed: false, pending: None, shot: None, stored: (0, 0), sar: (1, 1), shown: false, driver: String::new(), strain: Strain::default(), beyond: None }
    }
    pub fn forget(&mut self) {
        self.pending = None;
        self.shown = false;
        self.stored = (0, 0);
        if let Some(r) = &mut self.renderer {
            r.forget();
        }
    }
    pub fn has_picture(&self) -> bool {
        self.shown
    }
    /// True if pictures are scaled in a simpler way than was asked for.
    pub fn eased(&self, wanted: Scaler) -> bool {
        self.beyond == Some(wanted) && wanted != Scaler::Bilinear
    }
    pub fn take(&mut self, f: Frame) {
        let r = f.raw();
        self.stored = (f.width() as u32, f.height() as u32);
        self.sar = (r.sample_aspect_ratio.num, r.sample_aspect_ratio.den);
        self.pending = Some(f);
        self.shown = true;
    }
    /// Hands the next drawn picture, with its subtitles, to `f`.
    pub fn take_snapshot(&mut self, f: Shot) {
        self.shot = Some(f);
    }

    fn paint(&mut self, area: [i32; 4], j: &Job) {
        if self.renderer.is_none() && !self.failed {
            match Renderer::new(self.gl.clone()) {
                Ok(r) => {
                    self.driver = r.driver();
                    log::info!("drawing with {}", self.driver);
                    self.beyond = without_card(&self.driver).then_some(j.quality.scaler);
                    self.renderer = Some(r);
                }
                Err(e) => {
                    self.failed = true;
                    log::error!("this graphics driver cannot show pictures: {e}");
                }
            }
        }
        let scaler = j.quality.scaler;
        let eased = self.eased(scaler);
        let Some(r) = &mut self.renderer else { return };
        let new = self.pending.is_some();
        if let Some(f) = self.pending.take()
            && let Err(e) = r.upload(&f)
        {
            log::error!("cannot show a picture: {e}");
        }
        r.draw(area, &j.place, &Quality { fast: eased, ..j.quality.clone() }, j.time);
        if new && !eased && scaler != Scaler::Bilinear && self.strain.too_much(&self.gl) {
            log::info!("{scaler:?} scaling is too much for this graphics card");
            self.beyond = Some(scaler);
        }
        if let Some(s) = self.shot.take() {
            // As large as the source, in the shape it is shown in.
            let (sw, sh) = r.size().unwrap_or((1, 1));
            let (w, h) = display_size(sw, sh, self.sar, j.place.turns);
            let c = j.place.crop;
            let (w, h) = (w * (c[2] - c[0]), h * (c[3] - c[1]));
            let want = j.place.rect[2] / j.place.rect[3].max(1.0);
            let (w, h) = if want > w / h { (h * want, h) } else { (w, w / want) };
            let over: Vec<Image> = j.images.iter().chain(&j.logo).cloned().collect();
            let (w, h) = (w.round() as u32, h.round() as u32);
            if let Some(d) = r.capture(w, h, &j.place, &j.quality, j.time, &over, j.place.rect) {
                s(w, h, d);
            }
        }
    }

    /// Subtitles and logo.
    fn paint_over(&mut self, area: [i32; 4], j: &Job) {
        if let Some(r) = &mut self.renderer {
            let mut all: Vec<Image> = j.images.iter().cloned().collect();
            all.extend(j.logo.clone());
            r.draw_images(area, &all, j.lift);
        }
    }

    pub fn destroy(&mut self) {
        if let Some(mut r) = self.renderer.take() {
            r.destroy();
        }
    }
}

impl App {
    /// Quarter turns the file asks for plus those the user added.
    fn turns(&self) -> u8 {
        let file = self.info.as_ref().and_then(|i| {
            let sel = self.session().and_then(|s| s.selection().video);
            sel.and_then(|v| i.stream(v)).or_else(|| i.of(Kind::Video).next()).map(|s| s.rotation / 90)
        });
        ((file.unwrap_or(0) + self.view.turns as i32).rem_euclid(4)) as u8
    }

    /// Where the picture goes in an area of `size` pixels.
    pub fn placement(&self, size: Vec2) -> Option<Placement> {
        let (stored, sar) = {
            let s = self.screen.lock();
            (s.stored, s.sar)
        };
        if stored.0 == 0 || size.x < 1.0 || size.y < 1.0 {
            return None;
        }
        let v = &self.view;
        let turns = self.turns();
        let (w, h) = display_size(stored.0, stored.1, sar, turns);
        if v.sphere.is_some() {
            return Some(Placement { rect: [0.0, 0.0, size.x, size.y], turns, flip_h: v.flip_h, flip_v: v.flip_v, sphere: v.sphere, ..Default::default() });
        }
        let mut c = [v.edges[0], v.edges[1], 1.0 - v.edges[2], 1.0 - v.edges[3]];
        let (mut pw, mut ph) = (w * (c[2] - c[0]), h * (c[3] - c[1]));
        let want = CROPS[v.crop].1;
        if want > 0.0 {
            if pw / ph > want {
                let cut = (1.0 - ph * want / pw) * (c[2] - c[0]) / 2.0;
                (c[0], c[2]) = (c[0] + cut, c[2] - cut);
                pw = ph * want;
            } else {
                let cut = (1.0 - pw / want / ph) * (c[3] - c[1]) / 2.0;
                (c[1], c[3]) = (c[1] + cut, c[3] - cut);
                ph = pw / want;
            }
        }
        let ratio = match ASPECTS[v.aspect].1 {
            0.0 => pw / ph,
            r if r < 0.0 => size.x / size.y,
            r => r,
        };
        let (fw, fh) = if size.x / size.y > ratio { (size.y * ratio, size.y) } else { (size.x, size.x / ratio) };
        let (mut fw, mut fh) = (fw * v.zoom, fh * v.zoom);
        // An exact fit avoids a blurry extra pass when the size differs by rounding only.
        if (fw - size.x).abs() < 1.0 {
            fw = size.x;
        }
        if (fh - size.y).abs() < 1.0 {
            fh = size.y;
        }
        let at = (size - vec2(fw, fh)) / 2.0 + v.pan * vec2(fw, fh);
        Some(Placement { rect: [at.x.round(), at.y.round(), fw.round(), fh.round()], crop: c, turns, flip_h: v.flip_h, flip_v: v.flip_v, sphere: None })
    }

    /// Advances to the frame that is due and draws it into `rect`. `covered` is the height of the
    /// controls at the bottom; subtitles move out of their way. `between` draws what belongs over
    /// the picture but under the subtitles.
    pub fn show_picture(&mut self, ui: &mut Ui, rect: Rect, covered: f32, subs: bool, between: impl FnOnce(&Painter)) {
        let ppp = ui.ctx().pixels_per_point();
        let refresh = ui.input(|i| i.viewport().monitor_refresh_rate).filter(|r| (20.0..1000.0).contains(r)).unwrap_or(60.0) as f64;
        // A picture drawn now is seen half a refresh later on average.
        let (frame, wait) = self.player.frame(if self.set.vsync { 0.5 / refresh } else { 0.0 }, 0.2 / refresh);
        if let Some(f) = frame {
            self.screen.lock().take(f.frame);
        }
        if let Some(w) = wait {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(w));
        }
        let size = vec2((rect.width() * ppp).round(), (rect.height() * ppp).round());
        let Some(place) = self.placement(size) else { return between(ui.painter()) };
        let quality = Quality::from(&self.set);
        if quality.animated() && self.playing() {
            ui.ctx().request_repaint();
        }
        let stored = self.screen.lock().stored;
        let images = match self.session().filter(|s| subs && wanted(s)) {
            Some(s) if self.view.sphere.is_none() => {
                let now = s.clock.now();
                let scale = self.view.zoom.max(1.0);
                // Text stays inside the window when the picture is enlarged.
                let picture = if scale > 1.0 { [0.0, 0.0, size.x, size.y] } else { place.rect };
                self.overlay.show(Request {
                    session: s,
                    time: self.sub_delay.map(|d| now - d),
                    view: SubView { area: (size.x as u32, size.y as u32), picture, storage: stored, style: self.set.sub_style.clone() },
                })
            }
            _ => Arc::default(),
        };
        // Up as far as needed: below a wide picture there may be room enough already.
        let lowest = images.iter().filter_map(|i| i.floor).fold(0.0, f32::max);
        let lift = if covered > 0.0 { (lowest - (size.y - covered * ppp)).max(0.0) } else { 0.0 };
        let job = Job { quality, time: ui.input(|i| i.time) as f32, images, logo: self.logo(place.rect).filter(|_| subs), lift, place };
        let job = Arc::new(job);
        let callback = |over: bool| {
            let (screen, job) = (self.screen.clone(), job.clone());
            let paint = move |info: PaintCallbackInfo, _: &egui_glow::Painter| {
                let v = info.viewport_in_pixels();
                let area = [v.left_px, v.from_bottom_px, v.width_px, v.height_px];
                let mut s = screen.lock();
                if over { s.paint_over(area, &job) } else { s.paint(area, &job) }
            };
            ui.painter().add(PaintCallback { rect, callback: Arc::new(egui_glow::CallbackFn::new(paint)) });
        };
        callback(false);
        between(ui.painter());
        if !job.images.is_empty() || job.logo.is_some() {
            callback(true);
        }
    }

    fn logo(&self, pic: [f32; 4]) -> Option<Image> {
        type Kept = Option<(PathBuf, Option<Arc<crate::still::Still>>)>;
        let p = self.set.video_fx.logo.clone()?;
        let id = Id::unique("logo");
        let old = self.ctx.data(|d| d.get_temp::<Kept>(id)).flatten().filter(|k| k.0 == p);
        let (_, s) = old.unwrap_or_else(|| {
            let mut s = crate::still::load(&p, 1024);
            for x in s.iter_mut().flat_map(|s| s.rgba.chunks_exact_mut(4)) {
                let a = x[3] as u32;
                x[..3].iter_mut().for_each(|c| *c = (*c as u32 * a / 255) as u8);
            }
            let k = (p.clone(), s.map(Arc::new));
            self.ctx.data_mut(|d| d.insert_temp::<Kept>(id, Some(k.clone())));
            k
        });
        let s = s?;
        let w = pic[2] * 0.12;
        let h = w * s.h as f32 / s.w as f32;
        let m = pic[2] * 0.02;
        use std::hash::{Hash, Hasher};
        let mut k = std::hash::DefaultHasher::new();
        p.hash(&mut k);
        Some(Image { key: k.finish(), rect: [pic[0] + pic[2] - w - m, pic[1] + m, w, h], size: (s.w, s.h), rgba: Arc::new(s.rgba.clone()), opacity: self.set.video_fx.logo_opacity, floor: None })
    }

    pub fn font_families(&self) -> Arc<Vec<String>> {
        self.overlay.families()
    }
}
