//! The player: picture or music view, controls that fade away, seek bar with previews.

use super::theme::{DANGER, Palette, text};
use super::widgets::*;
use super::window::BAR;
use super::{ASPECTS, Action, App, CROPS, Page, Panel, icons};
use crate::engine::{Kind, State};
use crate::engine::info::codec_label;
use crate::settings::{Repeat, Visualizer, WheelAction};
use egui::*;
use std::time::{Duration, Instant};

const SPEEDS: &[f64] = &[0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0, 4.0];

impl App {
    pub(super) fn music(&self) -> bool {
        self.info.as_ref().is_some_and(|i| !i.has_video())
    }

    /// Controls stay for a while after the last movement, and as long as something needs them.
    fn controls_shown(&self, ui: &Ui, area: Rect) -> bool {
        let still = self.active_at.elapsed().as_secs_f32();
        let limit = self.set.hide_controls_after.clamp(0.5, 20.0);
        let p = ui.input(|i| i.pointer.latest_pos());
        // Not while the pointer rests on them.
        let on_them = p.is_some_and(|p| area.contains(p) && (p.y > area.bottom() - 96.0 || p.y < area.top() + BAR)) && ui.input(|i| i.pointer.has_pointer());
        let keep = self.music() || !self.playing() || self.seeking.is_some() || Popup::is_any_open(ui.ctx()) || (on_them && still < 20.0);
        if !keep && still < limit {
            ui.ctx().request_repaint_after(Duration::from_secs_f32(limit - still + 0.01));
        }
        keep || still < limit
    }

    pub fn player_page(&mut self, ui: &mut Ui, full: Rect) {
        let pos = ui.input(|i| i.pointer.latest_pos());
        let moved = std::mem::replace(&mut self.pointer, pos) != pos || ui.input(|i| i.pointer.any_down() || i.events.iter().any(|e| matches!(e, Event::Touch { .. })));
        let inside = pos.is_some_and(|p| full.contains(p));
        if moved && inside {
            self.active_at = Instant::now();
        }
        let small = self.mini.is_some();
        let music = self.music();
        let panel_w = if self.panel.is_some() && !small { self.set.panel_width.clamp(300.0, 640.0).min(full.width() * 0.6) } else { 0.0 };
        let open = ui.ctx().animate_bool_with_time(Id::unique("panel"), panel_w > 0.0, 0.16);
        let slide = if self.panel.is_some() { panel_w } else { self.set.panel_width.clamp(300.0, 640.0).min(full.width() * 0.6) } * (1.0 - (1.0 - open).powi(3));
        let area = Rect::from_min_max(full.min, pos2(full.right() - slide, full.bottom()));

        let shown = self.controls_shown(ui, area);
        let t = ui.ctx().animate_bool_with_time(Id::unique("controls"), shown, if shown { 0.1 } else { 0.28 });
        let own = Palette::of(ui.visuals());
        ui.painter().rect_filled(full, 0.0, if music { own.bg } else { Color32::BLACK });
        // Everything over the picture is light on dark, whatever the theme.
        let over = if music && !own.dark && self.blurred.is_none() { own } else { Palette::over_video(own.accent) };

        let bars = if small { 66.0 } else { 104.0 };
        if music {
            self.music_view(ui, area, bars);
        } else {
            let shade_both = |p: &Painter| {
                if t > 0.0 {
                    let k = |a: u8| Color32::from_black_alpha((a as f32 * t) as u8);
                    shade(p, Rect::from_min_max(pos2(area.left(), area.bottom() - bars - 70.0), area.max), Color32::TRANSPARENT, k(190));
                    shade(p, Rect::from_min_max(area.min, pos2(area.right(), area.top() + BAR + 34.0)), k(150), Color32::TRANSPARENT);
                }
            };
            self.show_picture(ui, area, if self.set.subs_lift { t * (bars + 10.0) } else { 0.0 }, true, shade_both);
            self.marquee(ui, area);
        }
        self.surface(ui, area);
        self.status(ui, area, &over);

        if t > 0.0 {
            let mut c = ui.new_child(UiBuilder::new().id_salt("controls").max_rect(area));
            over.apply(&mut c.style_mut().visuals);
            c.multiply_opacity(t);
            if !shown {
                c.disable();
            }
            self.top_bar(&mut c, area);
            self.bottom_bar(&mut c, area, small);
        } else if inside && self.playing() && ui.input(|i| i.focused) {
            ui.ctx().set_cursor_icon(CursorIcon::None);
        }
        if self.stats {
            self.statistics(ui, area);
        }
        if slide > 0.5 {
            let r = Rect::from_min_size(pos2(area.right(), full.top()), vec2(self.set.panel_width.clamp(300.0, 640.0).min(full.width() * 0.6), full.height()));
            let mut c = ui.new_child(UiBuilder::new().id_salt("panel").max_rect(r));
            c.set_clip_rect(r.intersect(full));
            self.panel_ui(&mut c, r);
        }
    }

    // ------------------------------------------------------------ mouse on the picture

    fn surface(&mut self, ui: &mut Ui, area: Rect) {
        let r = ui.interact(area, ui.scope_id().with("surface"), Sense::click_and_drag());
        let zoomed = self.view.zoom > 1.0;
        if let Some(look) = &mut self.view.sphere {
            if r.dragged_by(PointerButton::Primary) {
                let k = look[3] / area.width();
                look[0] = (look[0] - r.drag_delta().x * k + 540.0).rem_euclid(360.0) - 180.0;
                look[1] = (look[1] + r.drag_delta().y * k).clamp(-90.0, 90.0);
            }
        } else if zoomed && r.dragged_by(PointerButton::Primary) {
            let (z, s) = (self.view.zoom, area.size());
            self.view.pan += r.drag_delta() / (s * z);
            let most = (1.0 - 1.0 / z).max(0.0) / 2.0 + 0.1;
            self.view.pan = self.view.pan.clamp(Vec2::splat(-most), Vec2::splat(most));
        } else if !self.is_fullscreen() && r.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if r.double_clicked() {
            if self.mini.is_some() {
                self.leave_mini();
            } else {
                self.act(Action::Fullscreen);
            }
            // The first click of the two already paused or resumed.
            if self.set.pause_on_click {
                self.toggle_play();
                self.osd = None;
            }
        } else if r.clicked() && self.set.pause_on_click && self.player.is_open() {
            self.toggle_play();
        }
        if r.middle_clicked() {
            self.act(Action::Fullscreen);
        }
        if r.contains_pointer() {
            let (d, m) = ui.input(|i| (i.events.iter().filter_map(|e| if let Event::MouseWheel { unit, delta, .. } = e { Some(*delta * if *unit == MouseWheelUnit::Point { 1.0 / 50.0 } else { 1.0 }) } else { None }).fold(Vec2::ZERO, |a, b| a + b), i.modifiers));
            if d != Vec2::ZERO {
                if m.command || m.ctrl {
                    if let Some(look) = &mut self.view.sphere {
                        look[3] = (look[3] * 1.1f32.powf(-d.y)).clamp(20.0, 140.0);
                    } else {
                        self.zoom_at(d.y, r.hover_pos().unwrap_or(area.center()), area);
                    }
                } else if self.set.wheel == WheelAction::Seek || (self.set.wheel == WheelAction::Volume && (d.x.abs() > d.y.abs() || m.shift)) {
                    let by = if d.x.abs() > d.y.abs() { -d.x } else { d.y };
                    self.jump(by.signum() as f64 * self.set.jump_very_short.max(1.0));
                } else if self.set.wheel == WheelAction::Volume {
                    let v = self.set.volume + d.y * self.set.volume_step;
                    self.set_volume(v);
                }
            }
        }
        let pinch = ui.input(|i| i.zoom_delta());
        if pinch != 1.0 && r.contains_pointer() && !ui.input(|i| i.modifiers.command) {
            self.view.zoom = (self.view.zoom * pinch).clamp(1.0, 8.0);
        }
        self.context_menu(&r);
    }

    fn zoom_at(&mut self, steps: f32, at: Pos2, area: Rect) {
        let old = self.view.zoom;
        let z = (old * 1.12f32.powf(steps)).clamp(1.0, 8.0);
        // Keep what is under the pointer where it is.
        let from = (at - area.center()) / area.size();
        self.view.pan += from * (1.0 / z - 1.0 / old);
        self.view.zoom = z;
        if z == 1.0 {
            self.view.pan = Vec2::ZERO;
        }
        self.osd(icons::MAGNIFYING_GLASS, format!("Zoom {:.0} %", z * 100.0));
    }

    fn context_menu(&mut self, r: &Response) {
        let p = Palette::of(&self.ctx.global_style().visuals);
        Popup::context_menu(r).frame(menu_frame(&p)).show(|ui| self.media_menu(ui));
    }

    /// Everything VLC has in its menus, by topic.
    pub fn media_menu(&mut self, ui: &mut Ui) {
        p_menu_style(ui);
        let k = |s: &Self, a: Action| s.keys.hint(a).to_string();
        let has = self.player.is_open();
        let mut todo: Option<Action> = None;
        let mut line = |ui: &mut Ui, s: &Self, icon: &str, a: Action, on: Option<bool>, e: bool| {
            let h = k(s, a);
            let mut i = item(icon, a.label()).hint(&h).enabled(e);
            i.on = on;
            if ui.add(i).clicked() {
                todo = Some(a);
            }
        };
        line(ui, self, if self.playing() { icons::PAUSE } else { icons::PLAY }, Action::PlayPause, None, true);
        line(ui, self, icons::STOP, Action::Stop, None, has);
        separator(ui);
        submenu(ui, icons::GAUGE, "Playback", |ui| {
            for s in SPEEDS {
                let l = if *s == 1.0 { "Normal speed".to_string() } else { format!("{s}×") };
                if ui.add(item("", &l).on(self.player.speed() == *s)).clicked() {
                    self.set_speed(*s);
                }
            }
            separator(ui);
            for (i, a) in [(icons::CLOCK, Action::JumpTo), (icons::REPEAT, Action::LoopAb), (icons::BOOKMARK_SIMPLE, Action::AddBookmark), (icons::RECORD, Action::Record)] {
                line(ui, self, i, a, None, has);
            }
        });
        submenu(ui, icons::SPEAKER_HIGH, "Audio", |ui| self.audio_menu(ui));
        submenu(ui, icons::SUBTITLES, "Subtitles", |ui| self.subtitle_menu(ui, false));
        submenu(ui, icons::MONITOR, "Video", |ui| {
            submenu(ui, icons::RECTANGLE, "Aspect ratio", |ui| {
                for (i, (n, _)) in ASPECTS.iter().enumerate() {
                    if ui.add(item("", n).on(self.view.aspect == i)).clicked() {
                        self.view.aspect = i;
                    }
                }
            });
            submenu(ui, icons::CROP, "Crop", |ui| {
                for (i, (n, _)) in CROPS.iter().enumerate() {
                    if ui.add(item("", n).on(self.view.crop == i)).clicked() {
                        self.view.crop = i;
                    }
                }
            });
            submenu(ui, icons::MAGNIFYING_GLASS, "Zoom", |ui| {
                for (n, z) in [("Fit to the window", 1.0), ("125 %", 1.25), ("150 %", 1.5), ("200 %", 2.0), ("400 %", 4.0)] {
                    if ui.add(item("", n).on(self.view.zoom == z)).clicked() {
                        self.view.zoom = z;
                        self.view.pan = Vec2::ZERO;
                    }
                }
                separator(ui);
                for (n, z) in [("Window at half size", 0.5), ("Window at original size", 1.0), ("Window at double size", 2.0)] {
                    if ui.add(item(icons::CORNERS_OUT, n)).clicked() {
                        self.fit_window(z, true);
                    }
                }
            });
            line(ui, self, icons::ROWS, Action::Deinterlace, None, has);
            line(ui, self, icons::ARROW_CLOCKWISE, Action::Rotate, None, has);
            if ui.add(item(icons::FLIP_HORIZONTAL, "Mirror").on(self.view.flip_h)).clicked() {
                self.view.flip_h = !self.view.flip_h;
            }
            if ui.add(item(icons::FLIP_VERTICAL, "Upside down").on(self.view.flip_v)).clicked() {
                self.view.flip_v = !self.view.flip_v;
            }
            line(ui, self, icons::GLOBE, Action::LookAround, Some(self.view.sphere.is_some()), has);
            separator(ui);
            line(ui, self, icons::CAMERA, Action::Snapshot, None, has);
            line(ui, self, icons::COPY, Action::SnapshotCopy, None, has);
            line(ui, self, icons::SLIDERS, Action::PicturePanel, None, true);
        });
        separator(ui);
        line(ui, self, icons::CORNERS_OUT, Action::Fullscreen, None, true);
        line(ui, self, icons::PICTURE_IN_PICTURE, Action::MiniPlayer, None, has);
        line(ui, self, icons::PUSH_PIN, Action::AlwaysOnTop, Some(self.set.always_on_top), true);
        separator(ui);
        line(ui, self, icons::PLUS, Action::OpenFile, None, true);
        line(ui, self, icons::INFO, Action::InfoPanel, None, has);
        line(ui, self, icons::EXPORT, Action::Convert, None, true);
        line(ui, self, icons::COMMAND, Action::CommandPalette, None, true);
        line(ui, self, icons::GEAR_SIX, Action::Preferences, None, true);
        if let Some(a) = todo {
            self.act(a);
        }
    }

    // ------------------------------------------------------------ over the picture

    fn status(&mut self, ui: &mut Ui, area: Rect, p: &Palette) {
        let c = area.center();
        let state = if self.fetching.is_some() { Some(State::Opening) } else { self.state() };
        match state {
            Some(State::Opening) => {
                spinner(ui, c, 24.0, p.text);
                if let Some(e) = self.list.current_entry() {
                    put_text(ui.painter(), c + vec2(0.0, 52.0), Align2::CENTER_CENTER, &e.display(), 14.0, 500.0, p.dim, area.width() - 80.0);
                }
            }
            Some(State::Ready) if self.player.buffering() && !self.player.paused() => {
                spinner(ui, c, 24.0, p.text);
                let l = self.session().map_or(0.0, |s| s.buffer_level());
                put_text(ui.painter(), c + vec2(0.0, 48.0), Align2::CENTER_CENTER, &format!("Buffering {:.0} %", l * 100.0), 13.0, 500.0, p.dim, 300.0);
            }
            _ => {}
        }
        if let (Some(e), false) = (&self.error, self.player.is_open()) {
            put_icon(ui.painter(), c - vec2(0.0, 40.0), icons::WARNING, 44.0, false, p.dim);
            put_text(ui.painter(), c + vec2(0.0, 8.0), Align2::CENTER_CENTER, "This cannot be played", 18.0, 600.0, p.text, area.width() - 60.0);
            put_text(ui.painter(), c + vec2(0.0, 36.0), Align2::CENTER_CENTER, e, 13.0, 450.0, p.dim, area.width() - 60.0);
        }
        // The message about the last key or gesture.
        if let Some(o) = &self.osd {
            let t = o.at.elapsed().as_secs_f32();
            let long = if o.text.is_empty() { 0.35 } else { 1.4 };
            let a = (1.0 - (t - long) / 0.25).clamp(0.0, 1.0);
            if a <= 0.0 {
                self.osd = None;
            } else {
                let mut paint = ui.painter().clone();
                paint.set_opacity(a);
                let back = Color32::from_rgba_unmultiplied(12, 13, 17, 215);
                if o.text.is_empty() {
                    let grow = 1.0 + (t * 3.0).min(1.0) * 0.12;
                    paint.circle_filled(c, 38.0 * grow, back);
                    put_icon(&paint, c, o.icon, 32.0 * grow, true, Color32::WHITE);
                } else if self.set.show_osd {
                    let g = line(&paint, &o.text, 14.0, 550.0, Color32::WHITE, area.width() - 110.0);
                    let w = g.size().x + 54.0 + if o.level.is_some() { 132.0 } else { 0.0 };
                    let r = Rect::from_center_size(pos2(c.x, area.top() + BAR + 34.0), vec2(w, 42.0));
                    paint.rect_filled(r, 21.0, back);
                    put_icon(&paint, r.left_center() + vec2(24.0, 0.0), o.icon, 19.0, false, Color32::WHITE);
                    let mut x = r.left() + 42.0;
                    if let Some(l) = o.level {
                        let b = Rect::from_min_size(pos2(x, r.center().y - 2.5), vec2(118.0, 5.0));
                        paint.rect_filled(b, 2.5, Color32::from_white_alpha(50));
                        paint.rect_filled(Rect::from_min_size(b.min, vec2(b.width() * l.clamp(0.0, 1.0), 5.0)), 2.5, p.accent);
                        // Where 100 % is, if more is allowed.
                        if self.set.max_volume > 1.0 {
                            let m = b.left() + b.width() / self.set.max_volume;
                            paint.rect_filled(Rect::from_center_size(pos2(m, b.center().y), vec2(2.0, 11.0)), 1.0, Color32::from_white_alpha(120));
                        }
                        x += 132.0;
                    }
                    put_text(&paint, pos2(x, r.center().y), Align2::LEFT_CENTER, &o.text, 14.0, 550.0, Color32::WHITE, area.width() - 110.0);
                }
                let left = long - t;
                if left > 0.0 && !o.text.is_empty() { ui.ctx().request_repaint_after(Duration::from_secs_f32(left)) } else { ui.ctx().request_repaint() }
            }
        }
    }

    fn top_bar(&mut self, ui: &mut Ui, area: Rect) {
        let bar = Rect::from_min_size(area.min, vec2(area.width(), BAR));
        let r = ui.interact(bar, ui.scope_id().with("bar"), Sense::click_and_drag());
        self.drag_window(&r);
        let right = if self.panel.is_none() { self.window_buttons(ui, bar) } else { 0.0 };
        let small = self.mini.is_some();
        let mut c = ui.new_child(UiBuilder::new().id_salt("top").max_rect(Rect::from_min_max(bar.min + vec2(8.0, 0.0), bar.max - vec2(right + 8.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
        if small {
            if c.add(icon_button(icons::ARROWS_OUT, "Back to the large window").size(17.0)).clicked() {
                self.leave_mini();
            }
        } else if c.add(icon_button(icons::CARET_LEFT, "Back").size(18.0)).clicked() {
            self.page = self.library;
            if self.is_fullscreen() {
                self.set_fullscreen(false);
            }
        }
        let recording = self.session().is_some_and(|s| s.recording().is_some());
        let (title, sub) = self.list.current_entry().map_or((String::new(), String::new()), |e| (e.title.clone(), e.artist.clone()));
        let p = Palette::of(c.visuals());
        let x = c.cursor().left() + 6.0;
        let room = bar.right() - right - x - 150.0;
        if !self.music() && !small && room > 60.0 {
            let w = put_text(c.painter(), pos2(x, bar.center().y), Align2::LEFT_CENTER, &title, 14.0, 600.0, p.text, room);
            if !sub.is_empty() && room - w > 60.0 {
                put_text(c.painter(), pos2(x + w + 10.0, bar.center().y), Align2::LEFT_CENTER, &sub, 13.0, 450.0, p.dim, room - w - 10.0);
            }
        }
        if recording {
            let a = 0.6 + 0.4 * (ui.input(|i| i.time) * 4.0).sin() as f32;
            let at = pos2(bar.right() - right - 70.0, bar.center().y);
            ui.painter().circle_filled(at, 5.0, DANGER.gamma_multiply(a));
            put_text(ui.painter(), at + vec2(12.0, 0.0), Align2::LEFT_CENTER, "REC", 12.0, 700.0, p.text, 60.0);
            ui.ctx().request_repaint_after(Duration::from_millis(60));
        }
    }

    fn bottom_bar(&mut self, ui: &mut Ui, area: Rect, small: bool) {
        let h = if small { 64.0 } else { 92.0 };
        let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - h), area.max);
        // Clicks between the buttons must not reach the picture.
        blocker(ui, bar.with_min_y(bar.top() + 14.0), "controls");
        let m = if small { 12.0 } else { 20.0 };
        let track = Rect::from_min_max(pos2(bar.left() + m, bar.top() + 2.0), pos2(bar.right() - m, bar.top() + 24.0));
        self.seek_bar(ui, track, area);
        let p = Palette::of(ui.visuals());
        let row = Rect::from_min_max(pos2(bar.left() + m - 6.0, track.bottom()), pos2(bar.right() - m + 6.0, bar.bottom() - if small { 2.0 } else { 10.0 }));
        let has = self.player.is_open();
        let y = row.center().y;
        let wide = row.width();

        // Middle: transport.
        let play = if self.ended { icons::ARROW_COUNTER_CLOCKWISE } else if self.playing() { icons::PAUSE } else { icons::PLAY };
        let keys = self.keys.clone();
        let hint = |a: Action| keys.hint(a).to_string();
        let (kp, kn, kv, kb, kf) = (hint(Action::PlayPause), hint(Action::Next), hint(Action::Previous), hint(Action::BackShort), hint(Action::ForwardShort));
        let skip = !small && wide > 560.0;
        let (big, normal) = if small { (18.0, 16.0) } else { (22.0, 20.0) };
        let gap = if small { 2.0 } else { 6.0 };
        // Exactly as wide as the buttons, so that the large one is in the middle.
        let mid_w = big * if small { 1.9 } else { 2.1 } + (normal * 1.8 + gap) * if skip { 4.0 } else { 2.0 };
        let mut mid = ui.new_child(UiBuilder::new().id_salt("mid").max_rect(Rect::from_center_size(pos2(row.center().x, y), vec2(mid_w, row.height()))).layout(Layout::left_to_right(Align::Center)));
        mid.spacing_mut().item_spacing.x = gap;
        let mut todo = None;
        if skip && mid.add(icon_button(icons::REWIND, "Back").size(normal).keys(&kb).enabled(has)).clicked() {
            todo = Some(Action::BackShort);
        }
        if mid.add(icon_button(icons::SKIP_BACK, "Previous").size(normal).keys(&kv).filled().enabled(has)).clicked() {
            todo = Some(Action::Previous);
        }
        if mid.add(icon_button(play, if self.playing() { "Pause" } else { "Play" }).size(big).pad(big * if small { 0.45 } else { 0.55 }).keys(&kp).solid()).clicked() {
            todo = Some(Action::PlayPause);
        }
        if mid.add(icon_button(icons::SKIP_FORWARD, "Next").size(normal).keys(&kn).filled().enabled(self.list.neighbour(1, self.set.repeat).is_some())).clicked() {
            todo = Some(Action::Next);
        }
        if skip && mid.add(icon_button(icons::FAST_FORWARD, "Forward").size(normal).keys(&kf).enabled(has)).clicked() {
            todo = Some(Action::ForwardShort);
        }

        // Left: volume and time.
        let mut l = ui.new_child(UiBuilder::new().id_salt("left").max_rect(Rect::from_min_max(row.min, pos2(row.center().x - mid_w / 2.0, row.bottom()))).layout(Layout::left_to_right(Align::Center)));
        l.spacing_mut().item_spacing.x = 4.0;
        self.volume_control(&mut l, small);
        if !small && l.available_width() > 90.0 {
            let (t, d) = (self.shown_position(), self.player.duration());
            let rest = self.set.show_remaining && d.is_some();
            let a = if rest { clock(t - d.unwrap()) } else { clock(t) };
            let s = d.map_or(a.clone(), |d| format!("{a} / {}", clock(d)));
            let r = l.add(Label::new(text(s, 12.5, 500.0).color(p.dim)).sense(Sense::click()));
            if r.on_hover_text("Click to switch between time played and time left").clicked() {
                self.set.show_remaining = !self.set.show_remaining;
            }
        }

        // Right: tracks, panels and window.
        let mut r = ui.new_child(UiBuilder::new().id_salt("right").max_rect(Rect::from_min_max(pos2(row.center().x + mid_w / 2.0, row.top()), row.max)).layout(Layout::right_to_left(Align::Center)));
        r.spacing_mut().item_spacing.x = 2.0;
        let room = r.available_width();
        let s = if small { 16.0 } else { 19.0 };
        let video = !self.music();
        let kf = hint(Action::Fullscreen);
        if !small {
            let full = self.is_fullscreen();
            if r.add(icon_button(if full { icons::CORNERS_IN } else { icons::CORNERS_OUT }, "Full screen").size(s).keys(&kf)).clicked() {
                todo = Some(Action::Fullscreen);
            }
        }
        if room > 200.0 {
            let k = hint(Action::Queue);
            if r.add(icon_button(icons::QUEUE, "Queue").size(s).on(self.panel == Some(Panel::Queue)).keys(&k)).clicked() {
                todo = Some(Action::Queue);
            }
        }
        if room > 240.0 {
            let k = hint(Action::SoundPanel);
            let on = matches!(self.panel, Some(Panel::Sound | Panel::Picture | Panel::Subtitles));
            if r.add(icon_button(icons::SLIDERS_HORIZONTAL, "Effects and timing").size(s).on(on).keys(&k)).clicked() {
                let p = if matches!(self.last_panel, Panel::Sound | Panel::Picture | Panel::Subtitles) { self.last_panel } else { Panel::Sound };
                self.toggle_panel(p);
            }
        }
        if room > 60.0 {
            let b = r.add(icon_button(icons::GEAR_SIX, "Speed, quality and more").size(s));
            menu_of(&b).show(|ui| self.quick_menu(ui));
        }
        if room > 110.0 && self.audio_tracks().len() > 1 {
            let b = r.add(icon_button(icons::SPEAKER_HIFI, "Audio track").size(s));
            menu_of(&b).show(|ui| self.audio_menu(ui));
        }
        if room > 110.0 && video {
            let on = self.subtitle_active(false).is_some();
            let b = r.add(icon_button(icons::SUBTITLES, "Subtitles").size(s).on(on));
            menu_of(&b).show(|ui| self.subtitle_menu(ui, true));
        }
        if !small && room > 300.0 {
            let (icon, on) = match self.set.repeat {
                Repeat::One => (icons::REPEAT_ONCE, true),
                x => (icons::REPEAT, x != Repeat::Off),
            };
            if self.list.items.len() > 1 || !video {
                let (a, b) = (hint(Action::Repeat), hint(Action::Shuffle));
                if r.add(icon_button(icon, self.set.repeat.label()).size(s).on(on).keys(&a)).clicked() {
                    todo = Some(Action::Repeat);
                }
                if r.add(icon_button(icons::SHUFFLE, "Shuffle").size(s).on(self.set.shuffle).keys(&b)).clicked() {
                    todo = Some(Action::Shuffle);
                }
            }
        }
        if let Some(a) = todo {
            self.act(a);
        }
    }

    pub fn volume_control(&mut self, ui: &mut Ui, small: bool) {
        let k = self.keys.hint(Action::Mute).to_string();
        let b = ui.add(icon_button(self.volume_icon(), "Mute").size(if small { 17.0 } else { 20.0 }).keys(&k));
        if b.clicked() {
            self.set.muted = !self.set.muted;
        }
        let mut wheel = b.contains_pointer();
        if !small && ui.available_width() > 100.0 {
            let mut v = if self.set.muted { 0.0 } else { self.set.volume };
            let max = self.set.max_volume.max(1.0);
            let r = Slide { from: Some(0.0), mark: (max > 1.0).then_some(1.0), ..Slide::new(0.0..=max, 1.0) }.width(96.0).show(ui, &mut v);
            // A notch at 100 % makes it easy to come back to.
            if r.changed() {
                if (v - 1.0).abs() < 0.03 {
                    v = 1.0;
                }
                self.set.volume = (v * 100.0).round() / 100.0;
                self.set.muted = false;
            }
            wheel |= r.contains_pointer();
            r.on_hover_text(format!("{:.0} %", self.set.volume * 100.0));
        }
        if wheel {
            let d: f32 = ui.input(|i| i.events.iter().filter_map(|e| if let Event::MouseWheel { unit, delta, .. } = e { Some(delta.y * if *unit == MouseWheelUnit::Point { 0.02 } else { 1.0 }) } else { None }).sum());
            if d != 0.0 {
                self.set.volume = ((self.set.volume + d * self.set.volume_step) * 100.0).round().clamp(0.0, self.set.max_volume * 100.0) / 100.0;
                self.set.muted = false;
            }
        }
    }

    /// The position to show: while the user drags, where they are pointing.
    fn shown_position(&self) -> f64 {
        self.seeking.unwrap_or_else(|| if self.ended { self.player.duration().unwrap_or_else(|| self.player.position()) } else { self.player.position() })
    }

    pub fn seek_bar(&mut self, ui: &mut Ui, rect: Rect, area: Rect) {
        let p = Palette::of(ui.visuals());
        let id = ui.scope_id().with("seek");
        let r = ui.interact(rect, id, Sense::click_and_drag());
        let d = self.player.duration().filter(|d| *d > 0.0);
        let live = d.is_none();
        let can = !live && self.info.as_ref().is_some_and(|i| i.seekable);
        let y = rect.center().y;
        let hot = ui.ctx().animate_bool_with_time(id.with("hot"), (r.hovered() || r.dragged()) && can, 0.1);
        let th = 4.0 + 3.0 * hot;
        let bar = |a: f32, b: f32, th: f32| Rect::from_x_y_ranges(a..=b, y - th / 2.0..=y + th / 2.0);
        let back = if p.surface.a() < 255 { Color32::from_white_alpha(56) } else { p.hover };
        let (left, w) = (rect.left(), rect.width());
        let Some(d) = d else {
            ui.painter().rect_filled(bar(left, rect.right(), 4.0), 2.0, back);
            if self.player.is_open() && matches!(self.state(), Some(State::Ready)) {
                put_text(ui.painter(), rect.right_center() - vec2(0.0, 14.0), Align2::RIGHT_CENTER, "LIVE", 11.0, 700.0, p.accent, 60.0);
            }
            return;
        };
        let x = |t: f64| left + (t / d).clamp(0.0, 1.0) as f32 * w;
        let t_at = |px: f32| ((px - left) / w).clamp(0.0, 1.0) as f64 * d;
        r.widget_info(|| WidgetInfo::slider(can, self.shown_position(), "Position"));
        if can {
            if let Some(px) = r.interact_pointer_pos().filter(|_| r.dragged() || r.is_pointer_button_down_on()) {
                let t = t_at(px.x);
                // Show pictures while dragging, but no more than the decoder can keep up with.
                if self.seeking.is_none_or(|s| (s - t).abs() > 1e-6) && self.sought_at.elapsed() > Duration::from_millis(90) {
                    self.ended = false;
                    self.player.seek(t, false);
                    self.sought_at = Instant::now();
                }
                self.seeking = Some(t);
            } else if let Some(t) = self.seeking.take() {
                self.seek_to(t);
            }
        }
        let t = self.shown_position();
        let paint = ui.painter().clone();
        // Chapters cut the bar into pieces.
        let chapters: Vec<f64> = self.info.iter().flat_map(|i| i.chapters.iter().map(|c| c.start)).filter(|s| *s > 0.5 && *s < d - 0.5).collect();
        let mut cuts = vec![0.0];
        cuts.extend(&chapters);
        cuts.push(d);
        let hover = r.hover_pos().filter(|_| can).map(|h| t_at(h.x));
        let ahead = self.session().map_or(0.0, |s| t + s.read_ahead());
        for (i, s) in cuts.windows(2).enumerate() {
            let gap = if cuts.len() > 80 { 0.0 } else { 1.0 };
            let (a, b) = (x(s[0]) + if i > 0 { gap } else { 0.0 }, x(s[1]) - if i + 2 < cuts.len() { gap } else { 0.0 });
            if b <= a {
                continue;
            }
            let over = hover.is_some_and(|h| h >= s[0] && h < s[1]) && cuts.len() > 2;
            let th = th + if over { 2.5 * hot } else { 0.0 };
            paint.rect_filled(bar(a, b, th), th / 2.0, back);
            let part = |to: f64, c: Color32| {
                let e = x(to).min(b);
                if e > a {
                    paint.rect_filled(bar(a, e, th), th / 2.0, c);
                }
            };
            if self.info.as_ref().is_some_and(|i| i.network) {
                part(ahead, Color32::from_white_alpha(70));
            }
            if let Some(h) = hover {
                part(h, Color32::from_white_alpha(46));
            }
            part(t, p.accent);
        }
        if let (Some(a), b) = self.player.loop_ab() {
            let (xa, xb) = (x(a), b.map_or(x(t), x));
            paint.rect_filled(bar(xa, xb.max(xa + 2.0), th + 5.0), 3.0, p.accent.gamma_multiply(0.3));
            for (px, l) in [(Some(xa), "A"), (b.map(x), "B")] {
                if let Some(px) = px {
                    paint.circle_filled(pos2(px, y), 7.5, Color32::WHITE);
                    put_text(&paint, pos2(px, y), Align2::CENTER_CENTER, l, 9.5, 700.0, Color32::BLACK, 20.0);
                }
            }
        }
        if let Some(u) = self.current_url() {
            for m in self.history.marks(&u) {
                let at = pos2(x(m.time), y - th / 2.0 - 4.0);
                paint.add(Shape::convex_polygon(vec![at + vec2(-4.0, -5.0), at + vec2(4.0, -5.0), at + vec2(0.0, 1.5)], Color32::WHITE, Stroke::NONE));
            }
        }
        let k = Pos2::new(x(t), y);
        if can {
            paint.circle_filled(k, 5.0 + 3.0 * hot, p.accent);
            paint.circle_filled(k, 2.0 + 1.6 * hot, Color32::WHITE);
        }
        let at = self.seeking.or(hover);
        if let Some(h) = at.filter(|_| can) {
            self.preview(ui, area, x(h), rect.top(), h);
        }
    }

    fn preview(&mut self, ui: &mut Ui, area: Rect, x: f32, bottom: f32, t: f64) {
        let video = self.info.as_ref().is_some_and(|i| i.has_video() && !i.network && !i.is_image);
        let pic = if video && self.set.seek_previews { self.thumbs.preview(t) } else { None };
        let chapter = self.info.as_ref().and_then(|i| i.chapter_at(t).map(|c| i.chapters[c].title.clone())).unwrap_or_default();
        let paint = ui.ctx().layer_painter(LayerId::new(Order::Foreground, Id::unique("seek preview"))).with_clip_rect(area);
        let label = clock(t);
        let size = pic.as_ref().map_or(vec2(0.0, 0.0), |p| {
            let s = p.resolution_vec2();
            s * (190.0 / s.x).min(140.0 / s.y)
        });
        let th = if chapter.is_empty() { 26.0 } else { 44.0 };
        let w = size.x.max(line(&paint, &chapter, 12.0, 500.0, Color32::WHITE, 220.0).size().x + 22.0).max(64.0);
        let left = (x - w / 2.0).clamp(area.left() + 8.0, (area.right() - w - 8.0).max(area.left() + 8.0));
        let r = Rect::from_min_size(pos2(left, bottom - 8.0 - size.y - th), vec2(w, size.y + th));
        paint.add(Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(120) }.as_shape(r, 10.0));
        paint.rect_filled(r, 10.0, Color32::from_rgb(20, 22, 28));
        if let Some(p) = pic {
            let ir = Rect::from_min_size(pos2(r.center().x - size.x / 2.0, r.top()), size);
            let round = if size.x + 0.5 >= w { CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 } } else { CornerRadius::ZERO };
            paint.add(epaint::RectShape::filled(ir, round, Color32::WHITE).with_texture(p.id(), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0))));
        }
        let y = r.bottom() - th;
        if chapter.is_empty() {
            put_text(&paint, pos2(r.center().x, y + 13.0), Align2::CENTER_CENTER, &label, 12.5, 600.0, Color32::WHITE, w);
        } else {
            put_text(&paint, pos2(r.center().x, y + 14.0), Align2::CENTER_CENTER, &chapter, 12.0, 500.0, Color32::from_white_alpha(200), w - 16.0);
            put_text(&paint, pos2(r.center().x, y + 31.0), Align2::CENTER_CENTER, &label, 12.5, 600.0, Color32::WHITE, w);
        }
    }

    // ------------------------------------------------------------ menus

    fn quick_menu(&mut self, ui: &mut Ui) {
        p_menu_style(ui);
        ui.set_width(264.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(text("Speed", 13.0, 500.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                ui.label(text(format!("{}×", self.player.speed()), 13.0, 600.0).color(ui.visuals().selection.stroke.color));
            });
        });
        let mut v = self.player.speed() as f32;
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            if Slide::new(0.25..=4.0, 1.0).log().from(1.0).width(254.0).step(0.05).show(ui, &mut v).changed() {
                self.player.set_speed((v as f64 * 100.0).round() / 100.0);
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.add_space(6.0);
            for s in [0.5, 1.0, 1.25, 1.5, 2.0] {
                if chip(ui, &format!("{s}×"), self.player.speed() == s).clicked() {
                    self.player.set_speed(s);
                }
            }
        });
        ui.add_space(4.0);
        separator(ui);
        if self.music() {
            submenu(ui, icons::WAVEFORM, "Visualisation", |ui| {
                for v in Visualizer::ALL {
                    if ui.add(item("", v.label()).on(self.set.visualizer == *v)).clicked() {
                        self.set.visualizer = *v;
                    }
                }
            });
        } else {
            submenu(ui, icons::RECTANGLE, "Aspect ratio", |ui| {
                for (i, (n, _)) in ASPECTS.iter().enumerate() {
                    if ui.add(item("", n).on(self.view.aspect == i)).clicked() {
                        self.view.aspect = i;
                    }
                }
            });
            submenu(ui, icons::CROP, "Crop", |ui| {
                for (i, (n, _)) in CROPS.iter().enumerate() {
                    if ui.add(item("", n).on(self.view.crop == i)).clicked() {
                        self.view.crop = i;
                    }
                }
            });
        }
        submenu(ui, icons::MOON, "Sleep timer", |ui| {
            if ui.add(item("", "Off").on(self.sleep.is_none())).clicked() {
                self.sleep = None;
            }
            for m in [15, 30, 45, 60, 90, 120] {
                if ui.add(item("", &format!("{m} minutes"))).clicked() {
                    self.sleep = Some(super::Sleep::At(Instant::now() + Duration::from_secs(m * 60)));
                    self.osd(icons::MOON, format!("Pausing in {m} minutes"));
                }
            }
            if ui.add(item("", "At the end of this item").on(matches!(self.sleep, Some(super::Sleep::EndOfItem)))).clicked() {
                self.sleep = Some(super::Sleep::EndOfItem);
                self.player.drop_next();
            }
        });
        separator(ui);
        let mut todo = None;
        let mut l: Vec<(&str, Action)> = vec![(icons::BOOKMARKS, Action::ChapterPanel), (icons::REPEAT, Action::LoopAb), (icons::RECORD, Action::Record)];
        if !self.music() {
            l.extend([(icons::CAMERA, Action::Snapshot), (icons::PICTURE_IN_PICTURE, Action::MiniPlayer)]);
        }
        l.extend([(icons::INFO, Action::InfoPanel), (icons::GEAR_SIX, Action::Preferences)]);
        for (i, a) in l {
            let h = self.keys.hint(a).to_string();
            if ui.add(item(i, a.label()).hint(&h)).clicked() {
                todo = Some(a);
            }
        }
        if let Some(a) = todo {
            self.act(a);
        }
    }

    fn audio_menu(&mut self, ui: &mut Ui) {
        p_menu_style(ui);
        caption(ui, "  Track");
        let now = self.session().and_then(|s| s.selection().audio);
        for (i, l) in self.audio_tracks() {
            if ui.add(item("", &l).on(now == Some(i))).clicked() {
                self.select_audio(Some(i));
            }
        }
        if ui.add(item("", "Off").on(now.is_none())).clicked() {
            self.select_audio(None);
        }
        separator(ui);
        submenu(ui, icons::SPEAKER_HIFI, "Play through", |ui| self.device_list(ui));
        let k = self.keys.hint(Action::SoundPanel).to_string();
        if ui.add(item(icons::EQUALIZER, "Sound effects").hint(&k)).clicked() {
            self.act(Action::SoundPanel);
        }
    }

    pub fn device_list(&mut self, ui: &mut Ui) {
        self.list_devices();
        if ui.add(item("", "System default").on(self.set.audio_device.is_none())).clicked() {
            self.set.audio_device = None;
        }
        for d in self.devices.lock().iter().flat_map(|d| &d.1) {
            if ui.add(item("", &d.name).on(self.set.audio_device.as_ref() == Some(&d.id))).clicked() {
                self.set.audio_device = Some(d.id.clone());
            }
        }
    }

    fn subtitle_menu(&mut self, ui: &mut Ui, all: bool) {
        p_menu_style(ui);
        let tracks = self.subtitle_tracks();
        let now = self.subtitle_active(false);
        if ui.add(item("", "Off").on(now.is_none())).clicked() {
            self.select_subtitle(None, false);
        }
        for (id, l) in &tracks {
            if ui.add(item("", l).on(now.as_ref() == Some(id))).clicked() {
                self.select_subtitle(Some(id.clone()), false);
            }
        }
        if tracks.len() > 1 {
            let second = self.subtitle_active(true);
            submenu(ui, icons::TRANSLATE, "Second subtitles", |ui| {
                if ui.add(item("", "Off").on(second.is_none())).clicked() {
                    self.select_subtitle(None, true);
                }
                for (id, l) in tracks.iter().filter(|t| Some(&t.0) != now.as_ref()) {
                    if ui.add(item("", l).on(second.as_ref() == Some(id))).clicked() {
                        self.select_subtitle(Some(id.clone()), true);
                    }
                }
            });
        }
        separator(ui);
        if ui.add(item(icons::PLUS, "Add a file…").enabled(self.player.is_open())).clicked() {
            self.act(Action::AddSubtitles);
        }
        if ui.add(item(icons::MAGNIFYING_GLASS, "Search online…").enabled(self.player.is_open())).clicked() {
            self.dialog = Some(super::dialogs::Dialog::online(self));
        }
        if all {
            let k = self.keys.hint(Action::SubtitlePanel).to_string();
            if ui.add(item(icons::TEXT_AA, "Look and timing").hint(&k)).clicked() {
                self.act(Action::SubtitlePanel);
            }
        }
    }

    // ------------------------------------------------------------ music

    fn music_view(&mut self, ui: &mut Ui, area: Rect, bars: f32) {
        if let Some(b) = &self.blurred {
            // Fill the area without distorting the picture.
            let (s, a) = (b.resolution_vec2(), area.size());
            let k = (a.x / s.x).max(a.y / s.y);
            let part = a / (s * k);
            let uv = Rect::from_center_size(pos2(0.5, 0.5), part);
            ui.painter().image(b.id(), area, uv, Color32::from_gray(110));
            shade(ui.painter(), area.with_min_y(area.center().y), Color32::TRANSPARENT, Color32::from_black_alpha(150));
        }
        let p = if self.blurred.is_some() { Palette::over_video(Palette::of(ui.visuals()).accent) } else { Palette::of(ui.visuals()) };
        let small = self.mini.is_some() || area.height() < 420.0;
        let room = Rect::from_min_max(area.min + vec2(0.0, BAR), area.max - vec2(0.0, bars + 6.0));
        let kind = if small { Visualizer::Off } else { self.set.visualizer };
        let (playing, sink) = (self.playing(), self.player.sink());
        if kind == Visualizer::Aurora {
            // Behind everything else.
            let r = Rect::from_min_max(pos2(area.left(), room.bottom() - room.height() * 0.3), area.max);
            self.visual.show(ui, r, kind, sink.as_deref(), playing, 0.0);
        }
        let below = matches!(kind, Visualizer::Spectrum | Visualizer::Scope | Visualizer::Vu);
        let vh = if below { (room.height() * 0.24).clamp(60.0, 190.0) } else { 0.0 };
        let top = Rect::from_min_max(room.min, room.max - vec2(0.0, vh));
        let radial = kind == Visualizer::Radial;
        let side = (top.height() - if small { 16.0 } else { 96.0 }).min(top.width() * 0.5).clamp(40.0, 420.0);
        let (title, artist, album) = self.list.current_entry().map_or(Default::default(), |e| (e.title.clone(), e.artist.clone(), e.album.clone()));
        let sub = [artist, album].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
        let (mut art, at, align, max) = if small {
            let art = Rect::from_min_size(pos2(top.left() + 20.0, top.center().y - side / 2.0), Vec2::splat(side));
            (art, art.right_center() + vec2(16.0, -11.0), Align2::LEFT_CENTER, top.right() - art.right() - 32.0)
        } else {
            let art = Rect::from_center_size(pos2(top.center().x, top.center().y - 34.0), Vec2::splat(side));
            (art, art.center_bottom() + vec2(0.0, 36.0), Align2::CENTER_CENTER, top.width() - 60.0)
        };
        let mut round = (side * 0.045).clamp(6.0, 18.0);
        if radial {
            // The cover becomes a disc with the spectrum around it.
            let whole = art.expand(18.0);
            art = art.shrink(side * 0.22);
            round = art.width() / 2.0;
            self.visual.show(ui, whole, kind, sink.as_deref(), playing, round);
        } else {
            ui.painter().add(Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(130) }.as_shape(art, round));
        }
        if let Some(c) = &self.cover {
            fill_image(ui.painter(), art, c, round);
        } else {
            ui.painter().rect_filled(art, round, if p.surface.a() < 255 { Color32::from_rgb(30, 33, 41) } else { p.raised });
            put_icon(ui.painter(), art.center(), icons::MUSIC_NOTES, art.width() * 0.34, true, p.accent);
        }
        let (a, b) = if small { (15.0, 12.5) } else { (22.0, 14.5) };
        put_text(ui.painter(), at, align, &title, a, 650.0, p.text, max);
        put_text(ui.painter(), at + vec2(0.0, a * 1.35), align, &sub, b, 450.0, p.dim, max);
        // Internet radio says what is on.
        if let Some(now) = self.session().and_then(|s| s.now_playing()) {
            put_text(ui.painter(), at + vec2(0.0, a * 1.35 + b * 1.6), align, &now, b, 550.0, p.accent, max);
        }
        if below {
            let r = Rect::from_min_max(pos2(room.left() + 24.0, room.bottom() - vh), pos2(room.right() - 24.0, room.bottom()));
            self.visual.show(ui, r, kind, sink.as_deref(), playing, 0.0);
        }
    }

    // ------------------------------------------------------------ statistics

    fn statistics(&mut self, ui: &mut Ui, area: Rect) {
        let (Some(s), Some(i)) = (self.session(), self.info.clone()) else { return };
        let mut rows: Vec<(String, String)> = vec![];
        let mut add = |a: &str, b: String| rows.push((a.into(), b));
        use std::sync::atomic::Ordering::Relaxed;
        let sel = s.selection();
        if let Some(v) = sel.video.and_then(|v| i.stream(v)) {
            add("Video", format!("{} {}×{}, {:.3} fps, {}", codec_label(&v.codec), v.width, v.height, v.fps, v.pix_fmt));
            add("Decoder", s.hw_name().map_or(s.decoder_name(), |h| format!("{} ({h})", s.decoder_name())));
            add("Shown", format!("{} of {} decoded", s.stats.shown.load(Relaxed), s.stats.decoded.load(Relaxed)));
            add("Dropped", format!("{} late", s.stats.late.load(Relaxed)));
            add("Decoding", format!("{:.1} ms per picture", s.stats.decode_us.load(Relaxed) as f64 / 1000.0));
        }
        if let Some(a) = sel.audio.and_then(|a| i.stream(a)) {
            add("Audio", format!("{} {} Hz, {} ch", codec_label(&a.codec), a.rate, a.channels));
        }
        if let Some(k) = self.player.sink() {
            let form = if k.form.is_empty() { String::new() } else { format!(", {}", k.form) };
            add("Output", format!("{} Hz, {} ch{form}, {:.0} ms away", k.rate, k.channels, k.latency() * 1000.0));
            add("Sound buffer", format!("{:.0} ms, {} gaps", k.buffered() * 1000.0, k.underruns.load(Relaxed)));
        }
        add("Input", format!("{:.0} kbit/s", s.stats.bitrate.load(Relaxed) as f64 / 1000.0));
        add("Read ahead", format!("{:.1} s", s.read_ahead()));
        add("Errors", s.stats.decode_errors.load(Relaxed).to_string());
        let screen = self.screen.lock();
        add("Drawing", if screen.eased(self.set.scaler) { format!("simplified, {}", screen.driver) } else { screen.driver.clone() });
        drop(screen);
        let r = Rect::from_min_size(area.min + vec2(16.0, BAR + 10.0), vec2(420.0f32.min(area.width() - 32.0), rows.len() as f32 * 19.0 + 18.0));
        ui.painter().rect_filled(r, 10.0, Color32::from_black_alpha(190));
        for (n, (a, b)) in rows.iter().enumerate() {
            let y = r.top() + 18.5 + n as f32 * 19.0;
            put_text(ui.painter(), pos2(r.left() + 14.0, y), Align2::LEFT_CENTER, a, 12.0, 500.0, Color32::from_white_alpha(150), 100.0);
            put_text(ui.painter(), pos2(r.left() + 116.0, y), Align2::LEFT_CENTER, b, 12.0, 500.0, Color32::WHITE, r.width() - 128.0);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }

    /// The bar with what is playing, below the other pages.
    pub fn now_playing_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let p = Palette::of(ui.visuals());
        ui.painter().rect_filled(rect, 0.0, p.surface);
        ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.line));
        let track = Rect::from_min_max(pos2(rect.left() + 14.0, rect.top() - 4.0), pos2(rect.right() - 14.0, rect.top() + 16.0));
        self.seek_bar(ui, track, ui.ctx().content_rect());
        let row = rect.with_min_y(rect.top() + 12.0);
        let info = Rect::from_min_max(row.min + vec2(14.0, 0.0), pos2(row.left() + (row.width() * 0.34).max(160.0), row.bottom()));
        let r = ui.interact(info, ui.scope_id().with("now playing"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let art = Rect::from_min_size(pos2(info.left(), info.center().y - 21.0), vec2(if self.music() { 42.0 } else { 74.0 }, 42.0));
        ui.painter().rect_filled(art, 6.0, p.raised);
        if !self.music() {
            // The picture goes on here, small.
            self.show_picture(ui, art, 0.0, false, |_| {});
        }
        if self.music() {
            match self.cover.clone() {
                Some(c) => fill_image(ui.painter(), art, &c, 6.0),
                None => put_icon(ui.painter(), art.center(), icons::MUSIC_NOTES, 20.0, false, p.dim),
            }
        }
        if let Some(e) = self.list.current_entry() {
            let x = art.right() + 12.0;
            let w = info.right() - x;
            put_text(ui.painter(), pos2(x, info.center().y - 9.0), Align2::LEFT_CENTER, &e.title, 13.5, 600.0, if r.hovered() { p.accent } else { p.text }, w);
            let d = self.player.duration().map(|d| format!("{} / {}", clock(self.player.position()), clock(d))).unwrap_or_else(|| clock(self.player.position()));
            let s = if e.artist.is_empty() { d } else { format!("{}  ·  {d}", e.artist) };
            put_text(ui.painter(), pos2(x, info.center().y + 9.0), Align2::LEFT_CENTER, &s, 12.0, 450.0, p.dim, w);
        }
        if r.clicked() {
            self.page = Page::Player;
        }
        let mut mid = ui.new_child(UiBuilder::new().id_salt("mid").max_rect(Rect::from_center_size(row.center(), vec2(150.0, row.height()))).layout(Layout::left_to_right(Align::Center)));
        let mut todo = None;
        for (i, a, big) in [(icons::SKIP_BACK, Action::Previous, false), (if self.playing() { icons::PAUSE } else { icons::PLAY }, Action::PlayPause, true), (icons::SKIP_FORWARD, Action::Next, false)] {
            let b = icon_button(i, a.label()).size(if big { 19.0 } else { 17.0 }).filled();
            if mid.add(if big { b.pad(10.0).solid() } else { b }).clicked() {
                todo = Some(a);
            }
        }
        let mut c = ui.new_child(UiBuilder::new().id_salt("right").max_rect(row.shrink2(vec2(12.0, 0.0)).with_min_x(row.center().x + 90.0)).layout(Layout::right_to_left(Align::Center)));
        if c.add(icon_button(icons::CARET_UP, "Show the player").size(18.0)).clicked() {
            self.page = Page::Player;
        }
        if c.available_width() > 190.0 {
            c.allocate_ui_with_layout(vec2(150.0, 40.0), Layout::left_to_right(Align::Center), |ui| self.volume_control(ui, false));
        }
        if let Some(a) = todo {
            self.act(a);
        }
        if self.playing() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Bitrate and so on of a stream, for lists.
    pub fn stream_kind_icon(k: Option<Kind>) -> &'static str {
        match k {
            Some(Kind::Video) => icons::MONITOR,
            Some(Kind::Audio) => icons::SPEAKER_HIGH,
            Some(Kind::Subtitle) => icons::SUBTITLES,
            None => icons::FILE,
        }
    }
}

/// Draws a picture so that it fills `r` without being distorted.
pub fn fill_image(p: &Painter, r: Rect, t: &TextureHandle, round: f32) {
    let s = t.resolution_vec2();
    let k = (r.width() / s.x).max(r.height() / s.y);
    let uv = Rect::from_center_size(pos2(0.5, 0.5), r.size() / (s * k));
    p.add(epaint::RectShape::filled(r, round, Color32::WHITE).with_texture(t.id(), uv));
}

fn p_menu_style(ui: &mut Ui) {
    let v = ui.ctx().global_style().visuals.clone();
    ui.style_mut().visuals = v;
    ui.spacing_mut().item_spacing.y = 1.0;
}

pub fn menu_of<'a>(r: &Response) -> Popup<'a> {
    popup(r, PopupCloseBehavior::CloseOnClick).align(RectAlign::TOP_END)
}
