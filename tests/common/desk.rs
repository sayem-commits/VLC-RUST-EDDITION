//! The whole interface on a screen in memory, driven by made-up mouse and keyboard events.

use super::screen::Screen;
use eframe::egui_glow::Painter;
use eframe::glow::{self, HasContext as _};
use egui::*;
use std::path::Path;
use std::time::{Duration, Instant};
use vlcr::app::App;
use vlcr::app::history::History;
use vlcr::settings::Settings;

pub struct Desk {
    pub ctx: Context,
    pub app: App,
    painter: Painter,
    pub screen: Screen,
    pub ppp: f32,
    start: Instant,
    events: Vec<Event>,
    modifiers: Modifiers,
    pub fullscreen: bool,
    pub at: Pos2,
    /// Commands for the window, except those carried out here.
    pub commands: Vec<ViewportCommand>,
    pub copied: String,
    /// Time each frame took, without the drawing by the software renderer.
    pub cost: Vec<Duration>,
    dropped: Vec<std::sync::Arc<dyn DroppedFile + Send + Sync>>,
}

impl Desk {
    pub fn open(w: usize, h: usize, ppp: f32, set: Settings, history: History) -> Option<Desk> {
        let screen = Screen::open(w, h)?;
        let ctx = Context::default();
        ctx.add_font_provider(std::sync::Arc::new(egui_system_font_provider::SystemFontProvider::new()));
        let painter = Painter::new(screen.gl.clone(), "", None, false).unwrap();
        let mut app = App::new(&ctx, screen.gl.clone(), set, history);
        app.offline = true;
        vlcr::app::system::QUIET.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut d = Desk { ctx, app, painter, screen, ppp, start: Instant::now(), events: vec![], modifiers: Modifiers::NONE, fullscreen: false, at: pos2(-1.0, -1.0), commands: vec![], copied: String::new(), cost: vec![], dropped: vec![] };
        d.frames(3);
        Some(d)
    }

    pub fn size(&self) -> Vec2 {
        vec2(self.screen.w as f32, self.screen.h as f32) / self.ppp
    }

    /// Runs and draws one frame.
    pub fn frame(&mut self) {
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size())), time: Some(self.start.elapsed().as_secs_f64()), events: std::mem::take(&mut self.events), focused: true, ..Default::default() };
        raw.dropped_files = std::mem::take(&mut self.dropped);
        raw.max_texture_side = Some(4096);
        let v = raw.viewports.entry(ViewportId::ROOT).or_default();
        v.native_pixels_per_point = Some(self.ppp);
        v.inner_rect = raw.screen_rect;
        v.outer_rect = raw.screen_rect;
        v.monitor_size = Some(vec2(1920.0, 1080.0));
        v.fullscreen = Some(self.fullscreen);
        v.maximized = Some(false);
        v.focused = Some(true);
        let t = Instant::now();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic();
            app.frame(ui);
        });
        for c in out.viewport_output[&ViewportId::ROOT].commands.clone() {
            match c {
                ViewportCommand::Fullscreen(f) => self.fullscreen = f,
                c => self.commands.push(c),
            }
        }
        for c in &out.platform_output.commands {
            if let OutputCommand::CopyText(t) = c {
                self.copied = t.clone();
            }
        }
        let shapes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        self.cost.push(t.elapsed());
        unsafe {
            self.screen.gl.disable(glow::SCISSOR_TEST);
            self.screen.gl.viewport(0, 0, self.screen.w as i32, self.screen.h as i32);
        }
        self.screen.clear();
        let size = [self.screen.w as u32, self.screen.h as u32];
        self.painter.paint_and_update_textures(size, out.pixels_per_point, &shapes, &mut out.textures_delta);
    }
    pub fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }
    /// Goes on for some seconds, as fast as a display would.
    pub fn run(&mut self, secs: f64) {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        while Instant::now() < end {
            let t = Instant::now();
            self.frame();
            std::thread::sleep(Duration::from_millis(16).saturating_sub(t.elapsed()));
        }
    }
    /// Goes on until `f` is true. Panics after 20 seconds.
    pub fn until(&mut self, what: &str, f: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f(&self.app) {
            if Instant::now() > end {
                let a = &self.app;
                let p = &a.player;
                panic!("never happened: {what}; at {:.2} of {:?}, item {:?} of {}, paused {}, ended {}, ready {}, page {:?}, error {:?}", p.position(), p.duration(), a.list.current_index(), a.list.items.len(), p.paused(), a.ended, p.is_ready(), a.page, a.error);
            }
            self.run(0.02);
        }
    }

    pub fn move_to(&mut self, p: Pos2) {
        self.at = p;
        self.events.push(Event::PointerMoved(p));
        self.frame();
    }
    pub fn button(&mut self, b: PointerButton, down: bool) {
        self.events.push(Event::PointerButton { pos: self.at, button: b, pressed: down, modifiers: self.modifiers });
        self.frame();
    }
    pub fn click(&mut self, p: Pos2) {
        self.move_to(p);
        self.frame();
        self.button(PointerButton::Primary, true);
        self.button(PointerButton::Primary, false);
        self.frames(2);
    }
    pub fn right_click(&mut self, p: Pos2) {
        self.move_to(p);
        self.button(PointerButton::Secondary, true);
        self.button(PointerButton::Secondary, false);
        self.frames(3);
    }
    pub fn drag(&mut self, a: Pos2, b: Pos2) {
        self.move_to(a);
        self.button(PointerButton::Primary, true);
        for i in 1..=8 {
            self.move_to(a + (b - a) * i as f32 / 8.0);
        }
        self.button(PointerButton::Primary, false);
        self.frame();
    }
    pub fn wheel(&mut self, y: f32) {
        self.events.push(Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, y), phase: TouchPhase::Move, source: MouseWheelSource::Wheel, modifiers: self.modifiers });
        self.frames(2);
    }
    /// Presses keys written like "Ctrl+Shift+A".
    pub fn key(&mut self, s: &str) {
        let (m, k) = vlcr::app::actions::parse(s).unwrap();
        let m = if m.command { m | Modifiers::CTRL } else { m };
        self.modifiers = m;
        self.events.push(Event::ModifiersChanged(m));
        for pressed in [true, false] {
            self.events.push(Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: m });
            self.frame();
        }
        self.modifiers = Modifiers::NONE;
        self.events.push(Event::ModifiersChanged(Modifiers::NONE));
        self.frame();
    }
    pub fn text(&mut self, s: &str) {
        self.events.push(Event::Text(s.into()));
        self.frames(2);
    }
    #[allow(dead_code)]
    pub fn paste(&mut self, s: &str) {
        self.events.push(Event::Paste(s.into()));
        self.frames(2);
    }

    /// Saves what is on the screen, if the variable UI_SHOTS names a folder.
    #[allow(dead_code)]
    pub fn shot(&mut self, name: &str) {
        if let Some(d) = std::env::var_os("UI_SHOTS") {
            self.save(&Path::new(&d).join(format!("{name}.png")));
        }
    }
    pub fn save(&self, p: &Path) {
        use vlcr::ff::{Frame, ImageFormat, encode_image, sys::AVPixelFormat};
        let (w, h) = (self.screen.w, self.screen.h);
        let mut f = Frame::video(AVPixelFormat::AV_PIX_FMT_RGBA, w as i32, h as i32).unwrap();
        let (d, st) = f.plane_mut(0, h).unwrap();
        for (y, row) in self.screen.pixels().chunks_exact(w * 4).enumerate() {
            d[y * st..][..w * 4].copy_from_slice(row);
            d[y * st..][..w * 4].iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        }
        std::fs::write(p, encode_image(&f, ImageFormat::Png, 90).unwrap()).unwrap();
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.app.player.stop();
        self.app.screen.lock().destroy();
        self.painter.destroy();
    }
}
