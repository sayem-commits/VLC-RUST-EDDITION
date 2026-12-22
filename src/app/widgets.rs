//! Building blocks of the interface.

use super::theme::{Palette, icon_font, icon_font_filled, pal, text};
use egui::*;

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    Color32::from(a * (1.0 - t) + b * t)
}

/// One line of text at a position, cut off with … if it is too long. Returns its width.
pub fn put_text(p: &Painter, pos: Pos2, align: Align2, s: &str, size: f32, weight: f32, color: Color32, max: f32) -> f32 {
    let g = line(p, s, size, weight, color, max);
    let r = align.anchor_size(pos, g.size());
    let w = g.size().x;
    p.galley(r.min, g, color);
    w
}

/// egui draws words that run from right to left correctly, but one after the other from the left.
/// This puts them in the order they are read in.
pub fn reading_order(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.chars().any(|c| matches!(c as u32, 0x590..=0x8FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)) {
        return s.into();
    }
    let info = unicode_bidi::BidiInfo::new(s, None);
    let mut out = String::with_capacity(s.len());
    for p in &info.paragraphs {
        let (levels, runs) = info.visual_runs(p, p.range.clone());
        for r in runs {
            let t = &s[r.clone()];
            if levels[r.start].is_rtl() {
                // Words, and each space and sign between them, the last one first. Brackets turn
                // round.
                let word = |c: char| c.is_alphanumeric() || !c.is_ascii() && !c.is_whitespace();
                let mut parts: Vec<&str> = vec![];
                let mut from = 0;
                for (i, c) in t.char_indices() {
                    let cut = i > 0 && !(word(c) && t[..i].ends_with(word));
                    if cut {
                        parts.push(&t[from..i]);
                        from = i;
                    }
                }
                parts.push(&t[from..]);
                out.extend(parts.into_iter().rev().map(|w| match w {
                    "(" => ")",
                    ")" => "(",
                    "[" => "]",
                    "]" => "[",
                    w => w,
                }));
            } else {
                out += t;
            }
        }
    }
    out.into()
}

pub fn line(p: &Painter, s: &str, size: f32, weight: f32, color: Color32, max: f32) -> std::sync::Arc<Galley> {
    let shown = reading_order(s);
    let g = one_line(p, &shown, size, weight, color, max);
    if !g.elided || matches!(shown, std::borrow::Cow::Borrowed(_)) {
        return g;
    }
    // The end of such a text is at the left: leave words out there.
    let mut words: Vec<&str> = s.split_whitespace().collect();
    while words.len() > 1 {
        words.pop();
        let g = one_line(p, &format!("…{}", reading_order(&words.join(" "))), size, weight, color, max);
        if !g.elided {
            return g;
        }
    }
    g
}

fn one_line(p: &Painter, s: &str, size: f32, weight: f32, color: Color32, max: f32) -> std::sync::Arc<Galley> {
    let mut job = text::LayoutJob::default();
    let mut f = TextFormat { font_id: FontId::proportional(size), color, ..Default::default() };
    f.coords.push(b"wght", weight);
    job.append(s, 0.0, f);
    job.wrap = text::TextWrapping::truncate_at_width(max.max(1.0));
    p.layout_job(job)
}

pub fn put_icon(p: &Painter, center: Pos2, icon: &str, size: f32, filled: bool, color: Color32) {
    let font = if filled { icon_font_filled(size) } else { icon_font(size) };
    let g = p.layout_no_wrap(icon.into(), font, color);
    // Centre the drawing itself: font metrics leave it a little too low.
    let off = g.rect.center().to_vec2();
    p.galley(center - off, g, color);
}

#[derive(Clone, Copy)]
pub struct IconButton<'a> {
    icon: &'a str,
    size: f32,
    pad: f32,
    on: bool,
    filled: bool,
    solid: bool,
    tip: &'a str,
    keys: Option<&'a str>,
    enabled: bool,
}

/// A round button with an icon.
pub fn icon_button<'a>(icon: &'a str, tip: &'a str) -> IconButton<'a> {
    IconButton { icon, size: 20.0, pad: 8.0, on: false, filled: false, solid: false, tip, keys: None, enabled: true }
}
impl<'a> IconButton<'a> {
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self.pad = s * 0.4;
        self
    }
    pub fn pad(mut self, p: f32) -> Self {
        self.pad = p;
        self
    }
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    pub fn filled(mut self) -> Self {
        self.filled = true;
        self
    }
    /// With the accent colour behind it.
    pub fn solid(mut self) -> Self {
        self.solid = true;
        self.filled = true;
        self
    }
    pub fn keys(mut self, k: &'a str) -> Self {
        self.keys = Some(k);
        self
    }
    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }
}
impl Widget for IconButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let d = self.size + self.pad * 2.0;
        let (rect, r) = ui.allocate_exact_size(vec2(d, d), if self.enabled { Sense::click() } else { Sense::hover() });
        r.widget_info(|| WidgetInfo::labeled(Role::Button, self.enabled, self.tip));
        if ui.is_rect_visible(rect) {
            let p = pal(ui);
            let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered() && self.enabled, 0.1);
            let press = ui.ctx().animate_bool_with_time(r.id.with("press"), r.is_pointer_button_down_on(), 0.06);
            let paint = ui.painter();
            let radius = d / 2.0 * (1.0 - 0.06 * press);
            if self.solid {
                paint.circle_filled(rect.center(), radius * (1.0 + 0.04 * hot), lerp_color(p.accent, Color32::WHITE, 0.12 * hot));
            } else if hot > 0.0 {
                paint.circle_filled(rect.center(), radius, p.hover.gamma_multiply(hot));
            }
            if r.has_focus() {
                paint.circle_stroke(rect.center(), radius + 1.0, Stroke::new(1.5, p.accent));
            }
            let c = match () {
                _ if !self.enabled => p.faint.gamma_multiply(0.6),
                _ if self.solid => p.on_accent(),
                _ if self.on => p.accent,
                _ => lerp_color(lerp_color(p.dim, p.text, 0.6), p.text, hot),
            };
            put_icon(paint, rect.center(), self.icon, self.size * (1.0 - 0.06 * press), self.filled || self.on, c);
        }
        match self.keys {
            _ if self.tip.is_empty() => r,
            Some(k) if !k.is_empty() => r.on_hover_ui(|ui| {
                ui.horizontal(|ui| {
                    ui.label(text(self.tip, 12.5, 450.0).color(pal(ui).text));
                    ui.label(text(k, 11.5, 500.0).color(pal(ui).faint));
                });
            }),
            _ => r.on_hover_text(text(self.tip, 12.5, 450.0)),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Btn {
    Primary,
    Normal,
    Quiet,
    Danger,
}

/// A button with an optional icon and a label.
pub fn button(ui: &mut Ui, icon: &str, label: &str, style: Btn) -> Response {
    button_opt(ui, icon, label, style, true)
}
pub fn button_opt(ui: &mut Ui, icon: &str, label: &str, style: Btn, enabled: bool) -> Response {
    let p = pal(ui);
    let g = line(ui.painter(), label, 13.5, 550.0, p.text, f32::INFINITY);
    let iw = if icon.is_empty() { 0.0 } else { 17.0 };
    let gap = if icon.is_empty() || label.is_empty() { 0.0 } else { 8.0 };
    let size = vec2(g.size().x + iw + gap + 28.0, 34.0);
    let (rect, r) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    r.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered() && enabled, 0.1);
        let down = r.is_pointer_button_down_on();
        let (fill, fg) = match style {
            Btn::Primary => (lerp_color(p.accent, Color32::WHITE, 0.12 * hot), p.on_accent()),
            Btn::Normal => (lerp_color(p.raised, p.hover, hot), p.text),
            Btn::Quiet => (p.hover.gamma_multiply(hot), p.text),
            Btn::Danger => (super::theme::DANGER.gamma_multiply(0.85 + 0.15 * hot), Color32::WHITE),
        };
        let k = if enabled { 1.0 } else { 0.4 };
        let paint = ui.painter();
        paint.rect_filled(rect.shrink(if down { 0.8 } else { 0.0 }), 9.0, fill.gamma_multiply(k));
        if r.has_focus() {
            paint.rect_stroke(rect, 9.0, Stroke::new(1.5, p.accent), StrokeKind::Outside);
        }
        let mut x = rect.center().x - (g.size().x + iw + gap) / 2.0;
        if iw > 0.0 {
            put_icon(paint, pos2(x + iw / 2.0, rect.center().y), icon, iw, style == Btn::Primary, fg.gamma_multiply(k));
            x += iw + gap;
        }
        put_text(paint, pos2(x, rect.center().y), Align2::LEFT_CENTER, label, 13.5, 550.0, fg.gamma_multiply(k), f32::INFINITY);
    }
    r
}

/// An on/off switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(40.0, 24.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, ""));
    let p = pal(ui);
    let t = ui.ctx().animate_bool_with_time(r.id, *on, 0.14);
    let hot = ui.ctx().animate_bool_with_time(r.id.with("hot"), r.hovered(), 0.1);
    let paint = ui.painter();
    paint.rect_filled(rect, 12.0, lerp_color(lerp_color(p.hover, p.faint, 0.35 + 0.15 * hot), p.accent, t));
    if r.has_focus() {
        paint.rect_stroke(rect, 12.0, Stroke::new(1.5, p.text), StrokeKind::Outside);
    }
    let x = lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    paint.circle_filled(pos2(x, rect.center().y), 8.6, Color32::WHITE);
    r
}

pub struct Slide {
    pub range: std::ops::RangeInclusive<f32>,
    /// Double-click returns to this value.
    pub reset: f32,
    pub width: f32,
    /// Where the filled part starts; the left end if `None`.
    pub from: Option<f32>,
    pub step: f32,
    pub log: bool,
    /// A value to point out on the track.
    pub mark: Option<f32>,
}
impl Slide {
    pub fn new(range: std::ops::RangeInclusive<f32>, reset: f32) -> Self {
        let from = (*range.start() < 0.0 && *range.end() > 0.0).then_some(0.0);
        Slide { range, reset, width: 180.0, from, step: 0.0, log: false, mark: None }
    }
    pub fn width(mut self, w: f32) -> Self {
        self.width = w;
        self
    }
    pub fn from(mut self, v: f32) -> Self {
        self.from = Some(v);
        self
    }
    pub fn step(mut self, s: f32) -> Self {
        self.step = s;
        self
    }
    pub fn log(mut self) -> Self {
        self.log = true;
        self
    }
    fn to_unit(&self, v: f32) -> f32 {
        let (a, b) = (*self.range.start(), *self.range.end());
        if self.log { ((v.max(1e-9) / a).ln() / (b / a).ln()).clamp(0.0, 1.0) } else { ((v - a) / (b - a)).clamp(0.0, 1.0) }
    }
    fn of_unit(&self, t: f32) -> f32 {
        let (a, b) = (*self.range.start(), *self.range.end());
        let v = if self.log { a * (b / a).powf(t) } else { a + (b - a) * t };
        let v = if self.step > 0.0 { (v / self.step).round() * self.step } else { v };
        v.clamp(a, b)
    }
    pub fn show(self, ui: &mut Ui, v: &mut f32) -> Response {
        let (rect, mut r) = ui.allocate_exact_size(vec2(self.width, 24.0), Sense::click_and_drag());
        let old = *v;
        let track = rect.shrink2(vec2(8.0, 0.0));
        if r.double_clicked() {
            *v = self.reset;
        } else if let Some(pos) = r.interact_pointer_pos().filter(|_| r.dragged() || r.is_pointer_button_down_on()) {
            *v = self.of_unit(((pos.x - track.left()) / track.width()).clamp(0.0, 1.0));
        }
        if r.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(r.id, EventFilter { horizontal_arrows: true, ..Default::default() }));
            let d = ui.input(|i| i.num_presses(Key::ArrowRight) as f32 - i.num_presses(Key::ArrowLeft) as f32);
            if d != 0.0 {
                let t = self.to_unit(*v) + d * 0.02;
                *v = if self.step > 0.0 { (*v + d * self.step).clamp(*self.range.start(), *self.range.end()) } else { self.of_unit(t.clamp(0.0, 1.0)) };
            }
        }
        if *v != old {
            r.mark_changed();
        }
        r.widget_info(|| WidgetInfo::slider(true, *v as f64, ""));
        let p = pal(ui);
        let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.dragged(), 0.1);
        let y = rect.center().y;
        let x = |t: f32| track.left() + track.width() * t;
        let paint = ui.painter();
        let bar = |a: f32, b: f32| Rect::from_x_y_ranges(a..=b, y - 2.0..=y + 2.0);
        paint.rect_filled(bar(track.left(), track.right()), 2.0, lerp_color(p.hover, p.faint, 0.25));
        let (at, from) = (x(self.to_unit(*v)), x(self.from.map_or(0.0, |f| self.to_unit(f))));
        paint.rect_filled(bar(at.min(from), at.max(from)), 2.0, p.accent);
        if let Some(m) = self.mark {
            paint.rect_filled(Rect::from_center_size(pos2(x(self.to_unit(m)), y), vec2(2.0, 9.0)), 1.0, p.dim);
        }
        if self.from.is_some_and(|f| f > *self.range.start()) {
            paint.circle_filled(pos2(from, y), 2.5, p.dim);
        }
        paint.circle_filled(pos2(at, y), 6.5 + 1.2 * hot, p.accent);
        paint.circle_filled(pos2(at, y), 3.0 + 0.4 * hot, Color32::WHITE);
        r
    }
}

/// A row of choices of which one is active.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, v: &mut T, items: &[(T, &str)]) -> bool {
    let p = pal(ui);
    let gs: Vec<_> = items.iter().map(|(_, l)| line(ui.painter(), l, 12.5, 550.0, p.text, f32::INFINITY)).collect();
    let w: f32 = gs.iter().map(|g| g.size().x + 24.0).sum::<f32>() + 6.0;
    let (rect, base) = ui.allocate_exact_size(vec2(w, 32.0), Sense::hover());
    ui.painter().rect_filled(rect, 9.0, p.raised);
    let mut x = rect.left() + 3.0;
    let mut changed = false;
    for (i, ((val, label), g)) in items.iter().zip(&gs).enumerate() {
        let r = Rect::from_min_size(pos2(x, rect.top() + 3.0), vec2(g.size().x + 24.0, 26.0));
        x = r.right();
        let resp = ui.interact(r, base.id.with(i), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, *val == *v, *label));
        if resp.clicked() && *val != *v {
            *v = *val;
            changed = true;
        }
        let on = ui.ctx().animate_bool_with_time(resp.id, *val == *v, 0.12);
        if on > 0.0 {
            let fill = if p.dark { lerp_color(p.hover, p.faint, 0.3) } else { p.surface };
            ui.painter().rect_filled(r, 7.0, fill.gamma_multiply(on));
        }
        let c = lerp_color(if resp.hovered() { p.text } else { p.dim }, p.text, on);
        put_text(ui.painter(), r.center(), Align2::CENTER_CENTER, label, 12.5, 550.0, c, f32::INFINITY);
    }
    changed
}

/// A button that opens a list. `add` returns true to close it.
pub fn dropdown(ui: &mut Ui, label: &str, width: f32, add: impl FnOnce(&mut Ui)) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
    let p = pal(ui);
    let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.1);
    ui.painter().rect_filled(rect, 9.0, lerp_color(p.raised, p.hover, hot));
    if r.has_focus() {
        ui.painter().rect_stroke(rect, 9.0, Stroke::new(1.5, p.accent), StrokeKind::Outside);
    }
    put_text(ui.painter(), rect.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, label, 13.0, 480.0, p.text, width - 40.0);
    put_icon(ui.painter(), rect.right_center() - vec2(16.0, 0.0), super::icons::CARET_DOWN, 13.0, false, p.dim);
    popup(&r, PopupCloseBehavior::CloseOnClick).align(RectAlign::BOTTOM_START).show(|ui| {
        ui.set_min_width(width - 12.0);
        ScrollArea::vertical().max_height(320.0).show(ui, add);
    });
    r
}

pub fn popup<'a>(r: &Response, close: PopupCloseBehavior) -> Popup<'a> {
    Popup::from_toggle_button_response(r).close_behavior(close).gap(6.0).frame(menu_frame(&Palette::of(&r.ctx.global_style().visuals)))
}

pub fn menu_frame(p: &Palette) -> Frame {
    let shadow = Shadow { offset: [0, 10], blur: 28, spread: 0, color: Color32::from_black_alpha(if p.dark { 120 } else { 50 }) };
    Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(12.0).inner_margin(6.0).shadow(shadow)
}

pub struct Item<'a> {
    pub icon: &'a str,
    pub label: &'a str,
    pub hint: &'a str,
    pub on: Option<bool>,
    pub enabled: bool,
    pub more: bool,
}

/// One line of a menu.
pub fn item<'a>(icon: &'a str, label: &'a str) -> Item<'a> {
    Item { icon, label, hint: "", on: None, enabled: true, more: false }
}
impl<'a> Item<'a> {
    pub fn hint(mut self, h: &'a str) -> Self {
        self.hint = h;
        self
    }
    pub fn on(mut self, on: bool) -> Self {
        self.on = Some(on);
        self
    }
    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }
}
impl Widget for Item<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let p = pal(ui);
        let g = line(ui.painter(), self.label, 13.0, 460.0, p.text, 380.0);
        let hint = line(ui.painter(), self.hint, 11.5, 450.0, p.faint, 200.0);
        let left = 34.0;
        let need = left + g.size().x + if self.hint.is_empty() { 0.0 } else { 24.0 + hint.size().x } + if self.more { 26.0 } else { 12.0 };
        // All lines of a menu are as wide as its longest one, which only the previous frame knows.
        let id = ui.scope_id().with("menu width");
        let now = ui.ctx().cumulative_pass_nr();
        let (pass, widest, before) = ui.data(|d| d.get_temp::<(u64, f32, f32)>(id)).unwrap_or((0, 0.0, 0.0));
        let (widest, before) = if pass == now { (widest.max(need), before) } else { (need, if pass + 1 == now { widest } else { 0.0 }) };
        ui.data_mut(|d| d.insert_temp(id, (now, widest, before)));
        let w = need.max(before).max(170.0).max(ui.min_rect().width()).min(ui.available_width().max(need));
        let (rect, r) = ui.allocate_exact_size(vec2(w, 32.0), if self.enabled { Sense::click() } else { Sense::hover() });
        r.widget_info(|| WidgetInfo::labeled(Role::Button, self.enabled, self.label));
        if ui.is_rect_visible(rect) {
            let open = self.more && r.contains_pointer();
            if (r.hovered() || open || r.has_focus()) && self.enabled {
                ui.painter().rect_filled(rect, 8.0, p.hover);
            }
            let k = if self.enabled { 1.0 } else { 0.4 };
            let on = self.on == Some(true);
            let c = if on { p.accent } else { p.dim };
            let icon = if on && self.icon.is_empty() { super::icons::CHECK } else { self.icon };
            if !icon.is_empty() {
                put_icon(ui.painter(), rect.left_center() + vec2(17.0, 0.0), icon, 16.0, on && !self.icon.is_empty(), c.gamma_multiply(k));
            }
            let c = if on { p.accent } else { p.text };
            put_text(ui.painter(), rect.left_center() + vec2(left, 0.0), Align2::LEFT_CENTER, self.label, 13.0, if on { 550.0 } else { 460.0 }, c.gamma_multiply(k), 380.0);
            let mut right = rect.right_center() - vec2(12.0, 0.0);
            if self.more {
                put_icon(ui.painter(), right - vec2(2.0, 0.0), super::icons::CARET_RIGHT, 12.0, false, p.faint);
                right.x -= 16.0;
            }
            if !self.hint.is_empty() {
                put_text(ui.painter(), right, Align2::RIGHT_CENTER, self.hint, 11.5, 450.0, p.faint.gamma_multiply(k), 200.0);
            }
        }
        r
    }
}

/// A menu line that opens another menu beside it.
pub fn submenu(ui: &mut Ui, icon: &str, label: &str, add: impl FnOnce(&mut Ui)) {
    let r = ui.add(Item { more: true, ..item(icon, label) });
    let style = ui.style().clone();
    containers::menu::SubMenu::new().config(containers::menu::MenuConfig::new().submenu_gap(8.0).style(move |s: &mut egui::Style| *s = (*style).clone())).show(ui, &r, |ui| {
        ScrollArea::vertical().max_height(460.0).show(ui, add);
    });
}

pub fn separator(ui: &mut Ui) {
    let w = ui.min_rect().width().max(20.0);
    let (r, _) = ui.allocate_exact_size(vec2(w.min(ui.available_width()), 9.0), Sense::hover());
    ui.painter().hline(r.left() + 8.0..=r.right() - 8.0, r.center().y, Stroke::new(1.0, pal(ui).line));
}

/// A small heading inside menus and panels.
pub fn caption(ui: &mut Ui, s: &str) {
    ui.add_space(2.0);
    ui.label(text(s, 11.5, 600.0).color(pal(ui).faint));
}

pub fn chip(ui: &mut Ui, label: &str, on: bool) -> Response {
    let p = pal(ui);
    let g = line(ui.painter(), label, 12.5, 550.0, p.text, f32::INFINITY);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 22.0, 28.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, label));
    let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.1);
    let fill = if on { p.accent } else { lerp_color(p.raised, p.hover, hot) };
    ui.painter().rect_filled(rect, 14.0, fill);
    if r.has_focus() {
        ui.painter().rect_stroke(rect, 14.0, Stroke::new(1.5, p.text), StrokeKind::Outside);
    }
    put_text(ui.painter(), rect.center(), Align2::CENTER_CENTER, label, 12.5, 550.0, if on { p.on_accent() } else { p.text }, f32::INFINITY);
    r
}

/// A group of settings.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(16, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .inner
}

/// A setting: what it is on the left, its control on the right.
pub fn row(ui: &mut Ui, title: &str, about: &str, control: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.push_id(title, |ui| {
        let w = ui.available_width();
        let id = ui.scope_id().with("left");
        let title = WidgetText::from(super::theme::text(title, 13.5, 500.0).color(p.text));
        let about = WidgetText::from(super::theme::text(about, 12.0, 400.0).color(p.faint));
        let texts = |ui: &Ui, w: f32| {
            let t = title.clone().into_galley(ui, Some(TextWrapMode::Truncate), w, TextStyle::Body);
            let a = (!about.is_empty()).then(|| about.clone().into_galley(ui, Some(TextWrapMode::Wrap), w, TextStyle::Body));
            let h = t.size().y + a.as_ref().map_or(0.0, |a| 2.0 + a.size().y);
            (t, a, h)
        };
        // How much room the control leaves is only known from the last time it was drawn.
        let last = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(w * 0.6);
        let high = texts(ui, last).2 + if about.is_empty() { 27.0 } else { 20.0 };
        ui.allocate_ui_with_layout(vec2(w, high), Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_height(high);
            control(ui);
            ui.add_space(8.0);
            let left = ui.available_width();
            if (left - last).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(id, left));
                ui.ctx().request_repaint();
            }
            let (t, a, h) = texts(ui, left);
            let (r, resp) = ui.allocate_exact_size(vec2(left, h), Sense::hover());
            resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, t.text()));
            let below = r.top() + t.size().y + 2.0;
            ui.painter().galley(r.min, t, p.text);
            if let Some(a) = a {
                ui.painter().galley(pos2(r.left(), below), a, p.faint);
            }
        });
    });
}

pub fn field(text: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(text).margin(Margin::symmetric(10, 7)).align(Align2::LEFT_CENTER)
}

/// An egui sense that lets clicks and drags through only where nothing else is.
pub fn blocker(ui: &mut Ui, rect: Rect, name: &str) -> Response {
    ui.interact(rect, ui.scope_id().with(name), Sense::click_and_drag())
}

/// Darkens towards an edge, for text over the picture.
pub fn shade(p: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    // Several steps with a curve look smoother than one straight ramp.
    const N: u32 = 8;
    for i in 0..=N {
        let t = i as f32 / N as f32;
        let y = lerp(rect.top()..=rect.bottom(), t);
        let e = t * t * (3.0 - 2.0 * t);
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * e).round() as u8;
        let c = Color32::from_rgba_premultiplied(mix(top.r(), bottom.r()), mix(top.g(), bottom.g()), mix(top.b(), bottom.b()), mix(top.a(), bottom.a()));
        m.colored_vertex(pos2(rect.left(), y), c);
        m.colored_vertex(pos2(rect.right(), y), c);
        if i > 0 {
            let k = i * 2;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k + 1, k);
        }
    }
    p.add(m);
}

pub fn spinner(ui: &Ui, center: Pos2, r: f32, color: Color32) {
    let t = ui.input(|i| i.time) as f32;
    let a = t * 5.0;
    let n = 40;
    let pts = (0..=n).map(|i| {
        let a = a + i as f32 / n as f32 * 4.6;
        center + vec2(a.cos(), a.sin()) * r
    });
    ui.painter().add(Shape::line(pts.collect(), Stroke::new(r * 0.13, color)));
    ui.ctx().request_repaint();
}

/// Hours only when there are any.
pub fn clock(t: f64) -> String {
    let neg = t < 0.0;
    let s = t.abs() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    let sign = if neg { "-" } else { "" };
    if h > 0 { format!("{sign}{h}:{m:02}:{s:02}") } else { format!("{sign}{m}:{s:02}") }
}

/// Reads "90", "1:30", "1:02:03.5", "1h2m3s" or "50%".
pub fn parse_time(s: &str, duration: Option<f64>) -> Option<f64> {
    let s = s.trim().to_lowercase();
    if let Some(p) = s.strip_suffix('%') {
        return Some(p.trim().parse::<f64>().ok()? / 100.0 * duration?);
    }
    if s.contains(['h', 'm', 's']) {
        let mut t = 0.0;
        let mut n = String::new();
        for c in s.chars() {
            match c {
                'h' | 'm' | 's' => {
                    t += std::mem::take(&mut n).parse::<f64>().ok()? * match c {
                        'h' => 3600.0,
                        'm' => 60.0,
                        _ => 1.0,
                    }
                }
                ' ' => {}
                c => n.push(c),
            }
        }
        return n.is_empty().then_some(t);
    }
    s.split(':').try_fold(0.0, |a, p| p.trim().parse::<f64>().ok().filter(|v| *v >= 0.0).map(|v| a * 60.0 + v))
}

pub fn bytes(n: u64) -> String {
    let mut v = n as f64;
    for u in ["B", "KB", "MB", "GB"] {
        if v < 1000.0 {
            return if u == "B" { format!("{n} B") } else { format!("{v:.1} {u}") };
        }
        v /= 1024.0;
    }
    format!("{v:.2} TB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_from_right_to_left() {
        assert_eq!(reading_order("plain text"), "plain text");
        assert_eq!(reading_order("אב גד הו"), "הו גד אב");
        assert_eq!(reading_order("Film אב גד 7"), "Film 7 גד אב");
        assert_eq!(reading_order("אב (גד).mp4"), "mp4.(גד) אב");
    }

    #[test]
    fn times() {
        assert_eq!(clock(3725.9), "1:02:05");
        assert_eq!(clock(65.0), "1:05");
        assert_eq!(clock(-5.2), "-0:05");
        assert_eq!(parse_time("90", None), Some(90.0));
        assert_eq!(parse_time("1:30", None), Some(90.0));
        assert_eq!(parse_time("1:02:03.5", None), Some(3723.5));
        assert_eq!(parse_time("1h 2m 3s", None), Some(3723.0));
        assert_eq!(parse_time("50%", Some(200.0)), Some(100.0));
        assert_eq!(parse_time("50%", None), None);
        assert_eq!(parse_time("abc", None), None);
        assert_eq!(parse_time("1:-3", None), None);
        assert_eq!(bytes(1536), "1.5 KB");
    }
}
