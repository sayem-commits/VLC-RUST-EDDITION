//! The window itself: our own title bar, resizing, full screen and the mini player.

use super::theme::{DANGER, pal};
use super::widgets::put_icon;
use super::{App, Page, icons};
use crate::engine::Kind;
use egui::*;

/// What to go back to after the mini player.
pub struct Restore {
    size: Vec2,
    pos: Option<Pos2>,
    maximized: bool,
}

pub const BAR: f32 = 44.0;

impl App {
    pub fn is_fullscreen(&self) -> bool {
        self.ctx.input(|i| i.viewport().fullscreen == Some(true))
    }
    pub fn set_fullscreen(&mut self, on: bool) {
        if on != self.is_fullscreen() {
            if on {
                self.leave_mini();
            }
            self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
        }
    }
    pub fn apply_level(&self) {
        let top = self.set.always_on_top || self.mini.is_some();
        self.ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }));
    }

    pub fn toggle_mini(&mut self) {
        if self.mini.is_some() {
            return self.leave_mini();
        }
        if !self.player.is_open() {
            return;
        }
        let full = self.is_fullscreen();
        if full {
            self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        }
        let (size, pos, maximized, monitor) = self.ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect.map_or(vec2(1080.0, 640.0), |r| r.size()), v.outer_rect.map(|r| r.min), v.maximized == Some(true), v.monitor_size)
        });
        self.mini = Some(Restore { size, pos, maximized });
        if maximized {
            self.ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        }
        let ratio = self.info.as_ref().and_then(|i| i.of(Kind::Video).next().map(|v| (v.width as f32 * v.sar as f32, v.height as f32))).filter(|v| v.0 > 0.0 && v.1 > 0.0).map_or(16.0 / 9.0, |(w, h)| w / h);
        let s = vec2(400.0, (400.0 / ratio).clamp(160.0, 520.0)).round();
        self.ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(220.0, 120.0)));
        self.ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
        self.ctx.send_viewport_cmd(ViewportCommand::InnerSize(s));
        if let Some(m) = monitor {
            self.ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(m.x - s.x - 24.0, m.y - s.y - 64.0)));
        }
        self.page = Page::Player;
        self.panel = None;
        self.apply_level();
    }
    pub fn leave_mini(&mut self) {
        let Some(r) = self.mini.take() else { return };
        self.ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(super::MIN_SIZE.into()));
        self.ctx.send_viewport_cmd(ViewportCommand::Decorations(self.set.system_title_bar));
        self.ctx.send_viewport_cmd(ViewportCommand::InnerSize(r.size));
        if let Some(p) = r.pos {
            self.ctx.send_viewport_cmd(ViewportCommand::OuterPosition(p));
        }
        if r.maximized {
            self.ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        self.apply_level();
    }

    fn own_frame(&self) -> bool {
        !self.set.system_title_bar && !self.is_fullscreen() || self.mini.is_some()
    }

    /// Lets the edges of a window without a system frame resize it. They lie on top of everything, so
    /// that what is under them is not clicked at the same time.
    pub fn window_edges(&mut self) {
        let ctx = self.ctx.clone();
        if !self.own_frame() || ctx.input(|i| i.viewport().maximized == Some(true)) {
            return;
        }
        let r = ctx.viewport_rect();
        // How wide the edges are, and how far the corners reach along them.
        let (e, c) = (5.0, 16.0);
        let sides = [r.with_max_x(r.left() + e), r.with_min_x(r.right() - e), r.with_max_y(r.top() + e), r.with_min_y(r.bottom() - e)];
        for (i, side) in sides.into_iter().enumerate() {
            let area = Area::new(Id::unique(("window edge", i))).order(Order::Foreground).fixed_pos(side.min).movable(false).constrain(false).fade_in(false);
            let hit = area.show(&ctx, |ui| ui.allocate_rect(side, Sense::drag())).inner;
            let Some(p) = hit.hover_pos().or(hit.interact_pointer_pos()) else { continue };
            use ResizeDirection as D;
            let (l, t, rt, b) = (p.x < r.left() + c, p.y < r.top() + c, p.x > r.right() - c, p.y > r.bottom() - c);
            let (d, icon) = match i {
                _ if l && t => (D::NorthWest, CursorIcon::ResizeNwSe),
                _ if rt && b => (D::SouthEast, CursorIcon::ResizeNwSe),
                _ if rt && t => (D::NorthEast, CursorIcon::ResizeNeSw),
                _ if l && b => (D::SouthWest, CursorIcon::ResizeNeSw),
                0 => (D::West, CursorIcon::ResizeHorizontal),
                1 => (D::East, CursorIcon::ResizeHorizontal),
                2 => (D::North, CursorIcon::ResizeVertical),
                _ => (D::South, CursorIcon::ResizeVertical),
            };
            ctx.set_cursor_icon(icon);
            if hit.drag_started_by(PointerButton::Primary) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
            }
        }
    }

    /// Moves the window when an empty part of `r` is dragged, and maximises on a double click.
    pub fn drag_window(&self, r: &Response) {
        if r.drag_started_by(PointerButton::Primary) {
            self.ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if r.double_clicked() && self.mini.is_none() {
            let m = self.ctx.input(|i| i.viewport().maximized == Some(true));
            self.ctx.send_viewport_cmd(ViewportCommand::Maximized(!m));
        }
    }

    /// Minimise, maximise and close, at the top right of `bar`. Returns the space they take.
    pub fn window_buttons(&mut self, ui: &mut Ui, bar: Rect) -> f32 {
        if !self.own_frame() {
            return 0.0;
        }
        let max = self.ctx.input(|i| i.viewport().maximized == Some(true));
        let all: &[(&str, &str)] = if self.mini.is_some() { &[(icons::X, "Close")] } else { &[(icons::X, "Close"), (if max { icons::COPY } else { icons::RECTANGLE }, "Maximise"), (icons::MINUS, "Minimise")] };
        let w = 42.0;
        for (i, (icon, name)) in all.iter().enumerate() {
            let r = Rect::from_min_size(pos2(bar.right() - w * (i + 1) as f32, bar.top()), vec2(w, bar.height().min(40.0)));
            let resp = ui.interact(r, ui.scope_id().with(("window", i)), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, *name));
            let p = pal(ui);
            let hot = resp.hovered();
            if hot {
                ui.painter().rect_filled(r, 0.0, if i == 0 { DANGER } else { p.hover });
            }
            put_icon(ui.painter(), r.center(), icon, 15.0, false, if hot && i == 0 { Color32::WHITE } else if hot { p.text } else { p.dim });
            if resp.clicked() {
                match i {
                    0 => self.act(super::Action::Quit),
                    1 => self.ctx.send_viewport_cmd(ViewportCommand::Maximized(!max)),
                    _ => self.ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                }
            }
        }
        w * all.len() as f32
    }
}
