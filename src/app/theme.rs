//! Colours, fonts and the overall look.

use crate::settings::{Settings, Theme};
use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText, Shadow, Stroke, TextStyle, Ui, Visuals, vec2};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub accent: Color32,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const DANGER: Color32 = rgb(0xF0524F);
pub const GOOD: Color32 = rgb(0x3FBF7F);

impl Palette {
    pub fn new(theme: Theme, accent: [u8; 3], system_dark: bool) -> Palette {
        let accent = Color32::from_rgb(accent[0], accent[1], accent[2]);
        let dark = Palette {
            dark: true,
            bg: rgb(0x0D0E12),
            surface: rgb(0x15171D),
            raised: rgb(0x1E2129),
            hover: rgb(0x292D37),
            line: Color32::from_white_alpha(18),
            text: rgb(0xF1F2F5),
            dim: rgb(0xA3A9B5),
            faint: rgb(0x727987),
            accent,
        };
        match theme {
            Theme::Dark => dark,
            Theme::System if system_dark => dark,
            Theme::Black => Palette { bg: Color32::BLACK, surface: rgb(0x0B0B0E), raised: rgb(0x16171B), hover: rgb(0x222328), ..dark },
            _ => Palette {
                dark: false,
                bg: rgb(0xF3F4F7),
                surface: rgb(0xFFFFFF),
                raised: rgb(0xE9EBF0),
                hover: rgb(0xDDE0E7),
                line: Color32::from_black_alpha(22),
                text: rgb(0x15171C),
                dim: rgb(0x565D6A),
                faint: rgb(0x868D9A),
                accent,
            },
        }
    }

    /// For controls that lie over the picture, whatever the theme.
    pub fn over_video(accent: Color32) -> Palette {
        Palette {
            dark: true,
            bg: Color32::BLACK,
            surface: Color32::from_rgba_unmultiplied(18, 20, 25, 242),
            raised: Color32::from_white_alpha(26),
            hover: Color32::from_white_alpha(38),
            line: Color32::from_white_alpha(28),
            text: Color32::WHITE,
            dim: Color32::from_white_alpha(190),
            faint: Color32::from_white_alpha(130),
            accent,
        }
    }

    /// The colours are kept in egui's style, so that a part of the window can have its own.
    pub fn of(v: &Visuals) -> Palette {
        Palette {
            dark: v.dark_mode,
            bg: v.panel_fill,
            surface: v.window_fill,
            raised: v.widgets.inactive.bg_fill,
            hover: v.widgets.hovered.bg_fill,
            line: v.window_stroke.color,
            text: v.widgets.active.fg_stroke.color,
            dim: v.widgets.noninteractive.fg_stroke.color,
            faint: v.weak_text_color.unwrap_or(v.widgets.noninteractive.fg_stroke.color),
            accent: v.selection.stroke.color,
        }
    }

    pub fn apply(&self, v: &mut Visuals) {
        v.dark_mode = self.dark;
        v.panel_fill = self.bg;
        v.window_fill = self.surface;
        v.window_stroke = Stroke::new(1.0, self.line);
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(12);
        v.extreme_bg_color = self.raised;
        v.text_edit_bg_color = Some(self.raised);
        v.faint_bg_color = self.raised;
        v.weak_text_color = Some(self.faint);
        v.hyperlink_color = self.accent;
        v.selection.bg_fill = self.accent.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, self.accent);
        v.text_cursor.stroke = Stroke::new(2.0, self.accent);
        v.slider_trailing_fill = true;
        v.button_frame = true;
        let shadow = Shadow { offset: [0, 10], blur: 28, spread: 0, color: Color32::from_black_alpha(if self.dark { 120 } else { 50 }) };
        v.window_shadow = shadow;
        v.popup_shadow = shadow;
        let w = &mut v.widgets;
        for (s, fill, text) in [
            (&mut w.noninteractive, self.surface, self.dim),
            (&mut w.inactive, self.raised, self.text),
            (&mut w.hovered, self.hover, self.text),
            (&mut w.active, self.hover, self.text),
            (&mut w.open, self.hover, self.text),
        ] {
            s.bg_fill = fill;
            s.weak_bg_fill = fill;
            s.bg_stroke = Stroke::NONE;
            s.fg_stroke = Stroke::new(1.0, text);
            s.corner_radius = CornerRadius::same(8);
            s.expansion = 0.0;
        }
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.line);
    }

    /// Text on top of the accent colour.
    pub fn on_accent(&self) -> Color32 {
        let l = |c: u8| (c as f32 / 255.0).powf(2.2);
        let y = 0.2126 * l(self.accent.r()) + 0.7152 * l(self.accent.g()) + 0.0722 * l(self.accent.b());
        if y > 0.42 { rgb(0x14161A) } else { Color32::WHITE }
    }
}

pub fn pal(ui: &Ui) -> Palette {
    Palette::of(ui.visuals())
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}
pub fn icon_font_filled(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons-fill".into()))
}

/// Text of a given size and weight.
pub fn text(s: impl Into<String>, size: f32, weight: f32) -> RichText {
    RichText::new(s).size(size).variation(b"wght", weight)
}

pub fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::empty();
    let mut add = |name: &str, data: &'static [u8]| {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
    };
    add("inter", include_bytes!("../../assets/fonts/inter.ttf"));
    add("icons", include_bytes!("../../assets/fonts/icons-regular.ttf"));
    add("icons-fill", include_bytes!("../../assets/fonts/icons-fill.ttf"));
    let text = vec!["inter".to_string(), "icons".to_string()];
    f.families.insert(FontFamily::Proportional, text.clone());
    f.families.insert(FontFamily::Monospace, text);
    f.families.insert(FontFamily::Name("icons".into()), vec!["icons".into(), "inter".into()]);
    f.families.insert(FontFamily::Name("icons-fill".into()), vec!["icons-fill".into(), "inter".into()]);
    f
}

/// Adds a font from the system behind the bundled ones, for scripts they lack.
pub fn add_fallback(ctx: &egui::Context, name: String, data: Vec<u8>, index: u32) {
    let mut d = FontData::from_owned(data);
    d.index = index;
    let families = vec![InsertFontFamily { family: FontFamily::Proportional, priority: FontPriority::Lowest }];
    ctx.add_font(FontInsert { name, data: d, families });
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.options_mut(|o| {
        o.zoom_with_keyboard = false;
        o.theme_preference = egui::ThemePreference::Dark;
    });
}

/// Applies the user's choice of colours and size.
pub fn apply(ctx: &egui::Context, s: &Settings) -> Palette {
    let system_dark = ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark);
    let p = Palette::new(s.theme, s.accent, system_dark);
    ctx.all_styles_mut(|st| {
        p.apply(&mut st.visuals);
        st.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Button, FontId::proportional(13.5)),
            (TextStyle::Heading, FontId::proportional(20.0)),
            (TextStyle::Monospace, FontId::proportional(12.5)),
        ]
        .into();
        let sp = &mut st.spacing;
        sp.item_spacing = vec2(8.0, 6.0);
        sp.button_padding = vec2(12.0, 7.0);
        sp.menu_margin = Margin::same(6);
        sp.window_margin = Margin::same(18);
        sp.interact_size = vec2(32.0, 30.0);
        sp.scroll.bar_width = 8.0;
        sp.scroll.floating = true;
        sp.scroll.floating_width = 4.0;
        sp.scroll.floating_allocated_width = 0.0;
        sp.scroll.dormant_handle_opacity = 0.25;
        sp.scroll.active_handle_opacity = 0.5;
        sp.scroll.interact_handle_opacity = 0.8;
        sp.scroll.dormant_background_opacity = 0.0;
        sp.scroll.active_background_opacity = 0.0;
        sp.scroll.interact_background_opacity = 0.0;
        sp.scroll.fade.strength = 0.0;
        sp.tooltip_width = 320.0;
        st.interaction.selectable_labels = false;
        st.interaction.tooltip_delay = 0.45;
        st.animation_time = 0.12;
    });
    ctx.set_zoom_factor(s.ui_scale.clamp(0.7, 2.5));
    p
}
