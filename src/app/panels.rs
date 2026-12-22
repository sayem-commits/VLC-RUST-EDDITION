//! The panel beside the picture: queue, chapters, effects, timing and details.

use super::theme::{pal, text};
use super::widgets::*;
use super::{Action, App, Panel, Pick, icons};
use crate::audio::dsp::{BANDS, CompressorParams, EQ_FREQS, EqCoefs, ReverbParams, StereoMode};
use crate::engine::Kind;
use crate::engine::info::{MediaInfo, codec_label};
use crate::playlist::SortBy;
use crate::settings::*;
use egui::*;

/// VLC's presets. The shapes are the same, the strength is six tenths: with room to spare below
/// full scale, more boost would only make everything else quieter.
pub const PRESETS: &[(&str, [f32; 10])] = &[
    ("Flat", [0.0; 10]),
    ("Classical", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -7.2, -7.2, -7.2, -9.6]),
    ("Club", [0.0, 0.0, 8.0, 5.6, 5.6, 5.6, 3.2, 0.0, 0.0, 0.0]),
    ("Dance", [9.6, 7.2, 2.4, 0.0, 0.0, -5.6, -7.2, -7.2, 0.0, 0.0]),
    ("Full bass", [8.0, 9.6, 9.6, 5.6, 1.6, -4.0, -8.0, -10.4, -11.2, -11.2]),
    ("Full bass and treble", [7.2, 5.6, 0.0, -7.2, -4.8, 1.6, 8.0, 11.2, 12.0, 12.0]),
    ("Full treble", [-9.6, -9.6, -9.6, -4.0, 2.4, 11.2, 16.0, 16.0, 16.0, 16.8]),
    ("Headphones", [4.8, 11.2, 5.6, -3.2, -2.4, 1.6, 4.8, 9.6, 12.8, 14.4]),
    ("Large hall", [10.4, 10.4, 5.6, 5.6, 0.0, -4.8, -4.8, -4.8, 0.0, 0.0]),
    ("Live", [-4.8, 0.0, 4.0, 5.6, 5.6, 5.6, 4.0, 2.4, 2.4, 2.4]),
    ("Party", [7.2, 7.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 7.2, 7.2]),
    ("Pop", [-1.6, 4.8, 7.2, 8.0, 5.6, 0.0, -2.4, -2.4, -1.6, -1.6]),
    ("Reggae", [0.0, 0.0, 0.0, -5.6, 0.0, 6.4, 6.4, 0.0, 0.0, 0.0]),
    ("Rock", [8.0, 4.8, -5.6, -8.0, -3.2, 4.0, 8.8, 11.2, 11.2, 11.2]),
    ("Ska", [-2.4, -4.8, -4.0, 0.0, 4.0, 5.6, 8.8, 9.6, 11.2, 9.6]),
    ("Soft", [4.8, 1.6, 0.0, -2.4, 0.0, 4.0, 8.0, 9.6, 11.2, 12.0]),
    ("Soft rock", [4.0, 4.0, 2.4, 0.0, -4.0, -5.6, -3.2, 0.0, 2.4, 8.8]),
    ("Techno", [8.0, 5.6, 0.0, -5.6, -4.8, 0.0, 8.0, 9.6, 9.6, 8.8]),
    ("Clear speech", [-6.0, -5.0, -3.0, 0.0, 3.0, 6.0, 7.0, 5.0, 1.0, -2.0]),
];

fn preset(v: &[f32; 10]) -> [f32; 10] {
    v.map(|x| (x * 0.6 * 10.0).round() / 10.0)
}

fn head(ui: &mut Ui, s: &str, right: impl FnOnce(&mut Ui)) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(text(s, 13.5, 620.0).color(pal(ui).text));
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

/// Name on the left, slider in the middle, value on the right.
fn slider(ui: &mut Ui, name: &str, s: Slide, v: &mut f32, show: impl Fn(f32) -> String) -> bool {
    let p = pal(ui);
    ui.horizontal(|ui| {
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(96.0, 28.0), Sense::hover());
        put_text(ui.painter(), r.left_center(), Align2::LEFT_CENTER, name, 13.0, 450.0, p.dim, 94.0);
        let resp = s.width((w - 96.0 - 62.0 - 16.0).max(60.0)).show(ui, v);
        let (r, _) = ui.allocate_exact_size(vec2(62.0, 28.0), Sense::hover());
        put_text(ui.painter(), r.right_center(), Align2::RIGHT_CENTER, &show(*v), 12.5, 520.0, p.text, 62.0);
        resp.on_hover_text("Double-click to reset").changed()
    })
    .inner
}

fn color_pick(ui: &mut Ui, c: &mut [u8; 3]) {
    ui.spacing_mut().interact_size = vec2(36.0, 22.0);
    ui.color_edit_button_srgb(c);
}

pub fn percent(v: f32) -> String {
    format!("{:.0} %", v * 100.0)
}
pub fn db(v: f32) -> String {
    format!("{v:+.1} dB")
}

impl App {
    pub fn panel_ui(&mut self, ui: &mut Ui, r: Rect) {
        let p = pal(ui);
        let Some(which) = self.panel.or(Some(self.last_panel)) else { return };
        ui.painter().rect_filled(r, 0.0, p.surface);
        ui.painter().vline(r.left(), r.y_range(), Stroke::new(1.0, p.line));
        blocker(ui, r, "panel back");
        // Drag the edge to make it wider.
        let edge = ui.interact(Rect::from_x_y_ranges(r.left() - 3.0..=r.left() + 4.0, r.y_range()), ui.scope_id().with("edge"), Sense::drag()).on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
        if edge.dragged() {
            self.set.panel_width = (self.set.panel_width - edge.drag_delta().x).clamp(300.0, 640.0);
        }
        let bar = Rect::from_min_size(r.min, vec2(r.width(), super::window::BAR));
        let drag = ui.interact(bar, ui.scope_id().with("panel bar"), Sense::click_and_drag());
        self.drag_window(&drag);
        let taken = self.window_buttons(ui, bar);
        let tabs = [
            (Panel::Queue, icons::QUEUE, "Queue"),
            (Panel::Chapters, icons::BOOKMARKS, "Chapters and bookmarks"),
            (Panel::Sound, icons::EQUALIZER, "Sound"),
            (Panel::Picture, icons::PALETTE, "Picture"),
            (Panel::Subtitles, icons::SUBTITLES, "Subtitles and timing"),
            (Panel::Info, icons::INFO, "Media information"),
        ];
        let row = Rect::from_min_max(bar.min + vec2(8.0, 0.0), bar.max - vec2(taken, 0.0));
        let mut c = ui.new_child(UiBuilder::new().id_salt("tabs").max_rect(row).layout(Layout::left_to_right(Align::Center)));
        c.spacing_mut().item_spacing.x = 0.0;
        if c.add(icon_button(icons::CARET_RIGHT, "Close the panel").size(16.0)).clicked() {
            self.panel = None;
        }
        let k = (row.width() - 34.0) / tabs.len() as f32;
        for (t, icon, tip) in tabs {
            let s = if k < 35.0 { 15.0 } else { 17.0 };
            if c.add(icon_button(icon, tip).size(s).pad(((k - s) / 2.0).clamp(4.0, 10.0)).on(which == t)).clicked() {
                self.panel = Some(t);
                self.last_panel = t;
            }
        }
        let title = tabs.iter().find(|t| t.0 == which).unwrap().2;
        let body = Rect::from_min_max(pos2(r.left() + 18.0, bar.bottom() + 6.0), r.max - vec2(14.0, 0.0));
        let mut c = ui.new_child(UiBuilder::new().id_salt(title).max_rect(body));
        c.set_clip_rect(body.expand(6.0).intersect(r));
        c.label(text(title, 19.0, 680.0).color(p.text));
        match which {
            Panel::Queue => self.queue_panel(&mut c),
            _ => {
                ScrollArea::vertical().auto_shrink([false, false]).show(&mut c, |ui| {
                    ui.set_max_width(body.width() - 6.0);
                    match which {
                        Panel::Chapters => self.chapter_panel(ui),
                        Panel::Sound => self.sound_panel(ui),
                        Panel::Picture => self.picture_panel(ui),
                        Panel::Subtitles => self.subtitle_panel(ui),
                        _ => self.info_panel(ui),
                    }
                    ui.add_space(24.0);
                });
            }
        }
    }

    // ------------------------------------------------------------ queue

    fn queue_panel(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let n = self.list.items.len();
        let total = self.list.total_duration();
        let find = Id::unique("queue search");
        let mut filter: String = ui.data(|d| d.get_temp(find)).unwrap_or_default();
        ui.horizontal(|ui| {
            let s = format!("{n} item{}{}", if n == 1 { "" } else { "s" }, if total > 0.0 { format!("  ·  {}", clock(total)) } else { String::new() });
            ui.label(text(s, 12.5, 450.0).color(p.faint));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if ui.add(icon_button(icons::TRASH, "Clear the queue").size(16.0).enabled(n > 0)).clicked() {
                    let keep: Vec<u64> = self.list.items.iter().map(|e| e.id).filter(|i| !self.player.is_open() || Some(*i) != self.list.current).collect();
                    self.list.remove(&keep);
                    self.player.drop_next();
                }
                let b = ui.add(icon_button(icons::SORT_ASCENDING, "Sort").size(16.0).enabled(n > 1));
                popup(&b, PopupCloseBehavior::CloseOnClick).align(RectAlign::BOTTOM_END).show(|ui| {
                    for (l, by) in [("By title", SortBy::Title), ("By length", SortBy::Duration), ("By folder", SortBy::Folder), ("Reverse", SortBy::Reverse), ("Random", SortBy::Random)] {
                        if ui.add(item("", l)).clicked() {
                            self.list.sort(by);
                            self.player.drop_next();
                        }
                    }
                });
                if ui.add(icon_button(icons::FLOPPY_DISK, "Save as a playlist").size(16.0).enabled(n > 0)).clicked() {
                    self.act(Action::SavePlaylist);
                }
                if ui.add(icon_button(icons::PLUS, "Add files").size(16.0)).clicked() {
                    self.pick(Pick::Queue);
                }
            });
        });
        if n > 8 {
            ui.add(field(&mut filter).hint_text("Search the queue").desired_width(f32::INFINITY));
            ui.data_mut(|d| d.insert_temp(find, filter.clone()));
        } else {
            filter.clear();
        }
        ui.add_space(4.0);
        if n == 0 {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(icons::QUEUE).font(super::theme::icon_font(40.0)).color(p.faint));
                ui.label(text("The queue is empty", 14.0, 500.0).color(p.dim));
                ui.label(text("Drop files here or add them with +", 12.5, 400.0).color(p.faint));
            });
            return;
        }
        let f = filter.to_lowercase();
        let shown: Vec<usize> = (0..n).filter(|i| f.is_empty() || self.list.items[*i].display().to_lowercase().contains(&f)).collect();
        let row_h = 46.0;
        let mut todo: Option<(u64, u8)> = None;
        let mut drop_at: Option<usize> = None;
        // Bring the playing item into view when it changes.
        let seen = Id::unique("queue seen");
        let cur = self.list.current;
        let jump = ui.data(|d| d.get_temp::<Option<u64>>(seen)) != Some(cur);
        ui.data_mut(|d| d.insert_temp(seen, cur));
        let mut area = ScrollArea::vertical().auto_shrink([false, false]);
        if jump && let Some(i) = shown.iter().position(|i| Some(self.list.items[*i].id) == cur) {
            area = area.vertical_scroll_offset((i as f32 * row_h - ui.available_height() * 0.4).max(0.0));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        area.show_rows(ui, row_h, shown.len(), |ui, rows| {
            let w = ui.available_width() - 4.0;
            for r in rows {
                let i = shown[r];
                let e = &self.list.items[i];
                let id = Id::unique(("queue", e.id));
                let (rect, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
                let resp = ui.interact(rect, id, Sense::click_and_drag());
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, e.display()));
                let on = Some(e.id) == cur;
                // The button to remove it lies on top, and must not make the line look left.
                let hot = resp.contains_pointer() || resp.dragged();
                let paint = ui.painter();
                if on || hot || resp.has_focus() {
                    paint.rect_filled(rect.shrink2(vec2(0.0, 1.0)), 8.0, if on { p.accent.gamma_multiply(0.16) } else { p.hover });
                }
                let c = pos2(rect.left() + 18.0, rect.center().y);
                if on {
                    playing_mark(ui, c, p.accent, self.playing());
                } else if hot {
                    put_icon(paint, c, icons::DOTS_SIX_VERTICAL, 15.0, false, p.faint);
                } else {
                    put_text(paint, c, Align2::CENTER_CENTER, &(i + 1).to_string(), 11.5, 500.0, p.faint, 30.0);
                }
                let x = rect.left() + 38.0;
                let right = rect.right() - 10.0;
                let time = e.duration.map(clock).unwrap_or_default();
                let tw = if hot { 26.0 } else { put_text(paint, pos2(right, c.y), Align2::RIGHT_CENTER, &time, 12.0, 480.0, p.faint, 70.0) };
                let max = right - tw - x - 10.0;
                let col = if e.failed { p.faint } else if on { p.accent } else { p.text };
                let sub = if e.failed { "Cannot be played".to_string() } else { [e.artist.as_str(), e.album.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("  ·  ") };
                let dy = if sub.is_empty() { 0.0 } else { 8.0 };
                put_text(paint, pos2(x, c.y - dy), Align2::LEFT_CENTER, &e.title, 13.0, if on { 600.0 } else { 480.0 }, col, max);
                if dy > 0.0 {
                    put_text(paint, pos2(x, c.y + 9.0), Align2::LEFT_CENTER, &sub, 11.5, 430.0, p.faint, max);
                }
                if hot && !resp.dragged() {
                    let b = Rect::from_center_size(pos2(right - 8.0, c.y), Vec2::splat(26.0));
                    let x = ui.interact(b, id.with("remove"), Sense::click()).on_hover_text("Remove");
                    put_icon(ui.painter(), b.center(), icons::X, 13.0, false, if x.hovered() { p.text } else { p.faint });
                    if x.clicked() {
                        todo = Some((e.id, 1));
                    }
                }
                if resp.clicked() && !on || resp.double_clicked() {
                    todo = Some((e.id, 0));
                }
                resp.dnd_set_drag_payload(e.id);
                if resp.dragged() {
                    let at = ui.input(|i| i.pointer.hover_pos()).unwrap_or(rect.center());
                    let g = ui.ctx().layer_painter(LayerId::new(Order::Tooltip, Id::unique("dragged")));
                    let r = Rect::from_min_size(at + vec2(12.0, 4.0), vec2(220.0, 30.0));
                    g.rect_filled(r, 8.0, p.hover);
                    put_text(&g, r.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, &e.title, 12.5, 500.0, p.text, 200.0);
                }
                if f.is_empty()
                    && let (Some(pos), Some(_)) = (ui.input(|i| i.pointer.interact_pos()), resp.dnd_hover_payload::<u64>())
                {
                    let below = pos.y > rect.center().y;
                    let y = if below { rect.bottom() } else { rect.top() };
                    ui.painter().hline(rect.x_range(), y, Stroke::new(2.0, p.accent));
                    if let Some(id) = resp.dnd_release_payload::<u64>() {
                        todo = Some((*id, 2));
                        drop_at = Some(i + below as usize);
                    }
                }
                let url = e.url.clone();
                let eid = e.id;
                Popup::context_menu(&resp).frame(menu_frame(&p)).show(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    if ui.add(item(icons::PLAY, "Play")).clicked() {
                        todo = Some((eid, 0));
                    }
                    if ui.add(item(icons::SKIP_FORWARD, "Play next")).clicked() {
                        todo = Some((eid, 3));
                    }
                    if ui.add(item(icons::COPY, "Copy the address")).clicked() {
                        ui.ctx().copy_text(url.clone());
                    }
                    if ui.add(item(icons::FOLDER_OPEN, "Show in folder").enabled(crate::playlist::path_from_url(&url).is_some())).clicked()
                        && let Some(p) = crate::playlist::path_from_url(&url)
                    {
                        super::system::show_in_folder(&p);
                    }
                    separator(ui);
                    if ui.add(item(icons::TRASH, "Remove")).clicked() {
                        todo = Some((eid, 1));
                    }
                });
            }
        });
        match todo {
            Some((id, 0)) => self.play(id),
            Some((id, 1)) => {
                if self.list.current == Some(id) && self.player.is_open() {
                    match self.list.neighbour(1, Repeat::Off) {
                        Some(n) => self.play(n),
                        None => self.stop(),
                    }
                }
                self.list.remove(&[id]);
                self.player.drop_next();
            }
            Some((id, 2)) => {
                self.list.move_to(id, drop_at.unwrap_or(0));
                self.player.drop_next();
            }
            Some((id, _)) => {
                if let Some(c) = self.list.current_index() {
                    self.list.move_to(id, c + 1);
                    self.player.drop_next();
                }
            }
            None => {}
        }
    }

    // ------------------------------------------------------------ chapters and bookmarks

    fn chapter_panel(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let mut go = None;
        let t = self.player.position();
        let line = |ui: &mut Ui, salt: usize, at: f64, title: &str, on: bool| {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
            let resp = ui.interact(r, Id::unique(("moment", salt)), Sense::click());
            if on || resp.hovered() {
                ui.painter().rect_filled(r, 8.0, if on { p.accent.gamma_multiply(0.16) } else { p.hover });
            }
            put_text(ui.painter(), r.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, &clock(at), 12.0, 550.0, if on { p.accent } else { p.faint }, 60.0);
            put_text(ui.painter(), r.left_center() + vec2(70.0, 0.0), Align2::LEFT_CENTER, title, 13.0, 480.0, p.text, r.width() - 110.0);
            (resp, r)
        };
        let Some(info) = self.info.clone() else {
            ui.label(text("Nothing is playing.", 13.0, 450.0).color(p.faint));
            return;
        };
        let titles: Vec<_> = info.titles.iter().filter(|t| t.secs >= 5.0 || t.number == info.on_title).collect();
        if titles.len() > 1 {
            head(ui, "Titles on this disc", |_| {});
            for t in titles {
                let name = format!("Title {}  ·  {}", t.number, if t.chapters == 1 { "1 chapter".into() } else { format!("{} chapters", t.chapters) });
                let on = t.number == info.on_title;
                if line(ui, 10_000 + t.number as usize, t.secs, &name, on).0.clicked() && !on {
                    self.play_title(t.number);
                }
            }
            ui.add_space(10.0);
        }
        if !info.chapters.is_empty() {
            head(ui, "Chapters", |_| {});
            let now = info.chapter_at(t);
            for (i, c) in info.chapters.iter().enumerate() {
                if line(ui, i, c.start, &c.title, now == Some(i)).0.clicked() {
                    go = Some(c.start);
                }
            }
        }
        let url = self.current_url().unwrap_or_default();
        let marks = self.history.marks(&url).to_vec();
        head(ui, "Bookmarks", |ui| {
            if ui.add(icon_button(icons::PLUS, "Bookmark this moment").size(16.0)).clicked() {
                self.act(Action::AddBookmark);
            }
        });
        if marks.is_empty() {
            ui.label(text("Mark a moment to come back to it later.", 12.5, 420.0).color(p.faint));
        }
        for (i, m) in marks.iter().enumerate() {
            let (resp, r) = line(ui, 100_000 + i, m.time, &m.name, false);
            if resp.contains_pointer() {
                let b = Rect::from_center_size(r.right_center() - vec2(18.0, 0.0), Vec2::splat(26.0));
                let x = ui.interact(b, resp.id.with("x"), Sense::click()).on_hover_text("Remove");
                put_icon(ui.painter(), b.center(), icons::X, 13.0, false, if x.hovered() { p.text } else { p.faint });
                if x.clicked() {
                    self.history.remove_mark(&url, i);
                }
            }
            if resp.clicked() {
                go = Some(m.time);
            }
            let (id, mut name) = (resp.id.with("name"), m.name.clone());
            Popup::context_menu(&resp).frame(menu_frame(&p)).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                caption(ui, "Name");
                if ui.add(field(&mut name).id(id)).changed()
                    && let Some(v) = self.history.bookmarks.get_mut(&url)
                {
                    v[i].name = name.clone();
                    self.history.dirty = true;
                }
            });
        }
        if let Some(t) = go {
            self.seek_to(t);
        }
    }

    // ------------------------------------------------------------ sound

    pub fn sound_panel(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let rate = self.player.sink().map_or(48000.0, |s| s.rate as f64);
        head(ui, "Equaliser", |ui| {
            toggle(ui, &mut self.set.audio_fx.eq_on);
        });
        let f = &mut self.set.audio_fx;
        ui.horizontal(|ui| {
            let own = f.eq_presets.iter().find(|(_, v)| v.0 == f.eq).map(|x| x.0.clone());
            let name = own.or_else(|| PRESETS.iter().find(|x| preset(&x.1) == f.eq).map(|x| x.0.to_string())).unwrap_or_else(|| "Custom".into());
            let mut remove = None;
            dropdown(ui, &name, 170.0, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (n, v) in f.eq_presets.clone() {
                    if ui.add(item(icons::USER, &n).on(n == name)).clicked() {
                        (f.eq, f.preamp) = v;
                        f.eq_on = true;
                    }
                }
                for (n, v) in PRESETS {
                    if ui.add(item("", n).on(*n == name)).clicked() {
                        f.eq = preset(v);
                        f.eq_on = true;
                    }
                }
                if f.eq_presets.contains_key(&name) {
                    separator(ui);
                    if ui.add(item(icons::TRASH, "Delete this preset")).clicked() {
                        remove = Some(name.clone());
                    }
                }
            });
            if let Some(n) = remove {
                f.eq_presets.remove(&n);
            }
            let b = ui.add(icon_button(icons::FLOPPY_DISK, "Save as my own preset").size(17.0));
            let id = Id::unique("preset name");
            popup(&b, PopupCloseBehavior::CloseOnClickOutside).align(RectAlign::BOTTOM_END).show(|ui| {
                let mut n: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
                caption(ui, "Name of the preset");
                let r = ui.add(field(&mut n).desired_width(180.0));
                let ok = !n.trim().is_empty();
                if (button_opt(ui, "", "Save", Btn::Primary, ok).clicked() || r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) && ok {
                    f.eq_presets.insert(n.trim().to_string(), (f.eq, f.preamp));
                    n.clear();
                    ui.close();
                }
                ui.data_mut(|d| d.insert_temp(id, n));
            });
            if ui.add(icon_button(icons::ARROW_COUNTER_CLOCKWISE, "Flat").size(17.0)).clicked() {
                f.eq = [0.0; 10];
                f.preamp = 0.0;
            }
        });
        eq_view(ui, f, rate);
        slider(ui, "Preamp", Slide::new(-12.0..=12.0, 0.0).step(0.5), &mut f.preamp, db);
        ui.horizontal(|ui| {
            ui.label(text("Automatic headroom", 13.0, 450.0).color(p.dim)).on_hover_text("Lowers the sound by as much as the equaliser raises it, so that nothing is squashed by the limiter");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| toggle(ui, &mut f.auto_preamp));
        });

        head(ui, "Even loudness", |ui| {
            toggle(ui, &mut f.normalize);
        });
        ui.label(text("Brings quiet and loud files to the same level.", 12.5, 420.0).color(p.faint));
        if f.normalize {
            slider(ui, "Target", Slide::new(-30.0..=-9.0, -16.0).step(1.0), &mut f.normalize_target, |v| format!("{v:.0} LUFS"));
        }

        head(ui, "Compressor", |ui| {
            toggle(ui, &mut f.compressor_on);
        });
        ui.label(text("Quiet speech up, loud effects down.", 12.5, 420.0).color(p.faint));
        if f.compressor_on {
            ui.horizontal(|ui| {
                for (n, c) in [("Standard", CompressorParams::default()), ("Night", CompressorParams::NIGHT)] {
                    if chip(ui, n, f.compressor == c).clicked() {
                        f.compressor = c;
                    }
                }
            });
            let d = CompressorParams::default();
            let c = &mut f.compressor;
            slider(ui, "Threshold", Slide::new(-50.0..=0.0, d.threshold_db).from(0.0), &mut c.threshold_db, db);
            slider(ui, "Ratio", Slide::new(1.0..=20.0, d.ratio).log(), &mut c.ratio, |v| format!("{v:.1}:1"));
            slider(ui, "Knee", Slide::new(0.0..=20.0, d.knee_db), &mut c.knee_db, db);
            slider(ui, "Attack", Slide::new(1.5..=400.0, d.attack_ms).log(), &mut c.attack_ms, |v| format!("{v:.0} ms"));
            slider(ui, "Release", Slide::new(2.0..=800.0, d.release_ms).log(), &mut c.release_ms, |v| format!("{v:.0} ms"));
            slider(ui, "Make-up gain", Slide::new(0.0..=24.0, d.makeup_db), &mut c.makeup_db, db);
        }

        head(ui, "Room", |ui| {
            toggle(ui, &mut f.reverb_on);
        });
        ui.label(text("Adds the sound of a room around you.", 12.5, 420.0).color(p.faint));
        if f.reverb_on {
            let d = ReverbParams::default();
            let r = &mut f.reverb;
            slider(ui, "Size", Slide::new(0.0..=1.0, d.room), &mut r.room, percent);
            slider(ui, "Width", Slide::new(0.0..=1.0, d.width), &mut r.width, percent);
            slider(ui, "Room", Slide::new(0.0..=1.0, d.wet), &mut r.wet, percent);
            slider(ui, "Direct", Slide::new(0.0..=1.0, d.dry), &mut r.dry, percent);
            slider(ui, "Damping", Slide::new(0.0..=1.0, d.damp), &mut r.damp, percent);
        }

        head(ui, "Stereo", |_| {});
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            use StereoMode::*;
            for (n, m) in [("Stereo", Stereo), ("Mono", Mono), ("Left", Left), ("Right", Right), ("Swapped", Reverse), ("Headphones", Headphones), ("Karaoke", Karaoke)] {
                if chip(ui, n, f.stereo == m).clicked() {
                    f.stereo = m;
                }
            }
        });
        slider(ui, "Width", Slide::new(0.0..=2.0, 1.0).from(1.0), &mut f.width, percent);
        slider(ui, "Balance", Slide::new(-1.0..=1.0, 0.0), &mut f.balance, |v| if v.abs() < 0.005 { "Middle".into() } else { format!("{} {:.0} %", if v < 0.0 { "Left" } else { "Right" }, v.abs() * 100.0) });

        head(ui, "Pitch and timing", |_| {});
        slider(ui, "Pitch", Slide::new(-12.0..=12.0, 0.0).step(0.5), &mut f.pitch, |v| format!("{v:+.1} st"));
        let mut d = (self.player.audio_delay() * 1000.0) as f32;
        let old = d;
        slider(ui, "Sound delay", Slide::new(-2000.0..=2000.0, 0.0).step(5.0), &mut d, |v| format!("{v:+.0} ms"));
        if d != old && self.player.is_open() {
            self.player.set_audio_delay(d as f64 / 1000.0);
        }
        ui.horizontal(|ui| {
            for by in [-50.0, -10.0, 10.0, 50.0] {
                if chip(ui, &format!("{by:+.0} ms"), false).clicked() && self.player.is_open() {
                    self.set_audio_delay(self.player.audio_delay() + by / 1000.0);
                }
            }
        });
        ui.add_space(14.0);
        if button(ui, icons::ARROW_COUNTER_CLOCKWISE, "Turn all sound effects off", Btn::Normal).clicked() {
            let keep = std::mem::take(&mut self.set.audio_fx.eq_presets);
            self.set.audio_fx = AudioFx { eq_presets: keep, ..Default::default() };
        }
    }

    // ------------------------------------------------------------ picture

    pub fn picture_panel(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let f = &mut self.set.video_fx;
        head(ui, "Colour", |_| {});
        slider(ui, "Brightness", Slide::new(-0.5..=0.5, 0.0), &mut f.brightness, |v| format!("{:+.0}", v * 200.0));
        slider(ui, "Contrast", Slide::new(0.0..=2.0, 1.0).from(1.0), &mut f.contrast, |v| format!("{:+.0}", (v - 1.0) * 100.0));
        slider(ui, "Saturation", Slide::new(0.0..=3.0, 1.0).from(1.0), &mut f.saturation, percent);
        slider(ui, "Gamma", Slide::new(0.3..=3.0, 1.0).from(1.0).log(), &mut f.gamma, |v| format!("{v:.2}"));
        slider(ui, "Hue", Slide::new(-180.0..=180.0, 0.0), &mut f.hue, |v| format!("{v:+.0}°"));
        slider(ui, "Warmth", Slide::new(-1.0..=1.0, 0.0), &mut f.temperature, |v| format!("{:+.0}", v * 100.0));

        head(ui, "Detail", |_| {});
        slider(ui, "Sharpen", Slide::new(0.0..=2.0, 0.0), &mut f.sharpen, percent);
        slider(ui, "Noise removal", Slide::new(0.0..=1.0, 0.0), &mut f.denoise, percent);
        slider(ui, "Blur", Slide::new(0.0..=1.0, 0.0), &mut f.blur, percent);
        slider(ui, "Film grain", Slide::new(0.0..=1.0, 0.0), &mut f.grain, percent);
        slider(ui, "Vignette", Slide::new(0.0..=1.0, 0.0), &mut f.vignette, percent);
        ui.horizontal(|ui| {
            ui.label(text("Smooth out colour bands", 13.0, 450.0).color(p.dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| toggle(ui, &mut self.set.deband));
        });

        head(ui, "Shape", |ui| {
            if ui.add(icon_button(icons::ARROW_COUNTER_CLOCKWISE, "Reset the shape").size(16.0)).clicked() {
                self.view = Default::default();
            }
        });
        let v = &mut self.view;
        ui.horizontal(|ui| {
            ui.label(text("Aspect ratio", 13.0, 450.0).color(p.dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                dropdown(ui, super::ASPECTS[v.aspect].0, 150.0, |ui| {
                    for (i, (n, _)) in super::ASPECTS.iter().enumerate() {
                        if ui.add(item("", n).on(v.aspect == i)).clicked() {
                            v.aspect = i;
                        }
                    }
                });
            });
        });
        ui.horizontal(|ui| {
            ui.label(text("Crop to", 13.0, 450.0).color(p.dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                dropdown(ui, super::CROPS[v.crop].0, 150.0, |ui| {
                    for (i, (n, _)) in super::CROPS.iter().enumerate() {
                        if ui.add(item("", n).on(v.crop == i)).clicked() {
                            v.crop = i;
                        }
                    }
                });
            });
        });
        slider(ui, "Zoom", Slide::new(0.25..=8.0, 1.0).from(1.0).log(), &mut v.zoom, percent);
        for (n, i) in [("Cut left", 0), ("Cut right", 2), ("Cut top", 1), ("Cut bottom", 3)] {
            slider(ui, n, Slide::new(0.0..=0.45, 0.0), &mut v.edges[i], percent);
        }
        ui.horizontal_wrapped(|ui| {
            if chip(ui, "Rotate", v.turns != 0).clicked() {
                v.turns = (v.turns + 1) % 4;
            }
            if chip(ui, "Mirror", v.flip_h).clicked() {
                v.flip_h = !v.flip_h;
            }
            if chip(ui, "Upside down", v.flip_v).clicked() {
                v.flip_v = !v.flip_v;
            }
            if chip(ui, "360°", v.sphere.is_some()).clicked() {
                v.sphere = if v.sphere.is_some() { None } else { Some([0.0, 0.0, 0.0, 90.0]) };
            }
        });

        let f = &mut self.set.video_fx;
        head(ui, "Look", |_| {});
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for l in Look::ALL {
                if chip(ui, l.label(), f.look == *l).clicked() {
                    f.look = *l;
                }
            }
        });
        head(ui, "Distortion", |_| {});
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for l in Distort::ALL {
                if chip(ui, l.label(), f.distort == *l).clicked() {
                    f.distort = *l;
                }
            }
        });
        head(ui, "3D video", |_| {});
        let w = ui.available_width() - 4.0;
        dropdown(ui, f.stereo3d.label(), w, |ui| {
            for l in Stereo3d::ALL {
                if ui.add(item("", l.label()).on(f.stereo3d == *l)).clicked() {
                    f.stereo3d = *l;
                }
            }
        });

        head(ui, "Deinterlace", |_| {});
        ui.horizontal(|ui| {
            segmented(ui, &mut self.set.deinterlace, &Deinterlace::ALL.iter().map(|d| (*d, d.label())).collect::<Vec<_>>());
        });
        dropdown(ui, self.set.deinterlace_mode.label(), w, |ui| {
            for l in DeinterlaceMode::ALL {
                if ui.add(item("", l.label()).on(self.set.deinterlace_mode == *l)).clicked() {
                    self.set.deinterlace_mode = *l;
                }
            }
        });

        head(ui, "Logo and text", |_| {});
        let f = &mut self.set.video_fx;
        ui.add(field(&mut f.marquee).hint_text("Text over the picture").desired_width(f32::INFINITY));
        let mut choose = false;
        ui.horizontal(|ui| {
            choose = button(ui, icons::IMAGE, if f.logo.is_some() { "Another logo" } else { "Choose a logo" }, Btn::Normal).clicked();
            if f.logo.is_some() && button(ui, icons::X, "Remove", Btn::Quiet).clicked() {
                f.logo = None;
            }
        });
        if f.logo.is_some() || !f.marquee.is_empty() {
            slider(ui, "Opacity", Slide::new(0.1..=1.0, 0.8), &mut f.logo_opacity, percent);
        }
        if choose {
            self.pick(Pick::Logo);
        }
        ui.add_space(14.0);
        if button(ui, icons::ARROW_COUNTER_CLOCKWISE, "Turn all picture effects off", Btn::Normal).clicked() {
            self.set.video_fx = Default::default();
        }
    }

    // ------------------------------------------------------------ subtitles

    fn subtitle_panel(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        head(ui, "Timing", |ui| {
            if ui.add(icon_button(icons::ARROW_COUNTER_CLOCKWISE, "Reset").size(16.0)).clicked() {
                self.act(Action::SubtitlesReset);
            }
        });
        let mut d = (self.sub_delay[0] * 1000.0) as f32;
        if slider(ui, "Delay", Slide::new(-10000.0..=10000.0, 0.0).step(50.0), &mut d, |v| format!("{v:+.0} ms")) {
            self.sub_delay[0] = d as f64 / 1000.0;
        }
        ui.horizontal(|ui| {
            for by in [-500.0, -50.0, 50.0, 500.0] {
                if chip(ui, &format!("{by:+.0}"), false).clicked() {
                    self.sub_delay[0] += by / 1000.0;
                }
            }
        });
        ui.label(text("Or let the player work it out: press the first button when you hear a line, the second when you see it.", 12.5, 420.0).color(p.faint));
        ui.horizontal(|ui| {
            let m = self.sync_marks;
            if button(ui, icons::SPEAKER_HIGH, "Heard", if m[0].is_some() { Btn::Primary } else { Btn::Normal }).clicked() {
                self.act(Action::SubtitlesHeard);
            }
            if button(ui, icons::EYE, "Seen", if m[1].is_some() { Btn::Primary } else { Btn::Normal }).clicked() {
                self.act(Action::SubtitlesSeen);
            }
        });
        if self.subtitle_active(true).is_some() {
            let mut d = (self.sub_delay[1] * 1000.0) as f32;
            if slider(ui, "Second", Slide::new(-10000.0..=10000.0, 0.0).step(50.0), &mut d, |v| format!("{v:+.0} ms")) {
                self.sub_delay[1] = d as f64 / 1000.0;
            }
        }
        self.subtitle_style(ui);
    }

    pub fn subtitle_style(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let families = self.font_families();
        let s = &mut self.set.sub_style;
        head(ui, "Look", |ui| {
            if ui.add(icon_button(icons::ARROW_COUNTER_CLOCKWISE, "Reset").size(16.0)).clicked() {
                *s = SubStyle::default();
            }
        });
        let pair = |ui: &mut Ui, n: &str, add: &mut dyn FnMut(&mut Ui)| {
            ui.horizontal(|ui| {
                ui.label(text(n, 13.0, 450.0).color(p.dim));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| add(ui));
            });
        };
        pair(ui, "Font", &mut |ui| {
            let name = if s.font.is_empty() { "Built-in (Inter)" } else { &s.font }.to_string();
            dropdown(ui, &name, 200.0, |ui| {
                if ui.add(item("", "Built-in (Inter)").on(s.font.is_empty())).clicked() {
                    s.font.clear();
                }
                for f in families.iter() {
                    if ui.add(item("", f).on(s.font == *f)).clicked() {
                        s.font = f.clone();
                    }
                }
            });
        });
        slider(ui, "Size", Slide::new(0.3..=4.0, 1.0).from(1.0).log().step(0.05), &mut s.scale, percent);
        pair(ui, "Colour", &mut |ui| color_pick(ui, &mut s.color));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 7.0;
            for c in [[255, 255, 255], [255, 236, 110], [140, 230, 255], [160, 245, 160], [255, 180, 120], [200, 200, 200]] {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                ui.painter().circle_filled(r.center(), 10.0, Color32::from_rgb(c[0], c[1], c[2]));
                if s.color == c {
                    ui.painter().circle_stroke(r.center(), 12.0, Stroke::new(2.0, p.accent));
                } else {
                    ui.painter().circle_stroke(r.center(), 10.0, Stroke::new(1.0, p.line));
                }
                if resp.clicked() {
                    s.color = c;
                }
            }
        });
        slider(ui, "Opacity", Slide::new(0.1..=1.0, 1.0), &mut s.opacity, percent);
        pair(ui, "Bold", &mut |ui| {
            toggle(ui, &mut s.bold);
        });
        ui.horizontal(|ui| {
            segmented(ui, &mut s.background, &SubBackground::ALL.iter().map(|b| (*b, b.label())).collect::<Vec<_>>());
        });
        if s.background == SubBackground::Box {
            slider(ui, "Box", Slide::new(0.0..=1.0, 0.6), &mut s.background_opacity, percent);
        } else {
            slider(ui, "Outline", Slide::new(0.0..=4.0, 1.0), &mut s.outline, percent);
            slider(ui, "Shadow", Slide::new(0.0..=3.0, 0.5), &mut s.shadow, percent);
        }
        pair(ui, "Outline colour", &mut |ui| color_pick(ui, &mut s.outline_color));
        slider(ui, "Height", Slide::new(0.0..=0.8, 0.05), &mut s.margin, percent);
        pair(ui, "Also for styled subtitles", &mut |ui| {
            toggle(ui, &mut s.override_ass);
        });
        ui.label(text("Styled subtitles (ASS) normally keep the look their author gave them.", 12.5, 420.0).color(p.faint));
    }

    // ------------------------------------------------------------ information

    fn info_panel(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let Some(i) = self.info.clone() else {
            ui.label(text("Nothing is playing.", 13.0, 450.0).color(p.faint));
            return;
        };
        if let Some(c) = &self.cover {
            let s = c.resolution_vec2();
            let k = (200.0 / s.x).min(200.0 / s.y);
            let (r, _) = ui.allocate_exact_size(s * k, Sense::hover());
            fill_rounded(ui.painter(), r, c);
        }
        for (h, rows) in describe(&i, self.current_url().as_deref().unwrap_or("")) {
            head(ui, &h, |_| {});
            Grid::new(&h).num_columns(2).spacing([14.0, 9.0]).min_col_width(84.0).min_row_height(16.0).show(ui, |ui| {
                for (a, b) in rows {
                    ui.with_layout(Layout::top_down(Align::Min), |ui| ui.label(text(a, 12.5, 450.0).color(p.faint)));
                    let r = ui.with_layout(Layout::top_down(Align::Min), |ui| ui.add(Label::new(text(&b, 12.5, 480.0).color(p.text)).wrap().sense(Sense::click()))).inner;
                    if r.on_hover_text("Click to copy").clicked() {
                        ui.ctx().copy_text(b);
                        self.osd(icons::COPY, "Copied");
                    }
                    ui.end_row();
                }
            });
        }
        ui.add_space(12.0);
        if self.list.current_entry().and_then(|e| e.path()).is_some() && button(ui, icons::FOLDER_OPEN, "Show in folder", Btn::Normal).clicked() {
            self.act(Action::ShowInFolder);
        }
    }
}

fn fill_rounded(p: &Painter, r: Rect, t: &TextureHandle) {
    super::player::fill_image(p, r, t, 10.0);
}

/// Three bars that dance while playing.
pub fn playing_mark(ui: &Ui, c: Pos2, color: Color32, moving: bool) {
    let t = ui.input(|i| i.time) as f32;
    for i in 0..3 {
        let h = if moving { 5.0 + 4.0 * (t * (5.0 + i as f32 * 1.7) + i as f32 * 2.0).sin() } else { 4.0 + i as f32 % 2.0 * 3.0 };
        let x = c.x + (i as f32 - 1.0) * 4.5;
        ui.painter().rect_filled(Rect::from_min_max(pos2(x - 1.5, c.y + 6.0 - h * 1.3), pos2(x + 1.5, c.y + 6.0)), 1.0, color);
    }
    if moving {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

/// Frequency response as a curve, with a handle for each band.
fn eq_view(ui: &mut Ui, f: &mut AudioFx, rate: f64) {
    let p = pal(ui);
    const MAX: f32 = 12.0;
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 170.0), Sense::click_and_drag());
    let plot = Rect::from_min_max(rect.min + vec2(6.0, 10.0), rect.max - vec2(6.0, 24.0));
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, 10.0, p.raised);
    let x = |hz: f64| plot.left() + ((hz / 22.0).ln() / (20000.0f64 / 22.0).ln()) as f32 * plot.width();
    let y = |db: f32| plot.center().y - db / (MAX * 1.12) * plot.height() / 2.0;
    for d in [-12.0, -6.0, 0.0, 6.0, 12.0f32] {
        paint.hline(plot.x_range(), y(d), Stroke::new(1.0, if d == 0.0 { p.faint.gamma_multiply(0.6) } else { p.line }));
    }
    let id = r.id.with("band");
    if let Some(pos) = r.interact_pointer_pos().filter(|_| r.dragged() || r.is_pointer_button_down_on()) {
        let near = |p: Pos2| (0..BANDS).min_by(|a, b| (x(EQ_FREQS[*a]) - p.x).abs().total_cmp(&(x(EQ_FREQS[*b]) - p.x).abs())).unwrap();
        // A drag stays with the band it began on; with Shift it paints the curve.
        let b = if r.drag_started() || ui.input(|i| i.modifiers.shift) || ui.data(|d| d.get_temp::<usize>(id)).is_none() { near(pos) } else { ui.data(|d| d.get_temp(id)).unwrap_or(0) };
        ui.data_mut(|d| d.insert_temp(id, b));
        let v = ((plot.center().y - pos.y) / (plot.height() / 2.0) * MAX * 1.12).clamp(-MAX, MAX);
        f.eq[b] = if v.abs() < 0.4 { 0.0 } else { (v * 10.0).round() / 10.0 };
        f.eq_on = true;
    } else {
        ui.data_mut(|d| d.remove::<usize>(id));
    }
    if r.double_clicked() {
        f.eq = [0.0; 10];
    }
    let k = if f.eq_on { 1.0 } else { 0.35 };
    let c = EqCoefs::design(rate, &f.eq, 0.0, false);
    let n = 120;
    let curve: Vec<Pos2> = (0..=n)
        .map(|i| {
            let hz = 22.0 * (20000.0f64 / 22.0).powf(i as f64 / n as f64);
            pos2(x(hz), y(c.response_db(rate, hz.min(rate * 0.49)) as f32).clamp(plot.top() - 4.0, plot.bottom() + 4.0))
        })
        .collect();
    let mut m = Mesh::default();
    for (i, q) in curve.iter().enumerate() {
        m.colored_vertex(*q, p.accent.gamma_multiply(0.30 * k));
        m.colored_vertex(pos2(q.x, y(0.0)), p.accent.gamma_multiply(0.04 * k));
        if i > 0 {
            let b = i as u32 * 2;
            m.add_triangle(b - 2, b - 1, b);
            m.add_triangle(b - 1, b + 1, b);
        }
    }
    paint.add(m);
    paint.add(Shape::line(curve, Stroke::new(2.0, p.accent.gamma_multiply(k))));
    let hover = r.hover_pos().map(|h| (0..BANDS).min_by(|a, b| (x(EQ_FREQS[*a]) - h.x).abs().total_cmp(&(x(EQ_FREQS[*b]) - h.x).abs())).unwrap());
    for (i, hz) in EQ_FREQS.iter().enumerate() {
        let c = pos2(x(*hz), y(f.eq[i]));
        let on = hover == Some(i);
        paint.circle_filled(c, if on { 6.5 } else { 5.0 }, p.accent.gamma_multiply(k.max(0.6)));
        paint.circle_filled(c, if on { 3.0 } else { 2.2 }, Color32::WHITE);
        let l = if *hz < 1000.0 { format!("{hz:.0}") } else { format!("{:.0}k", hz / 1000.0) };
        put_text(&paint, pos2(c.x, rect.bottom() - 11.0), Align2::CENTER_CENTER, &l, 10.5, 480.0, if on { p.text } else { p.faint }, 40.0);
        if on {
            let ty = if c.y < plot.top() + 20.0 { c.y + 16.0 } else { c.y - 15.0 };
            put_text(&paint, pos2(c.x.clamp(rect.left() + 26.0, rect.right() - 26.0), ty), Align2::CENTER_CENTER, &format!("{:+.1}", f.eq[i]), 11.5, 650.0, p.text, 60.0);
        }
    }
}

type Rows = Vec<(String, String)>;

/// Everything known about a media, in groups.
pub fn describe(i: &MediaInfo, url: &str) -> Vec<(String, Rows)> {
    let mut out: Vec<(String, Rows)> = vec![];
    let mut rows: Rows = vec![];
    fn add(r: &mut Rows, a: &str, b: String) {
        if !b.is_empty() && b != "0" {
            r.push((a.into(), b));
        }
    }
    add(&mut rows, "Location", url.to_string());
    add(&mut rows, "Container", i.format_long.clone());
    add(&mut rows, "Length", i.duration.map(clock).unwrap_or_default());
    add(&mut rows, "Size", i.size.map(bytes).unwrap_or_default());
    add(&mut rows, "Bitrate", if i.bitrate > 0 { format!("{} kbit/s", i.bitrate / 1000) } else { String::new() });
    out.push(("File".into(), rows));
    if !i.metadata.is_empty() {
        let nice = |k: &str| {
            let k = k.replace('_', " ").to_lowercase();
            let mut c = k.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        };
        out.push(("Tags".into(), i.metadata.iter().filter(|(_, v)| !v.trim().is_empty()).map(|(k, v)| (nice(k), v.chars().take(600).collect())).collect()));
    }
    let mut count = [0; 3];
    for s in &i.streams {
        let mut r: Rows = vec![];
        let (name, n) = match s.kind {
            Some(Kind::Video) => ("Video", 0),
            Some(Kind::Audio) => ("Audio", 1),
            Some(Kind::Subtitle) => ("Subtitles", 2),
            None => continue,
        };
        count[n] += 1;
        add(&mut r, "Codec", if s.codec_long.is_empty() { codec_label(&s.codec) } else { s.codec_long.clone() });
        add(&mut r, "Profile", s.profile.clone());
        add(&mut r, "Title", s.title.clone());
        add(&mut r, "Language", crate::engine::info::language_name(&s.lang));
        match s.kind {
            Some(Kind::Video) => {
                add(&mut r, "Size", format!("{} × {}", s.width, s.height));
                if (s.sar - 1.0).abs() > 0.001 && s.sar > 0.0 {
                    add(&mut r, "Shown as", format!("{:.0} × {}", s.width as f64 * s.sar, s.height));
                }
                add(&mut r, "Frame rate", if s.fps > 0.0 { format!("{} fps", (s.fps * 1000.0).round() / 1000.0) } else { String::new() });
                add(&mut r, "Pixels", s.pix_fmt.clone());
                add(&mut r, "Colour", s.color.clone());
                add(&mut r, "HDR", s.hdr.to_string());
                add(&mut r, "Rotation", if s.rotation != 0 { format!("{}°", s.rotation) } else { String::new() });
            }
            Some(Kind::Audio) => {
                add(&mut r, "Sample rate", format!("{} Hz", s.rate));
                add(&mut r, "Channels", if s.layout.is_empty() { s.channels.to_string() } else { format!("{} ({})", s.channels, s.layout) });
                add(&mut r, "Bits", s.bits.to_string());
            }
            _ => {}
        }
        add(&mut r, "Bitrate", if s.bitrate > 0 { format!("{} kbit/s", s.bitrate / 1000) } else { String::new() });
        let flags = [(s.default, "default"), (s.forced, "forced"), (s.sdh, "for the hard of hearing"), (s.commentary, "commentary")];
        add(&mut r, "Flags", flags.iter().filter(|f| f.0).map(|f| f.1).collect::<Vec<_>>().join(", "));
        out.push((format!("{name} {}", count[n]), r));
    }
    out
}
