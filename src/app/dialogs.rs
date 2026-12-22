//! Windows on top of everything: commands, jumping to a time, shortcuts, messages and so on.

use super::actions::{Action, keys_of, pretty};
use super::files::{Browser, Outcome};
use super::theme::{DANGER, GOOD, pal, text};
use super::widgets::*;
use super::{App, Pick, icons};
use crate::online::{self, Found};
use egui::*;
use parking_lot::Mutex;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Yes {
    ClearHistory,
    ResetSettings,
    ResetKeys,
}

pub enum Dialog {
    JumpTo(String),
    Palette(String, usize),
    Shortcuts(String),
    Messages,
    About,
    Files(Browser, Pick),
    Sure(&'static str, &'static str, Yes),
    Online(Box<Online>),
}

#[derive(Default)]
enum Search {
    #[default]
    Idle,
    Busy,
    Done(Vec<Found>),
    Failed(String),
}

pub struct Online {
    query: String,
    lang: String,
    state: Arc<Mutex<Search>>,
    /// The file that is being fetched, and what came of it.
    fetched: Arc<Mutex<Option<Result<std::path::PathBuf, String>>>>,
    fetching: Option<u64>,
}

impl Dialog {
    pub fn online(app: &App) -> Dialog {
        let e = app.list.current_entry();
        let lang = app.set.sub_languages.split([',', ' ']).find(|s| !s.is_empty()).unwrap_or("en").to_string();
        let query = e.map(|e| online::clean_title(&e.title)).unwrap_or_default();
        Dialog::Online(Box::new(Online { query, lang, state: Arc::default(), fetched: Arc::default(), fetching: None }))
    }
}

fn title(ui: &mut Ui, s: &str, close: &mut bool) {
    ui.horizontal(|ui| {
        ui.label(text(s, 18.0, 680.0).color(pal(ui).text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(icon_button(icons::X, "Close").size(16.0)).clicked() {
                *close = true;
            }
        });
    });
    ui.add_space(6.0);
}

/// How well `text` answers what was typed; lower is better.
pub fn rank(text: &str, query: &str) -> Option<usize> {
    let t = text.to_lowercase();
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    if let Some(i) = t.find(&q) {
        return Some(if i == 0 { 0 } else if t[..i].ends_with(' ') { 1 } else { 2 });
    }
    // Every word somewhere, in any order.
    if q.split_whitespace().all(|w| t.contains(w)) {
        return Some(3);
    }
    // The letters in order.
    let mut it = t.chars();
    q.chars().filter(|c| !c.is_whitespace()).all(|c| it.any(|x| x == c)).then_some(4)
}

impl App {
    pub fn show_dialog(&mut self, ui: &mut Ui) {
        let Some(mut d) = self.dialog.take() else { return };
        let ctx = ui.ctx().clone();
        let screen = ctx.content_rect();
        let p = pal(ui);
        // Darken what is behind and take its clicks.
        let back = Area::new(Id::unique("dialog back")).order(Order::Middle).fixed_pos(screen.min).show(&ctx, |ui| {
            let r = ui.allocate_rect(screen, Sense::click_and_drag());
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            r
        });
        let mut close = back.inner.clicked() && !matches!(d, Dialog::Files(..));
        let top = matches!(d, Dialog::Palette(..));
        let w = match d {
            Dialog::JumpTo(_) | Dialog::Sure(..) => 380.0,
            Dialog::About => 420.0,
            Dialog::Palette(..) => 560.0,
            Dialog::Online(_) => 640.0,
            _ => 780.0f32,
        }
        .min(screen.width() - 32.0);
        let h = (screen.height() - 90.0).min(620.0);
        let area = Area::new(Id::unique("dialog")).order(Order::Foreground).anchor(if top { Align2::CENTER_TOP } else { Align2::CENTER_CENTER }, vec2(0.0, if top { (screen.height() * 0.12).min(90.0) } else { 0.0 }));
        let mut next: Option<Dialog> = None;
        area.show(&ctx, |ui| {
            menu_frame(&p).corner_radius(16.0).inner_margin(18.0).show(ui, |ui| {
                ui.set_width(w - 36.0);
                match &mut d {
                    Dialog::JumpTo(s) => self.jump_dialog(ui, s, &mut close),
                    Dialog::Palette(s, i) => self.palette(ui, s, i, h, &mut close),
                    Dialog::Shortcuts(s) => self.shortcuts(ui, s, h, &mut close),
                    Dialog::Messages => self.messages(ui, h, &mut close),
                    Dialog::About => self.about(ui, &mut close),
                    Dialog::Sure(a, b, y) => {
                        title(ui, a, &mut close);
                        ui.label(text(*b, 13.5, 430.0).color(p.dim));
                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                            if button(ui, "", "Yes", Btn::Danger).clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                                self.confirmed(*y);
                                close = true;
                            }
                            if button(ui, "", "Cancel", Btn::Quiet).clicked() {
                                close = true;
                            }
                        });
                    }
                    Dialog::Online(o) => self.online(ui, o, h, &mut close),
                    Dialog::Files(b, what) => {
                        let t = b.ask.as_ref().map_or("Open", |a| a.title);
                        title(ui, t, &mut close);
                        ui.allocate_ui(vec2(ui.available_width(), h - 60.0), |ui| {
                            let out = b.show(ui, None, 52.0);
                            let out = b.footer(ui).or(out);
                            match out {
                                Some(Outcome::Open(v)) => {
                                    // Saving over a file needs a second look; the name field shows it.
                                    let what = *what;
                                    let _ = self.picks.0.send((what, v));
                                    close = true;
                                }
                                Some(Outcome::Cancel) => close = true,
                                _ => {}
                            }
                        });
                    }
                }
            });
        });
        if let Some(n) = next.take().or_else(|| self.dialog.take()) {
            // An action opened another one.
            self.dialog = Some(n);
        } else if !close {
            self.dialog = Some(d);
        }
    }

    fn confirmed(&mut self, y: Yes) {
        match y {
            Yes::ClearHistory => {
                self.history.items.clear();
                self.history.dirty = true;
            }
            Yes::ResetSettings => {
                let keep = std::mem::take(&mut self.set.keys);
                self.set = crate::settings::Settings { keys: keep, ..Default::default() };
            }
            Yes::ResetKeys => self.set.keys.clear(),
        }
    }

    fn jump_dialog(&mut self, ui: &mut Ui, s: &mut String, close: &mut bool) {
        title(ui, "Go to a time", close);
        let d = self.player.duration();
        let r = ui.add(field(s).hint_text("1:23:45, 90, 5m or 50%").desired_width(f32::INFINITY).font(FontId::proportional(16.0)));
        if s.is_empty() && !r.has_focus() {
            r.request_focus();
        }
        let t = parse_time(s, d).filter(|t| d.is_none_or(|d| *t <= d));
        let p = pal(ui);
        let l = match t {
            _ if s.is_empty() => d.map(|d| format!("The length is {}", clock(d))).unwrap_or_default(),
            Some(t) => format!("→ {}", clock(t)),
            None => "That is not a time in this media".into(),
        };
        ui.label(text(l, 12.5, 450.0).color(p.faint));
        ui.add_space(8.0);
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            let go = button_opt(ui, "", "Go", Btn::Primary, t.is_some()).clicked() || ui.input(|i| i.key_pressed(Key::Enter));
            if let (true, Some(t)) = (go, t) {
                self.seek_to(t);
                *close = true;
            }
        });
    }

    fn palette(&mut self, ui: &mut Ui, s: &mut String, at: &mut usize, h: f32, close: &mut bool) {
        let p = pal(ui);
        let (down, up, enter) = ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::ArrowUp), i.key_pressed(Key::Enter)));
        let r = ui.add(field(s).hint_text("What do you want to do?").desired_width(f32::INFINITY).font(FontId::proportional(16.0)));
        if !r.has_focus() {
            r.request_focus();
        }
        if r.changed() {
            *at = 0;
        }
        let mut v: Vec<(usize, Action)> = Action::ALL.iter().filter(|a| **a != Action::CommandPalette).filter_map(|a| rank(&format!("{} {}", a.label(), a.group()), s).map(|k| (k, *a))).collect();
        v.sort_by_key(|x| x.0);
        // Letters scattered over a name only count when nothing fits better.
        if v.first().is_some_and(|x| x.0 < 4) {
            v.retain(|x| x.0 < 4);
        }
        *at = (*at + down as usize).min(v.len().saturating_sub(1)).saturating_sub(up as usize);
        ui.add_space(6.0);
        let mut run = None;
        ScrollArea::vertical().min_scrolled_height((h - 90.0).min(400.0)).max_height((h - 90.0).min(400.0)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(ui.available_width());
            for (i, (_, a)) in v.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width() - 6.0, 36.0), Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, a.label()));
                if i == *at {
                    ui.painter().rect_filled(r, 8.0, p.accent.gamma_multiply(0.18));
                    if down || up {
                        ui.scroll_to_rect(r, None);
                    }
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 8.0, p.hover);
                }
                put_text(ui.painter(), r.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, a.label(), 13.5, 520.0, p.text, r.width() - 190.0);
                let k = keys_of(&self.set.keys, *a).first().map(|k| pretty(k)).unwrap_or_default();
                put_text(ui.painter(), r.right_center() - vec2(12.0, 0.0), Align2::RIGHT_CENTER, &k, 12.0, 520.0, p.dim, 150.0);
                let kw = line(ui.painter(), &k, 12.0, 520.0, p.dim, 150.0).size().x;
                put_text(ui.painter(), r.right_center() - vec2(if kw > 0.0 { kw + 26.0 } else { 12.0 }, 0.0), Align2::RIGHT_CENTER, a.group(), 11.5, 430.0, p.faint, 90.0);
                if resp.clicked() || enter && i == *at {
                    run = Some(*a);
                }
            }
            if v.is_empty() {
                ui.label(text("No command of that name.", 13.0, 450.0).color(p.faint));
            }
        });
        if let Some(a) = run {
            *close = true;
            self.act(a);
        }
    }

    fn shortcuts(&mut self, ui: &mut Ui, s: &mut String, h: f32, close: &mut bool) {
        title(ui, "Keyboard shortcuts", close);
        let p = pal(ui);
        ui.horizontal(|ui| {
            ui.add(field(s).hint_text("Search").desired_width(220.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, icons::KEYBOARD, "Change them", Btn::Normal).clicked() {
                    self.go(super::Page::Settings);
                    self.prefs.show_keys();
                    *close = true;
                }
            });
        });
        ui.add_space(6.0);
        ScrollArea::vertical().min_scrolled_height(h - 110.0).max_height(h - 110.0).auto_shrink([false, true]).show(ui, |ui| {
            let mut groups: Vec<&str> = vec![];
            for a in Action::ALL {
                if !groups.contains(&a.group()) {
                    groups.push(a.group());
                }
            }
            for g in groups {
                let v: Vec<Action> = Action::ALL.iter().copied().filter(|a| a.group() == g && !keys_of(&self.set.keys, *a).is_empty() && rank(&format!("{} {}", a.label(), g), s).is_some_and(|r| r < 4)).collect();
                if v.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                caption(ui, g);
                let cols = if ui.available_width() > 560.0 { 2 } else { 1 };
                let w = ui.available_width() / cols as f32 - 12.0;
                for row in v.chunks(cols) {
                    ui.horizontal(|ui| {
                        for a in row {
                            let (r, _) = ui.allocate_exact_size(vec2(w, 28.0), Sense::hover());
                            put_text(ui.painter(), r.left_center(), Align2::LEFT_CENTER, a.label(), 13.0, 460.0, p.text, w - 150.0);
                            let mut x = r.right();
                            for k in keys_of(&self.set.keys, *a).iter().take(2).rev() {
                                x -= keycap(ui, pos2(x, r.center().y), &pretty(k)) + 6.0;
                            }
                        }
                    });
                }
            }
            ui.add_space(6.0);
            ui.label(text("The digits 0 to 9 jump to tenths of the media. The mouse wheel changes the volume, with Shift it seeks and with Ctrl it zooms.", 12.5, 430.0).color(p.faint));
        });
    }

    fn messages(&mut self, ui: &mut Ui, h: f32, close: &mut bool) {
        title(ui, "Messages", close);
        let p = pal(ui);
        let lines = crate::logging::lines();
        ui.horizontal(|ui| {
            if button(ui, icons::COPY, "Copy all", Btn::Normal).clicked() {
                let s: String = lines.iter().map(|l| format!("[{:.3}] {} {}: {}\n", l.at, l.level, l.from, l.text)).collect();
                ui.ctx().copy_text(s);
            }
            if button(ui, icons::BROOM, "Clear", Btn::Quiet).clicked() {
                crate::logging::clear();
            }
        });
        ui.add_space(6.0);
        ScrollArea::vertical().min_scrolled_height(h - 110.0).max_height(h - 110.0).auto_shrink([false, false]).stick_to_bottom(true).show_rows(ui, 19.0, lines.len(), |ui, rows| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for l in &lines[rows] {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 19.0), Sense::hover());
                let c = match l.level {
                    log::Level::Error => DANGER,
                    log::Level::Warn => Color32::from_rgb(235, 170, 60),
                    log::Level::Info => p.text,
                    _ => p.faint,
                };
                let x = r.left();
                put_text(ui.painter(), pos2(x, r.center().y), Align2::LEFT_CENTER, &format!("{:.2}", l.at), 11.5, 450.0, p.faint, 60.0);
                put_text(ui.painter(), pos2(x + 62.0, r.center().y), Align2::LEFT_CENTER, &l.from, 11.5, 520.0, p.dim, 110.0);
                put_text(ui.painter(), pos2(x + 178.0, r.center().y), Align2::LEFT_CENTER, &l.text, 11.5, 450.0, c, r.width() - 182.0);
            }
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }

    fn about(&mut self, ui: &mut Ui, close: &mut bool) {
        title(ui, "About", close);
        let p = pal(ui);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(96.0, 92.0), Sense::hover());
            super::home::cone(ui.painter(), r.center(), 84.0);
            ui.label(text("VLC Rust Edition", 20.0, 700.0).color(p.text));
            ui.label(text(format!("Version {}  ·  FFmpeg {}", env!("CARGO_PKG_VERSION"), crate::ff::version()), 12.5, 450.0).color(p.dim));
            ui.add_space(8.0);
            ui.label(text("A media player in Rust with the features of VLC and an interface of its own. It is not made or endorsed by VideoLAN.", 12.5, 430.0).color(p.faint));
            ui.add_space(4.0);
            ui.label(text("Fonts: Inter (OFL). Icons: Phosphor (MIT). Decoding: FFmpeg (LGPL or GPL).", 12.0, 430.0).color(p.faint));
            let d = self.screen.lock().driver.clone();
            if !d.is_empty() {
                ui.label(text(format!("Graphics: {d}"), 12.0, 430.0).color(p.faint));
            }
            ui.add_space(10.0);
            let asking = Id::unique("asking for a newer version");
            let known = self.newer.lock().clone();
            if known.is_some() {
                ui.data_mut(|d| d.remove::<bool>(asking));
            }
            let busy = ui.data(|d| d.get_temp::<bool>(asking)).unwrap_or(false);
            let page = env!("CARGO_PKG_REPOSITORY");
            let (icon, label) = if busy { (icons::ARROWS_CLOCKWISE, "Looking…") } else { (icons::ARROWS_CLOCKWISE, "Look for a newer version") };
            // As wide as it was the last time, so that it sits in the middle.
            let wide = Id::unique("width of the buttons");
            let w = ui.data(|d| d.get_temp::<f32>(wide)).unwrap_or(356.0);
            ui.allocate_ui(vec2(w, 36.0), |ui| {
                let row = ui.horizontal(|ui| {
                    if let Some(Ok(Some(v))) = &known {
                        if button(ui, icons::DOWNLOAD_SIMPLE, &format!("Get version {v}"), Btn::Primary).clicked() {
                            ui.ctx().open_url(OpenUrl::new_tab(format!("{page}/releases/latest")));
                        }
                    } else if button_opt(ui, icon, label, Btn::Normal, !busy).clicked() {
                        ui.data_mut(|d| d.insert_temp(asking, true));
                        *self.newer.lock() = None;
                        let (to, ctx) = (self.newer.clone(), ui.ctx().clone());
                        std::thread::spawn(move || {
                            *to.lock() = Some(online::newer_version());
                            ctx.request_repaint();
                        });
                    }
                    if button(ui, icons::ARROW_SQUARE_OUT, "Project page", Btn::Normal).clicked() {
                        ui.ctx().open_url(OpenUrl::new_tab(page));
                    }
                    ui.min_rect().width()
                });
                ui.data_mut(|d| d.insert_temp(wide, row.inner));
            });
            match &known {
                Some(Ok(None)) => _ = ui.label(text("This is the newest version.", 12.5, 450.0).color(p.dim)),
                Some(Err(e)) => _ = ui.label(text(e, 12.5, 450.0).color(p.dim)),
                _ => {}
            }
        });
    }

    fn online(&mut self, ui: &mut Ui, o: &mut Online, h: f32, close: &mut bool) {
        title(ui, "Subtitles from OpenSubtitles.com", close);
        let p = pal(ui);
        if self.set.opensubtitles_key.trim().is_empty() {
            ui.label(text("OpenSubtitles asks every program for a key. It is free: make an account, choose “API consumers” in your profile and create one.", 13.0, 430.0).color(p.dim));
            ui.add_space(6.0);
            let r = ui.add(field(&mut o.query).id_salt("key").hint_text("Paste the key here").desired_width(f32::INFINITY));
            if r.changed() && o.query.len() > 60 {
                o.query.truncate(60);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if button_opt(ui, "", "Save the key", Btn::Primary, o.query.trim().len() > 20).clicked() {
                    self.set.opensubtitles_key = o.query.trim().to_string();
                    o.query = self.list.current_entry().map(|e| online::clean_title(&e.title)).unwrap_or_default();
                }
                if button(ui, icons::ARROW_SQUARE_OUT, "Open the page", Btn::Normal).clicked() {
                    ui.ctx().open_url(OpenUrl::new_tab("https://www.opensubtitles.com/consumers"));
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            let r = ui.add(field(&mut o.query).hint_text("Name of the film or series").desired_width((ui.available_width() - 190.0).max(120.0)));
            ui.add(field(&mut o.lang).hint_text("en").desired_width(48.0)).on_hover_text("Languages, such as en or bn,en");
            let go = button_opt(ui, icons::MAGNIFYING_GLASS, "Search", Btn::Primary, !o.query.trim().is_empty()).clicked() || r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if go && !matches!(*o.state.lock(), Search::Busy) {
                *o.state.lock() = Search::Busy;
                let (st, q, l, key) = (o.state.clone(), o.query.clone(), o.lang.clone(), self.set.opensubtitles_key.clone());
                let file = self.list.current_entry().and_then(|e| e.path());
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let r = online::search(&key, &q, &l, file.as_deref());
                    *st.lock() = match r {
                        Ok(v) => Search::Done(v),
                        Err(e) => Search::Failed(e),
                    };
                    ctx.request_repaint();
                });
            }
        });
        ui.add_space(8.0);
        if let Some(r) = o.fetched.lock().take() {
            o.fetching = None;
            match r {
                Ok(f) => {
                    self.add_subtitles(&f);
                    *close = true;
                }
                Err(e) => self.complain(format!("The subtitles could not be fetched: {e}")),
            }
        }
        let st = o.state.lock();
        match &*st {
            Search::Idle => {}
            Search::Busy => {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0), Sense::hover());
                spinner(ui, r.center(), 14.0, p.accent);
            }
            Search::Failed(e) => {
                ui.label(text(e, 13.0, 450.0).color(DANGER));
            }
            Search::Done(v) if v.is_empty() => {
                ui.label(text("Nothing found. Try fewer words, or another language.", 13.0, 450.0).color(p.faint));
            }
            Search::Done(v) => {
                ScrollArea::vertical().min_scrolled_height(h - 150.0).max_height(h - 150.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for f in v {
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width() - 6.0, 46.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(r, 8.0, p.hover);
                        }
                        put_text(ui.painter(), r.left_center() + vec2(12.0, -8.0), Align2::LEFT_CENTER, &f.release, 13.0, 520.0, p.text, r.width() - 130.0);
                        let s = format!("{}  ·  {}  ·  {} downloads{}", f.lang, f.title, f.downloads, if f.sdh { "  ·  for the hard of hearing" } else { "" });
                        put_text(ui.painter(), r.left_center() + vec2(12.0, 9.0), Align2::LEFT_CENTER, &s, 11.5, 430.0, p.faint, r.width() - 130.0);
                        if f.exact {
                            put_text(ui.painter(), r.right_center() - vec2(12.0, 0.0), Align2::RIGHT_CENTER, "Fits this file", 11.5, 600.0, GOOD, 110.0);
                        }
                        if o.fetching == Some(f.id) {
                            spinner(ui, r.right_center() - vec2(24.0, 0.0), 8.0, p.accent);
                        } else if resp.clicked() && o.fetching.is_none() {
                            o.fetching = Some(f.id);
                            let (id, key, out) = (f.id, self.set.opensubtitles_key.clone(), o.fetched.clone());
                            let near = self.list.current_entry().and_then(|e| e.path());
                            let lang = f.lang.clone();
                            let ctx = ui.ctx().clone();
                            std::thread::spawn(move || {
                                *out.lock() = Some(online::download(&key, id, near.as_deref(), &lang));
                                ctx.request_repaint();
                            });
                        }
                    }
                });
            }
        }
    }

    /// Notices at the bottom.
    pub fn show_toasts(&mut self, ui: &mut Ui, bottom: f32) {
        let p = pal(ui);
        let screen = ui.ctx().content_rect();
        let mut y = screen.bottom() - bottom;
        let mut todo = None;
        let paint = ui.ctx().layer_painter(LayerId::new(Order::Foreground, Id::unique("toasts")));
        for (i, t) in self.toasts.iter().enumerate().rev().take(4) {
            let ow = t.offer.as_ref().map_or(0.0, |o| line(&paint, o.0, 13.0, 620.0, p.accent, 160.0).size().x + 26.0);
            let g = line(&paint, &t.text, 13.0, 480.0, p.text, (screen.width() - 120.0 - ow).min(560.0));
            let r = Rect::from_min_size(pos2(screen.left() + 20.0, y - 44.0), vec2(g.size().x + 52.0 + ow + 26.0, 44.0));
            y -= 52.0;
            let id = Id::unique(("toast", i));
            Area::new(id).order(Order::Foreground).fixed_pos(r.min).show(ui.ctx(), |ui| {
                let (r, _) = ui.allocate_exact_size(r.size(), Sense::hover());
                ui.painter().add(Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(110) }.as_shape(r, 12.0));
                ui.painter().rect_filled(r, 12.0, p.raised);
                ui.painter().rect_stroke(r, 12.0, Stroke::new(1.0, p.line), StrokeKind::Inside);
                put_icon(ui.painter(), r.left_center() + vec2(22.0, 0.0), if t.bad { icons::WARNING_CIRCLE } else { icons::CHECK_CIRCLE }, 18.0, false, if t.bad { DANGER } else { p.accent });
                put_text(ui.painter(), r.left_center() + vec2(40.0, 0.0), Align2::LEFT_CENTER, &t.text, 13.0, 480.0, p.text, g.size().x + 2.0);
                if let Some((l, _)) = &t.offer {
                    let b = Rect::from_min_max(pos2(r.right() - ow - 28.0, r.top() + 6.0), pos2(r.right() - 32.0, r.bottom() - 6.0));
                    let resp = ui.interact(b, id.with("offer"), Sense::click());
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, *l));
                    if resp.hovered() {
                        ui.painter().rect_filled(b, 8.0, p.hover);
                    }
                    put_text(ui.painter(), b.center(), Align2::CENTER_CENTER, l, 13.0, 620.0, p.accent, 160.0);
                    if resp.clicked() {
                        todo = Some((i, true));
                    }
                }
                let b = Rect::from_center_size(r.right_center() - vec2(18.0, 0.0), Vec2::splat(26.0));
                let x = ui.interact(b, id.with("x"), Sense::click());
                put_icon(ui.painter(), b.center(), icons::X, 12.0, false, if x.hovered() { p.text } else { p.faint });
                if x.clicked() {
                    todo = Some((i, false));
                }
            });
        }
        if let Some((i, yes)) = todo {
            let t = self.toasts.remove(i);
            if let (true, Some((_, o))) = (yes, t.offer) {
                self.accept(o);
            }
        }
    }
}

/// Draws a key, ending at `right`. Returns its width.
pub fn keycap(ui: &Ui, right: Pos2, s: &str) -> f32 {
    let p = pal(ui);
    let g = line(ui.painter(), s, 11.5, 580.0, p.text, 200.0);
    let w = (g.size().x + 14.0).max(24.0);
    let r = Rect::from_min_max(pos2(right.x - w, right.y - 11.0), pos2(right.x, right.y + 11.0));
    ui.painter().rect_filled(r, 6.0, p.raised);
    ui.painter().rect_stroke(r, 6.0, Stroke::new(1.0, p.line), StrokeKind::Inside);
    put_text(ui.painter(), r.center(), Align2::CENTER_CENTER, s, 11.5, 580.0, p.text, 200.0);
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_found() {
        assert_eq!(rank("Full screen", "full"), Some(0));
        assert_eq!(rank("Next audio track", "audio"), Some(1));
        assert_eq!(rank("Next audio track", "track next"), Some(3));
        assert_eq!(rank("Take a snapshot", "snpsht"), Some(4));
        assert_eq!(rank("Mute", "xyz"), None);
    }
}
