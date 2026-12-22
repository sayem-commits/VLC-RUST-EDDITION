//! Browsing folders, both as a page and as a file dialog where the system has none.

use super::home::{CardLook, card_view, columns, kind_icon, page_title};
use super::system::{Ask, Mode};
use super::theme::pal;
use super::theme::text;
use super::widgets::*;
use super::{App, icons};
use crate::playlist::{ext_of, is_image, is_media, is_playlist, natural};
use crate::settings::{home, user_dir};
use egui::*;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone)]
struct Item {
    path: PathBuf,
    name: String,
    dir: bool,
    size: u64,
    time: Option<SystemTime>,
}

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Name,
    Newest,
    Size,
}

pub struct Browser {
    pub dir: PathBuf,
    items: Vec<Item>,
    error: Option<String>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    filter: String,
    order: Order,
    grid: bool,
    pub ask: Option<Ask>,
    chosen: Vec<PathBuf>,
    name: String,
    typed: Option<String>,
    loaded: bool,
}

pub enum Outcome {
    Open(Vec<PathBuf>),
    Queue(Vec<PathBuf>),
    Cancel,
}

fn human_time(t: Option<SystemTime>) -> String {
    let s = t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    if s == 0 { String::new() } else { super::history::ago(s) }
}

impl Browser {
    pub fn new(dir: PathBuf) -> Browser {
        Browser { dir, items: vec![], error: None, back: vec![], forward: vec![], filter: String::new(), order: Order::Name, grid: true, ask: None, chosen: vec![], name: String::new(), typed: None, loaded: false }
    }
    pub fn picker(ask: Ask) -> Browser {
        Browser { name: ask.name.clone(), grid: false, ask: Some(ask.clone()), ..Browser::new(ask.dir) }
    }

    pub fn refresh(&mut self) {
        self.loaded = true;
        self.error = None;
        self.items.clear();
        let ask = self.ask.clone();
        let want = |p: &Path| match &ask {
            None => is_media(p) || is_playlist(p) || is_image(p) || ext_of(p) == "iso",
            Some(a) if a.mode == Mode::Folder => false,
            Some(a) => a.ext.is_empty() || a.ext.contains(&ext_of(p).as_str()),
        };
        match std::fs::read_dir(&self.dir) {
            Err(e) => self.error = Some(e.to_string()),
            Ok(l) => {
                for e in l.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let path = e.path();
                    let dir = path.is_dir();
                    if name.starts_with('.') || name.starts_with('$') || !(dir || want(&path)) {
                        continue;
                    }
                    // Follows links, unlike what the folder itself knows.
                    let m = std::fs::metadata(&path).ok();
                    self.items.push(Item { path, name, dir, size: m.as_ref().map_or(0, |m| m.len()), time: m.and_then(|m| m.modified().ok()) });
                }
            }
        }
        self.sort();
    }
    fn sort(&mut self) {
        let o = self.order;
        self.items.sort_by(|a, b| {
            b.dir.cmp(&a.dir).then_with(|| match o {
                Order::Newest => b.time.cmp(&a.time),
                Order::Size => b.size.cmp(&a.size),
                Order::Name => std::cmp::Ordering::Equal,
            }).then_with(|| natural(&a.name, &b.name))
        });
    }
    pub fn go(&mut self, d: PathBuf) {
        let old = std::mem::replace(&mut self.dir, d);
        if old != self.dir {
            self.back.push(old);
            self.forward.clear();
        }
        self.enter();
    }
    fn enter(&mut self) {
        self.filter.clear();
        self.chosen.clear();
        self.typed = None;
        self.refresh();
    }

    fn places(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let mut v = vec![(icons::HOUSE, "Home folder".to_string(), home())];
        for (i, n, k) in [(icons::FILM_REEL, "Videos", "videos"), (icons::MUSIC_NOTES, "Music", "music"), (icons::IMAGES, "Pictures", "pictures"), (icons::DOWNLOAD_SIMPLE, "Downloads", "download")] {
            let d = user_dir(k);
            if d != home() {
                v.push((i, n.into(), d));
            }
        }
        v.push((icons::HARD_DRIVE, "Computer".into(), PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" })));
        for (n, d) in super::system::volumes() {
            v.push((icons::USB, n, d));
        }
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.horizontal_wrapped(|ui| {
            for (icon, n, d) in v {
                let on = self.dir == d;
                let g = line(ui.painter(), &n, 12.5, 550.0, p.text, 200.0);
                let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 44.0, 30.0), Sense::click());
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &n));
                ui.painter().rect_filled(r, 15.0, if on { p.accent.gamma_multiply(0.2) } else if resp.hovered() { p.hover } else { p.raised });
                let c = if on { p.accent } else { p.text };
                put_icon(ui.painter(), r.left_center() + vec2(18.0, 0.0), icon, 15.0, false, c);
                put_text(ui.painter(), r.left_center() + vec2(32.0, 0.0), Align2::LEFT_CENTER, &n, 12.5, 550.0, c, 200.0);
                if resp.clicked() {
                    self.go(d);
                }
            }
        });
    }

    fn bar(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if ui.add(icon_button(icons::ARROW_LEFT, "Back").size(17.0).enabled(!self.back.is_empty())).clicked()
                && let Some(d) = self.back.pop()
            {
                self.forward.push(std::mem::replace(&mut self.dir, d));
                self.enter();
            }
            if ui.add(icon_button(icons::ARROW_RIGHT, "Forward").size(17.0).enabled(!self.forward.is_empty())).clicked()
                && let Some(d) = self.forward.pop()
            {
                self.back.push(std::mem::replace(&mut self.dir, d));
                self.enter();
            }
            if ui.add(icon_button(icons::ARROW_UP, "Up").size(17.0).enabled(self.dir.parent().is_some())).clicked()
                && let Some(d) = self.dir.parent()
            {
                self.go(d.to_path_buf());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if self.ask.is_none() && ui.add(icon_button(if self.grid { icons::LIST_BULLETS } else { icons::GRID_FOUR }, if self.grid { "Show as a list" } else { "Show pictures" }).size(17.0)).clicked() {
                    self.grid = !self.grid;
                }
                let b = ui.add(icon_button(icons::SORT_ASCENDING, "Sort").size(17.0));
                popup(&b, PopupCloseBehavior::CloseOnClick).align(RectAlign::BOTTOM_END).show(|ui| {
                    for (l, o) in [("By name", Order::Name), ("Newest first", Order::Newest), ("Largest first", Order::Size)] {
                        if ui.add(item("", l).on(self.order == o)).clicked() {
                            self.order = o;
                            self.sort();
                        }
                    }
                });
                ui.add(field(&mut self.filter).hint_text("Search").desired_width(130.0));
                ui.add_space(6.0);
                // The path, as buttons or, after a click on the free part, as text.
                let w = ui.available_width();
                ui.allocate_ui_with_layout(vec2(w, 32.0), Layout::left_to_right(Align::Center), |ui| {
                    if let Some(t) = &mut self.typed {
                        let r = ui.add(field(t).desired_width(w - 6.0));
                        if !r.has_focus() && !r.lost_focus() {
                            r.request_focus();
                        }
                        if r.lost_focus() {
                            let d = PathBuf::from(t.trim());
                            self.typed = None;
                            if ui.input(|i| i.key_pressed(Key::Enter)) && d.is_dir() {
                                self.go(d);
                            }
                        }
                        return;
                    }
                    let mut parts: Vec<PathBuf> = self.dir.ancestors().map(Path::to_path_buf).collect();
                    parts.reverse();
                    // Drop the first ones if there is not enough room.
                    let name = |d: &Path| d.file_name().map_or_else(|| d.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
                    let width = |d: &Path| line(ui.painter(), &name(d), 13.0, 500.0, p.text, 180.0).size().x + 26.0;
                    let mut from = parts.len();
                    let mut room = w - 40.0;
                    while from > 0 && room - width(&parts[from - 1]) > 0.0 {
                        from -= 1;
                        room -= width(&parts[from]);
                    }
                    let mut go = None;
                    for (i, d) in parts.iter().enumerate().skip(from.min(parts.len() - 1)) {
                        let last = i + 1 == parts.len();
                        let n = name(d);
                        let g = line(ui.painter(), &n, 13.0, 500.0, p.text, 180.0);
                        let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 12.0, 28.0), Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(r, 7.0, p.hover);
                        }
                        put_text(ui.painter(), r.center(), Align2::CENTER_CENTER, &n, 13.0, if last { 620.0 } else { 480.0 }, if last { p.text } else { p.dim }, 180.0);
                        if !last {
                            let (r, _) = ui.allocate_exact_size(vec2(12.0, 28.0), Sense::hover());
                            put_icon(ui.painter(), r.center(), icons::CARET_RIGHT, 10.0, false, p.faint);
                        }
                        if resp.clicked() {
                            go = Some(d.clone());
                        }
                    }
                    let (_, free) = ui.allocate_exact_size(vec2(ui.available_width().max(1.0), 28.0), Sense::click());
                    if free.on_hover_cursor(CursorIcon::Text).on_hover_text("Click to type a path").clicked() {
                        self.typed = Some(self.dir.to_string_lossy().into_owned());
                    }
                    if let Some(d) = go {
                        self.go(d);
                    }
                });
            });
        });
    }

    pub fn show(&mut self, ui: &mut Ui, thumbs: Option<&super::thumbs::Thumbs>, bottom: f32) -> Option<Outcome> {
        if !self.loaded {
            self.refresh();
        }
        let p = pal(ui);
        let mut out = None;
        self.places(ui);
        ui.add_space(4.0);
        self.bar(ui);
        ui.add_space(6.0);
        if let Some(e) = &self.error {
            ui.label(text(format!("This folder cannot be read: {e}"), 13.0, 450.0).color(super::theme::DANGER));
        }
        let f = self.filter.to_lowercase();
        let shown: Vec<Item> = self.items.iter().filter(|i| f.is_empty() || i.name.to_lowercase().contains(&f)).cloned().collect();
        let files = shown.iter().filter(|i| !i.dir).count();
        if self.ask.is_none() && files > 0 {
            ui.horizontal(|ui| {
                let all = || shown.iter().filter(|i| !i.dir && !is_playlist(&i.path)).map(|i| i.path.clone()).collect::<Vec<_>>();
                if button(ui, icons::PLAY, "Play all", Btn::Primary).clicked() {
                    out = Some(Outcome::Open(all()));
                }
                if button(ui, icons::QUEUE, "Add all to the queue", Btn::Normal).clicked() {
                    out = Some(Outcome::Queue(all()));
                }
                ui.label(text(format!("{files} file{}", if files == 1 { "" } else { "s" }), 12.5, 450.0).color(p.faint));
            });
            ui.add_space(4.0);
        }
        if shown.is_empty() && self.error.is_none() {
            ui.add_space(50.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(icons::FOLDER_OPEN).font(super::theme::icon_font(40.0)).color(p.faint));
                ui.label(text(if f.is_empty() { "There is nothing to play in this folder" } else { "Nothing found" }, 14.0, 500.0).color(p.dim));
            });
            return out;
        }
        let single = self.ask.as_ref().is_some_and(|a| a.mode != Mode::Files);
        let picking = self.ask.is_some();
        let mut go = None;
        let mut open_file = None;
        let h = (ui.available_height() - bottom).max(60.0);
        ScrollArea::vertical().id_salt(&self.dir).max_height(h).auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width() - 6.0;
            ui.set_max_width(w);
            let menu = |resp: &Response, i: &Item, out: &mut Option<Outcome>| {
                if picking {
                    return;
                }
                Popup::context_menu(resp).frame(menu_frame(&p)).show(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    if ui.add(item(icons::PLAY, "Play")).clicked() {
                        *out = Some(Outcome::Open(vec![i.path.clone()]));
                    }
                    if ui.add(item(icons::QUEUE, "Add to the queue")).clicked() {
                        *out = Some(Outcome::Queue(vec![i.path.clone()]));
                    }
                    if ui.add(item(icons::FOLDER_OPEN, "Show in the file manager")).clicked() {
                        super::system::show_in_folder(&i.path);
                    }
                });
            };
            let grid = self.grid && !picking;
            let folders: Vec<&Item> = shown.iter().filter(|i| i.dir).collect();
            if grid && !folders.is_empty() {
                let (n, cw) = columns(w, 220.0, 10.0);
                ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                for row in folders.chunks(n) {
                    ui.horizontal(|ui| {
                        for i in row {
                            let (r, resp) = ui.allocate_exact_size(vec2(cw, 44.0), Sense::click());
                            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &i.name));
                            ui.painter().rect_filled(r, 10.0, if resp.hovered() || resp.has_focus() { p.hover } else { p.surface });
                            ui.painter().rect_stroke(r, 10.0, Stroke::new(1.0, p.line), StrokeKind::Inside);
                            put_icon(ui.painter(), r.left_center() + vec2(22.0, 0.0), icons::FOLDER, 19.0, true, p.accent);
                            put_text(ui.painter(), r.left_center() + vec2(42.0, 0.0), Align2::LEFT_CENTER, &i.name, 13.0, 520.0, p.text, cw - 54.0);
                            if resp.clicked() {
                                go = Some(i.path.clone());
                            }
                            menu(&resp, i, &mut out);
                        }
                    });
                }
                ui.add_space(6.0);
            }
            if grid {
                let (n, cw) = columns(w, 210.0, 14.0);
                let ph = cw * 9.0 / 16.0;
                ui.spacing_mut().item_spacing = vec2(14.0, 12.0);
                let media: Vec<&Item> = shown.iter().filter(|i| !i.dir).collect();
                let row_h = ph + 46.0;
                let rows: Vec<&[&Item]> = media.chunks(n).collect();
                let top = ui.cursor().top();
                let clip = ui.clip_rect();
                // Only what can be seen is laid out, so that huge folders stay quick.
                let step = row_h + 12.0;
                let first = (((clip.top() - top) / step).floor().max(0.0) as usize).min(rows.len());
                let last = (((clip.bottom() - top) / step).ceil().max(0.0) as usize).min(rows.len());
                ui.add_space(first as f32 * step);
                for row in &rows[first..last.max(first)] {
                    ui.horizontal(|ui| {
                        for i in *row {
                            let (r, resp) = ui.allocate_exact_size(vec2(cw, row_h), Sense::click());
                            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &i.name));
                            let info = thumbs.and_then(|t| if is_playlist(&i.path) || ext_of(&i.path) == "iso" { None } else { t.poster(&i.path.to_string_lossy()) });
                            let pic = Rect::from_min_size(r.min, vec2(cw, ph));
                            let icon = if is_playlist(&i.path) { icons::PLAYLIST } else { kind_icon(&i.path) };
                            let title = info.as_ref().filter(|x| !x.title.is_empty() && crate::playlist::is_audio(&i.path)).map_or(i.name.clone(), |x| x.title.clone());
                            let sub = match info.as_ref() {
                                Some(x) if !x.artist.is_empty() => x.artist.clone(),
                                Some(x) if x.size.1 > 0 => format!("{}  ·  {}", quality(x.size), bytes(i.size)),
                                _ => bytes(i.size),
                            };
                            card_view(ui, &resp, pic, info.as_ref().and_then(|x| x.picture.as_ref()), &CardLook { title: &title, sub: &sub, icon, duration: info.as_ref().and_then(|x| x.duration), progress: 0.0 });
                            if resp.clicked() {
                                open_file = Some(i.path.clone());
                            }
                            menu(&resp, i, &mut out);
                        }
                    });
                }
                ui.add_space((rows.len() - last.max(first)) as f32 * step);
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in &shown {
                let (r, _) = ui.allocate_exact_size(vec2(w, 38.0), Sense::hover());
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let resp = ui.interact(r, Id::unique(&i.path), Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &i.name));
                let on = self.chosen.contains(&i.path);
                if on || resp.hovered() || resp.has_focus() {
                    ui.painter().rect_filled(r, 8.0, if on { p.accent.gamma_multiply(0.22) } else { p.hover });
                }
                let icon = if i.dir { icons::FOLDER } else if is_playlist(&i.path) { icons::PLAYLIST } else if is_image(&i.path) { icons::IMAGE } else if is_media(&i.path) { kind_icon(&i.path) } else { icons::FILE };
                put_icon(ui.painter(), r.left_center() + vec2(20.0, 0.0), icon, 17.0, i.dir, if i.dir { p.accent } else { p.dim });
                let wide = w > 480.0;
                put_text(ui.painter(), r.left_center() + vec2(40.0, 0.0), Align2::LEFT_CENTER, &i.name, 13.0, 480.0, p.text, w - if wide { 260.0 } else { 60.0 });
                if wide {
                    put_text(ui.painter(), r.right_center() - vec2(110.0, 0.0), Align2::RIGHT_CENTER, &human_time(i.time), 12.0, 430.0, p.faint, 110.0);
                    if !i.dir {
                        put_text(ui.painter(), r.right_center() - vec2(12.0, 0.0), Align2::RIGHT_CENTER, &bytes(i.size), 12.0, 430.0, p.faint, 90.0);
                    }
                }
                menu(&resp, i, &mut out);
                if !picking {
                    if resp.clicked() {
                        if i.dir { go = Some(i.path.clone()) } else { open_file = Some(i.path.clone()) }
                    }
                    continue;
                }
                if i.dir && resp.clicked() {
                    go = Some(i.path.clone());
                } else if resp.double_clicked() {
                    self.chosen = vec![i.path.clone()];
                    open_file = Some(i.path.clone());
                } else if resp.clicked() {
                    let (add, range) = ui.input(|x| (x.modifiers.command, x.modifiers.shift));
                    if range && !single && let Some(last) = self.chosen.last().cloned() {
                        let at = |q: &Path| shown.iter().position(|s| s.path == q).unwrap_or(0);
                        let (a, b) = (at(&last), at(&i.path));
                        self.chosen = shown[a.min(b)..=a.max(b)].iter().filter(|s| !s.dir).map(|s| s.path.clone()).collect();
                    } else if add && !single {
                        if on { self.chosen.retain(|c| *c != i.path) } else { self.chosen.push(i.path.clone()) }
                    } else {
                        self.chosen = vec![i.path.clone()];
                    }
                    if self.ask.as_ref().is_some_and(|a| a.mode == Mode::Save) {
                        self.name = i.name.clone();
                    }
                }
            }
        });
        if let Some(d) = go {
            self.go(d);
        }
        if let Some(f) = open_file {
            out = Some(Outcome::Open(vec![f]));
        }
        out
    }

    /// The buttons below the list when files are being chosen.
    pub fn footer(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let ask = self.ask.clone()?;
        let mut out = None;
        // The file that would be written, with the usual ending if none was given.
        let mut target = self.dir.join(self.name.trim());
        if target.extension().is_none()
            && let Some(e) = ask.ext.first()
        {
            target.set_extension(e);
        }
        let taken = ask.mode == Mode::Save && !self.name.trim().is_empty() && target.exists();
        if taken {
            ui.add_space(8.0);
            let n = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
            ui.label(text(format!("“{n}” is already there. Saving replaces it."), 12.5, 450.0).color(super::theme::DANGER));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ask.mode == Mode::Save {
                ui.add(field(&mut self.name).hint_text("File name").desired_width((ui.available_width() - 220.0).max(120.0)));
            } else {
                let n = self.chosen.len();
                ui.label(text(if ask.mode == Mode::Folder { self.dir.to_string_lossy().into_owned() } else if n == 0 { "Hold Ctrl or Shift to choose several".into() } else { format!("{n} chosen") }, 12.5, 450.0).color(pal(ui).faint));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (l, ok) = match ask.mode {
                    Mode::Files => ("Open", !self.chosen.is_empty()),
                    Mode::Folder => ("Choose this folder", true),
                    Mode::Save => (if taken { "Replace" } else { "Save" }, !self.name.trim().is_empty() && !target.is_dir()),
                };
                if button_opt(ui, "", l, Btn::Primary, ok).clicked() || ok && ask.mode != Mode::Folder && ui.input(|i| i.key_pressed(Key::Enter)) {
                    out = Some(Outcome::Open(match ask.mode {
                        Mode::Files => self.chosen.clone(),
                        Mode::Folder => vec![self.dir.clone()],
                        Mode::Save => vec![target.clone()],
                    }));
                }
                if button(ui, "", "Cancel", Btn::Quiet).clicked() {
                    out = Some(Outcome::Cancel);
                }
            });
        });
        out
    }
}

/// "4K", "1080p" and so on.
pub fn quality((w, h): (i32, i32)) -> String {
    let (w, h) = (w.max(h), w.min(h));
    match () {
        _ if w >= 7000 => "8K".into(),
        _ if w >= 3400 => "4K".into(),
        _ if w >= 2500 => "1440p".into(),
        _ if w >= 1900 => "1080p".into(),
        _ if w >= 1270 => "720p".into(),
        _ => format!("{h}p"),
    }
}

impl App {
    pub fn files_page(&mut self, ui: &mut Ui) {
        page_title(ui, "Files");
        ui.add_space(6.0);
        let out = self.browser.show(ui, Some(&self.thumbs), 0.0);
        let names = |v: Vec<PathBuf>| v.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>();
        match out {
            Some(Outcome::Open(v)) => self.open(&names(v)),
            Some(Outcome::Queue(v)) => self.enqueue(&names(v)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualities() {
        assert_eq!(quality((3840, 2160)), "4K");
        assert_eq!(quality((1920, 800)), "1080p");
        assert_eq!(quality((1080, 1920)), "1080p");
        assert_eq!(quality((720, 576)), "576p");
    }
}
