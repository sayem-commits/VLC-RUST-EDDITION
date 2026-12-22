//! The settings page.

use super::actions::{Action, keys_of, pretty, write};
use super::dialogs::{Dialog, Yes, keycap, rank};
use super::home::page_title;
use super::panels::percent;
use super::theme::{pal, text};
use super::widgets::*;
use super::{App, Pick, icons};
use crate::settings::*;
use egui::*;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Interface,
    Playback,
    Video,
    Audio,
    Subtitles,
    Network,
    Keys,
}

#[derive(Default)]
pub struct PrefsState {
    tab: Tab,
    search: String,
    /// The action whose key is being recorded.
    capture: Option<Action>,
    key_search: String,
}

impl PrefsState {
    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }
    pub fn show_keys(&mut self) {
        self.tab = Tab::Keys;
        self.search.clear();
    }
}

const ACCENTS: [[u8; 3]; 8] = [[255, 122, 26], [240, 78, 92], [236, 72, 153], [139, 108, 255], [64, 132, 255], [20, 176, 200], [46, 184, 114], [226, 176, 34]];

/// Shows a setting if it answers the search. Returns whether it did.
struct Rows<'a> {
    query: &'a str,
    section: &'static str,
    any: bool,
}
impl Rows<'_> {
    fn row(&mut self, ui: &mut Ui, title: &str, about: &str, control: impl FnOnce(&mut Ui)) {
        if !self.query.is_empty() && rank(&format!("{title} {about} {}", self.section), self.query).is_none_or(|r| r > 3) {
            return;
        }
        if self.any {
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(r.left()..=r.right(), r.top(), Stroke::new(1.0, pal(ui).line));
        }
        self.any = true;
        row(ui, title, about, control);
    }
    fn toggle(&mut self, ui: &mut Ui, title: &str, about: &str, v: &mut bool) {
        self.row(ui, title, about, |ui| {
            toggle(ui, v);
        });
    }
    fn choice<T: Copy + PartialEq>(&mut self, ui: &mut Ui, title: &str, about: &str, v: &mut T, all: &[T], label: impl Fn(T) -> &'static str) {
        self.row(ui, title, about, |ui| {
            dropdown(ui, label(*v), 190.0, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for x in all {
                    if ui.add(item("", label(*x)).on(*v == *x)).clicked() {
                        *v = *x;
                    }
                }
            });
        });
    }
    fn slide(&mut self, ui: &mut Ui, title: &str, about: &str, s: Slide, v: &mut f32, show: impl Fn(f32) -> String) {
        self.row(ui, title, about, |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(66.0, 24.0), Sense::hover());
            put_text(ui.painter(), r.right_center(), Align2::RIGHT_CENTER, &show(*v), 12.5, 540.0, pal(ui).text, 66.0);
            s.width(150.0).show(ui, v);
        });
    }
    fn number(&mut self, ui: &mut Ui, title: &str, about: &str, v: &mut f64, range: std::ops::RangeInclusive<f64>, unit: &str) {
        self.row(ui, title, about, |ui| {
            ui.add(DragValue::new(v).range(range).speed(0.5).max_decimals(1).suffix(format!(" {unit}")));
        });
    }
    fn text(&mut self, ui: &mut Ui, title: &str, about: &str, v: &mut String, hint: &str, secret: bool) {
        self.row(ui, title, about, |ui| {
            ui.add(field(v).hint_text(hint.to_string()).desired_width(210.0).password(secret));
        });
    }
}

impl App {
    pub fn settings_page(&mut self, ui: &mut Ui) {
        let mut st = std::mem::take(&mut self.prefs);
        ui.horizontal(|ui| {
            page_title(ui, "Settings");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(field(&mut st.search).hint_text("Search all settings").desired_width(220.0));
            });
        });
        ui.add_space(8.0);
        let tabs = [(Tab::Interface, "Interface"), (Tab::Playback, "Playback"), (Tab::Video, "Video"), (Tab::Audio, "Audio"), (Tab::Subtitles, "Subtitles"), (Tab::Network, "Network"), (Tab::Keys, "Shortcuts")];
        let q = st.search.trim().to_string();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (t, l) in tabs {
                if chip(ui, l, st.tab == t && q.is_empty()).clicked() {
                    st.tab = t;
                    st.search.clear();
                }
            }
        });
        ui.add_space(10.0);
        ScrollArea::vertical().id_salt(("settings", st.tab as u8)).auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width().min(860.0) - 6.0;
            ui.set_max_width(w);
            ui.spacing_mut().item_spacing.y = 8.0;
            let mut found = false;
            for (t, l) in tabs {
                if !(q.is_empty() && st.tab == t || !q.is_empty() && t != Tab::Keys) {
                    continue;
                }
                let mut r = Rows { query: &q, section: l, any: false };
                // Nothing is drawn around sections without a match.
                let before = ui.cursor().top();
                match t {
                    Tab::Interface => self.interface(ui, &mut r),
                    Tab::Playback => self.playback(ui, &mut r),
                    Tab::Video => self.video(ui, &mut r),
                    Tab::Audio => self.audio(ui, &mut r),
                    Tab::Subtitles => self.subtitles(ui, &mut r),
                    Tab::Network => self.network(ui, &mut r),
                    Tab::Keys => self.keys_tab(ui, &mut st),
                }
                found |= ui.cursor().top() > before + 1.0;
            }
            if !found {
                ui.label(text("No setting of that name.", 13.5, 450.0).color(pal(ui).faint));
            }
            ui.add_space(30.0);
        });
        if self.prefs.tab == Tab::Keys {
            st.tab = Tab::Keys;
        }
        self.prefs = st;
    }

    /// Draws a card, or nothing if none of its rows answers the search.
    fn group(ui: &mut Ui, r: &mut Rows, title: &str, mut run: impl FnMut(&mut Ui, &mut Rows)) {
        let id = ui.scope_id().with((title, r.section));
        let known = ui.data(|d| d.get_temp::<(String, bool)>(id));
        r.any = false;
        // Whether there is a match is only known after drawing, so draw unseen when it is not.
        let show = r.query.is_empty() || known.as_ref().is_none_or(|k| k.0 != r.query) || known.is_some_and(|k| k.1);
        if show {
            if !title.is_empty() {
                caption(ui, title);
            }
            card(ui, |ui| run(ui, r));
        } else {
            let mut c = ui.new_child(UiBuilder::new().invisible().sizing_pass());
            run(&mut c, r);
        }
        if !r.query.is_empty() {
            let (q, any) = (r.query.to_string(), r.any);
            if show && !any {
                ui.ctx().request_repaint();
            }
            ui.data_mut(|d| d.insert_temp(id, (q, any)));
        }
    }

    fn interface(&mut self, ui: &mut Ui, r: &mut Rows) {
        let s = &mut self.set;
        Self::group(ui, r, "Look", |ui, r| {
            r.row(ui, "Theme", "", |ui| {
                segmented(ui, &mut s.theme, &[(crate::settings::Theme::Dark, "Dark"), (crate::settings::Theme::Black, "Black"), (crate::settings::Theme::Light, "Light"), (crate::settings::Theme::System, "System")]);
            });
            r.row(ui, "Accent colour", "", |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().interact_size = vec2(26.0, 22.0);
                ui.color_edit_button_srgb(&mut s.accent);
                for c in ACCENTS.iter().rev() {
                    let (b, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                    let col = Color32::from_rgb(c[0], c[1], c[2]);
                    ui.painter().circle_filled(b.center(), if resp.hovered() { 10.5 } else { 9.5 }, col);
                    if s.accent == *c {
                        ui.painter().circle_stroke(b.center(), 12.0, Stroke::new(2.0, pal(ui).text));
                    }
                    if resp.clicked() {
                        s.accent = *c;
                    }
                }
            });
            r.row(ui, "Size of everything", "", |ui| {
                for v in [1.5, 1.25, 1.1, 1.0, 0.9f32] {
                    if chip(ui, &percent(v), (s.ui_scale - v).abs() < 0.01).clicked() {
                        s.ui_scale = v;
                    }
                }
            });
            r.toggle(ui, "System title bar", "Use the window frame of the operating system", &mut s.system_title_bar);
        });
        Self::group(ui, r, "While playing", |ui, r| {
            r.slide(ui, "Hide the controls after", "", Slide::new(0.5..=10.0, 2.5).step(0.5), &mut s.hide_controls_after, |v| format!("{v} s"));
            r.toggle(ui, "Preview pictures on the seek bar", "", &mut s.seek_previews);
            r.toggle(ui, "Show the title when a video starts", "", &mut s.show_title_on_start);
            r.toggle(ui, "Messages over the picture", "Volume, position and the like", &mut s.show_osd);
            r.toggle(ui, "Click pauses", "A click on the picture pauses and goes on", &mut s.pause_on_click);
            r.choice(ui, "Mouse wheel", "", &mut s.wheel, WheelAction::ALL, WheelAction::label);
            r.choice(ui, "Visualisation for music", "", &mut s.visualizer, Visualizer::ALL, Visualizer::label);
        });
        Self::group(ui, r, "Window", |ui, r| {
            r.toggle(ui, "Fit the window to the video", "", &mut s.resize_to_video);
            r.toggle(ui, "Start in full screen", "", &mut s.start_fullscreen);
            r.toggle(ui, "Always on top", "", &mut s.always_on_top);
            r.toggle(ui, "Pause when minimised", "", &mut s.pause_when_minimized);
            r.toggle(ui, "One window only", "Files opened from the file manager go to the window that is already there", &mut s.single_instance);
        });
        let mut reset = false;
        Self::group(ui, r, "", |ui, r| {
            r.row(ui, "Reset all settings", "Shortcuts stay as they are", |ui| {
                reset = button(ui, "", "Reset", Btn::Danger).clicked();
            });
        });
        if reset {
            self.dialog = Some(Dialog::Sure("Reset all settings?", "Everything on these pages goes back to how it was at the start.", Yes::ResetSettings));
        }
    }

    fn playback(&mut self, ui: &mut Ui, r: &mut Rows) {
        let mut pick = None;
        let (snap, rec) = (self.set.snapshot_folder(), self.set.record_folder());
        let s = &mut self.set;
        Self::group(ui, r, "Going on", |ui, r| {
            r.choice(ui, "Continue where you stopped", "", &mut s.resume, Resume::ALL, Resume::label);
            r.toggle(ui, "Remember what was played", "Needed for the list on the home page and for continuing", &mut s.keep_history);
            r.toggle(ui, "Play the rest of the folder", "After a video comes the next one in its folder", &mut s.autoplay_folder);
            r.toggle(ui, "No gap between songs", "The next one is made ready before the last one ends", &mut s.gapless);
            r.choice(ui, "Repeat", "", &mut s.repeat, Repeat::ALL, Repeat::label);
            r.toggle(ui, "Shuffle", "", &mut s.shuffle);
            r.toggle(ui, "Quit at the end of the queue", "", &mut s.quit_at_end);
            r.toggle(ui, "Keep the screen on", "While a video plays", &mut s.keep_awake);
        });
        Self::group(ui, r, "Seeking", |ui, r| {
            r.toggle(ui, "Quick seeking", "Jumps to the nearest key picture: faster, but not to the exact moment", &mut s.fast_seek);
            r.number(ui, "Very short jump", "Shift with the arrow keys", &mut s.jump_very_short, 0.5..=60.0, "s");
            r.number(ui, "Short jump", "Arrow keys", &mut s.jump_short, 0.5..=300.0, "s");
            r.number(ui, "Medium jump", "Ctrl with the arrow keys", &mut s.jump_medium, 1.0..=1800.0, "s");
            r.number(ui, "Long jump", "Ctrl and Alt with the arrow keys", &mut s.jump_long, 1.0..=7200.0, "s");
        });
        Self::group(ui, r, "Files", |ui, r| {
            r.row(ui, "Snapshots go to", &snap.to_string_lossy(), |ui| {
                if button(ui, "", "Change", Btn::Normal).clicked() {
                    pick = Some(Pick::SnapshotDir);
                }
            });
            r.choice(ui, "Format of snapshots", "", &mut s.snapshot_format, SnapshotFormat::ALL, SnapshotFormat::label);
            r.row(ui, "Recordings go to", &rec.to_string_lossy(), |ui| {
                if button(ui, "", "Change", Btn::Normal).clicked() {
                    pick = Some(Pick::RecordDir);
                }
            });
            r.number(ui, "Show pictures for", "", &mut s.image_seconds, 1.0..=3600.0, "s");
        });
        if let Some(p) = pick {
            self.pick(p);
        }
    }

    fn video(&mut self, ui: &mut Ui, r: &mut Rows) {
        let hw = ui.data_mut(|d| d.get_temp_mut_or_insert_with(Id::unique("hw types"), || std::sync::Arc::new(crate::ff::hw_device_types())).clone());
        let s = &mut self.set;
        Self::group(ui, r, "Decoding", |ui, r| {
            r.toggle(ui, "Use the graphics card", "Saves power and keeps 4K and 8K smooth; falls back by itself when it does not work", &mut s.hw_decoding);
            r.row(ui, "Way to the graphics card", "", |ui| {
                let l = if s.hw_device.is_empty() { "Automatic".to_string() } else { s.hw_device.clone() };
                dropdown(ui, &l, 190.0, |ui| {
                    if ui.add(item("", "Automatic").on(s.hw_device.is_empty())).clicked() {
                        s.hw_device.clear();
                    }
                    for h in hw.iter() {
                        if ui.add(item("", h).on(s.hw_device == *h)).clicked() {
                            s.hw_device = h.clone();
                        }
                    }
                });
            });
            let mut t = s.decoder_threads as f32;
            r.slide(ui, "Processor threads", "0 uses all there are", Slide::new(0.0..=32.0, 0.0).step(1.0), &mut t, |v| if v == 0.0 { "All".into() } else { format!("{v:.0}") });
            s.decoder_threads = t as i32;
            r.toggle(ui, "Drop pictures that come too late", "Keeps the sound in step on slow computers", &mut s.skip_late_frames);
            r.toggle(ui, "Skip the deblocking filter", "Lighter work for very slow computers, at the cost of quality", &mut s.skip_loop_filter);
        });
        Self::group(ui, r, "Picture", |ui, r| {
            r.choice(ui, "Scaling", "How the picture is fitted to the window. A graphics card that cannot keep up gets the fastest by itself", &mut s.scaler, Scaler::ALL, Scaler::label);
            r.toggle(ui, "Smooth out colour bands", "In skies and other gentle gradients", &mut s.deband);
            r.toggle(ui, "In step with the display", "Prevents tearing; takes effect after a restart", &mut s.vsync);
            r.choice(ui, "Deinterlace", "For old television and DVD material", &mut s.deinterlace, Deinterlace::ALL, Deinterlace::label);
            r.choice(ui, "Deinterlace with", "", &mut s.deinterlace_mode, DeinterlaceMode::ALL, DeinterlaceMode::label);
        });
        Self::group(ui, r, "HDR", |ui, r| {
            r.choice(ui, "Bring HDR to an ordinary screen with", "", &mut s.tone_map, ToneMap::ALL, ToneMap::label);
            r.slide(ui, "Brightness of white", "Lower is brighter", Slide::new(80.0..=400.0, 203.0).step(1.0), &mut s.sdr_white, |v| format!("{v:.0} nits"));
        });
        Self::group(ui, r, "For experts", |ui, r| {
            r.text(ui, "FFmpeg filters", "Any chain that FFmpeg knows, such as hqdn3d or unsharp", &mut s.video_filter, "", false);
        });
    }

    fn audio(&mut self, ui: &mut Ui, r: &mut Rows) {
        self.list_devices();
        let devices = self.devices.lock().clone().unwrap_or_default().1;
        let mut panel = false;
        let s = &mut self.set;
        Self::group(ui, r, "Output", |ui, r| {
            r.row(ui, "Play through", "", |ui| {
                let l = match &s.audio_device {
                    None => "System default".to_string(),
                    Some(d) => devices.iter().find(|x| x.id == *d).map_or(d.clone(), |x| x.name.clone()),
                };
                dropdown(ui, &l, 240.0, |ui| {
                    if ui.add(item("", "System default").on(s.audio_device.is_none())).clicked() {
                        s.audio_device = None;
                    }
                    for d in &devices {
                        if ui.add(item("", &d.name).on(s.audio_device.as_ref() == Some(&d.id))).clicked() {
                            s.audio_device = Some(d.id.clone());
                        }
                    }
                });
            });
            r.toggle(ui, "Exclusive mode", "Gives the device the sound bit for bit, at the rate of the source. Other programs are silent meanwhile", &mut s.audio_exclusive);
            r.choice(ui, "Passthrough", "Sends Dolby and DTS as they are to a receiver on S/PDIF or HDMI, which then sets volume and effects", &mut s.passthrough, Passthrough::ALL, Passthrough::label);
            r.row(ui, "Speakers", "", |ui| {
                segmented(ui, &mut s.audio_channels, &[(0, "Automatic"), (2, "Stereo"), (6, "5.1"), (8, "7.1")]);
            });
            r.slide(ui, "Louder speech in films", "Raises the centre when surround sound is folded down to stereo", Slide::new(0.0..=9.0, 0.0).step(0.5), &mut s.center_boost_db, |v| format!("+{v} dB"));
        });
        Self::group(ui, r, "Volume", |ui, r| {
            r.slide(ui, "Loudest volume", "Above 100 % a limiter keeps peaks from cracking", Slide::new(1.0..=2.0, 1.25).from(1.0).step(0.05), &mut s.max_volume, percent);
            s.volume = s.volume.min(s.max_volume);
            r.slide(ui, "Step of the volume keys", "", Slide::new(0.01..=0.2, 0.05).step(0.01), &mut s.volume_step, percent);
            r.choice(ui, "ReplayGain", "Plays all songs or albums equally loud, if their tags say how", &mut s.replay_gain, ReplayGain::ALL, ReplayGain::label);
            r.slide(ui, "ReplayGain preamp", "", Slide::new(-15.0..=15.0, 0.0).step(0.5), &mut s.replay_gain_preamp, |v| format!("{v:+} dB"));
        });
        Self::group(ui, r, "Playing", |ui, r| {
            r.toggle(ui, "Keep the pitch when the speed changes", "", &mut s.keep_pitch);
            r.text(ui, "Preferred languages", "In order, such as bn, en", &mut s.audio_languages, "bn, en", false);
            r.row(ui, "Equaliser and effects", "", |ui| {
                panel = button(ui, icons::EQUALIZER, "Open", Btn::Normal).clicked();
            });
        });
        if panel {
            self.toggle_panel(super::Panel::Sound);
        }
    }

    fn subtitles(&mut self, ui: &mut Ui, r: &mut Rows) {
        let s = &mut self.set;
        Self::group(ui, r, "Finding them", |ui, r| {
            r.toggle(ui, "Show subtitles", "Turn them on when a video has some", &mut s.subs_enabled);
            r.toggle(ui, "Look for files next to the video", "Also in folders called Subs or Subtitles", &mut s.subs_autoload);
            r.text(ui, "Preferred languages", "In order, such as bn, en", &mut s.sub_languages, "bn, en", false);
            r.row(ui, "Encoding of old files", "Used when a file is not Unicode", |ui| {
                let l = crate::subtitle::ENCODINGS.iter().find(|e| e.0 == s.sub_encoding).map_or("Automatic", |e| e.1);
                dropdown(ui, l, 220.0, |ui| {
                    for (id, n) in crate::subtitle::ENCODINGS {
                        if ui.add(item("", n).on(s.sub_encoding == *id)).clicked() {
                            s.sub_encoding = id.to_string();
                        }
                    }
                });
            });
            r.text(ui, "OpenSubtitles key", "For searching online; free on opensubtitles.com", &mut s.opensubtitles_key, "", true);
        });
        Self::group(ui, r, "", |ui, r| {
            r.toggle(ui, "Make way for the controls", "Subtitles move up while the controls are visible", &mut s.subs_lift);
        });
        if r.query.is_empty() {
            caption(ui, "Look");
            // What the choices below do.
            self.subtitle_sample(ui);
            card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                self.subtitle_style(ui);
                ui.add_space(8.0);
            });
        }
    }

    /// A line of text the way subtitles will look.
    fn subtitle_sample(&mut self, ui: &mut Ui) {
        use crate::subtitle::render::{Image, Renderer, Source, View};
        use crate::subtitle::{Body, Event};
        type Kept = (SubStyle, [u32; 2], Option<TextureHandle>);
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 130.0), Sense::hover());
        let ppp = ui.ctx().pixels_per_point();
        let size = [(r.width() * ppp) as u32, (r.height() * ppp) as u32];
        shade(&ui.painter_at(r), r, Color32::from_rgb(70, 96, 120), Color32::from_rgb(120, 92, 74));
        let id = Id::unique("subtitle sample");
        let old: Option<Kept> = ui.data(|d| d.get_temp(id));
        let style = self.set.sub_style.clone();
        let tex = match old {
            Some((s, z, t)) if s == style && z == size => t,
            _ => {
                let mut rd = Renderer::new(true);
                let e = Event { start: 0.0, end: 9.0, body: Body::Ass("0,Default,,0,0,0,,This is how subtitles look\\Nসাবটাইটেল  Субтитры  字幕".into()) };
                let src = Source { header: Default::default(), styled: false, canvas: (0, 0), events: vec![std::sync::Arc::new(e)], top: false };
                // As large as on a picture that is three times as high.
                let view = View { area: (size[0], size[1]), picture: [0.0, size[1] as f32 * -2.0, size[0] as f32, size[1] as f32 * 3.0], storage: (1920, 1080), style: SubStyle { margin: style.margin.min(0.06), ..style.clone() } };
                let imgs: Vec<Image> = rd.render(&[src], [1.0; 2], &view);
                let mut px = vec![0u8; (size[0] * size[1] * 4) as usize];
                for i in &imgs {
                    blend(&mut px, size, i);
                }
                let t = ui.ctx().load_texture("subtitle sample", ColorImage::from_rgba_premultiplied([size[0] as usize, size[1] as usize], &px), TextureOptions::LINEAR);
                Some(t)
            }
        };
        if let Some(t) = &tex {
            ui.painter().image(t.id(), r, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }
        ui.data_mut(|d| d.insert_temp::<Kept>(id, (style, size, tex)));
    }

    fn network(&mut self, ui: &mut Ui, r: &mut Rows) {
        let addr = crate::remote::addresses(self.set.remote_port);
        let s = &mut self.set;
        Self::group(ui, r, "Streams", |ui, r| {
            let mut c = s.network_caching_ms as f32;
            r.slide(ui, "Buffer", "Longer is safer on slow lines, shorter is closer to live", Slide::new(100.0..=20000.0, 1500.0).log().step(100.0), &mut c, |v| format!("{:.1} s", v / 1000.0));
            s.network_caching_ms = c as u32;
            r.toggle(ui, "RTSP over TCP", "More reliable through routers", &mut s.rtsp_tcp);
            r.text(ui, "Proxy", "", &mut s.http_proxy, "http://host:port", false);
            r.text(ui, "Name given to servers", "User agent; empty for the usual one", &mut s.user_agent, "", false);
        });
        Self::group(ui, r, "Remote control", |ui, r| {
            r.toggle(ui, "Control from a phone or browser", "Works with VLC remote apps too. Everyone in your network who knows the password can use it", &mut s.remote_enabled);
            r.text(ui, "Password", "The remote control stays off without one", &mut s.remote_password, "", true);
            let mut p = s.remote_port as f64;
            r.row(ui, "Port", "", |ui| {
                ui.add(DragValue::new(&mut p).range(1024.0..=65535.0).max_decimals(0));
            });
            s.remote_port = p as u16;
            if s.remote_enabled && !s.remote_password.is_empty() {
                r.row(ui, "Address", "Open it in a browser; leave the user name empty", |ui| {
                    for a in addr.iter().take(2) {
                        if ui.link(text(a, 13.0, 550.0)).on_hover_text("Click to copy").clicked() {
                            ui.ctx().copy_text(a.clone());
                        }
                    }
                });
            }
        });
    }

    fn keys_tab(&mut self, ui: &mut Ui, st: &mut PrefsState) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            ui.add(field(&mut st.key_search).hint_text("Search").desired_width(220.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button_opt(ui, icons::ARROW_COUNTER_CLOCKWISE, "Reset all", Btn::Normal, !self.set.keys.is_empty()).clicked() {
                    self.dialog = Some(Dialog::Sure("Reset all shortcuts?", "Every key does again what it did at the start.", Yes::ResetKeys));
                }
            });
        });
        // Take the next key press for the action that waits for one.
        if let Some(a) = st.capture {
            let got = ui.input_mut(|i| {
                let k = i.events.iter().find_map(|e| if let Event::Key { key, pressed: true, modifiers, .. } = e { Some((*modifiers, *key)) } else { None });
                if k.is_some() {
                    i.events.clear();
                }
                k
            });
            if let Some((m, k)) = got {
                st.capture = None;
                if k != Key::Escape {
                    let c = write(m, k);
                    // One key, one meaning: take it away from whoever had it.
                    for b in Action::ALL.iter().filter(|b| **b != a) {
                        let mut v = keys_of(&self.set.keys, *b);
                        if v.contains(&c) {
                            v.retain(|x| *x != c);
                            self.set.keys.insert(b.id().into(), v);
                            self.toasts.push(super::Toast { text: format!("{} was used for “{}”", pretty(&c), b.label()), bad: false, until: std::time::Instant::now() + std::time::Duration::from_secs(4), offer: None });
                        }
                    }
                    let mut v = keys_of(&self.set.keys, a);
                    if !v.contains(&c) {
                        v.insert(0, c);
                        v.truncate(3);
                    }
                    self.set.keys.insert(a.id().into(), v);
                }
            }
        }
        let mut group = "";
        let q = st.key_search.clone();
        let list: Vec<Action> = Action::ALL.iter().copied().filter(|a| q.is_empty() || rank(&format!("{} {}", a.label(), keys_of(&self.set.keys, *a).join(" ")), &q).is_some_and(|r| r < 4)).collect();
        for a in &list {
            if a.group() != group {
                group = a.group();
                let of: Vec<Action> = list.iter().copied().filter(|b| b.group() == group).collect();
                ui.add_space(4.0);
                caption(ui, group);
                card(ui, |ui| {
                    for (n, a) in of.iter().enumerate() {
                        let keys = keys_of(&self.set.keys, *a);
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
                        if n > 0 {
                            ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, p.line));
                        }
                        let resp = ui.interact(r, ui.scope_id().with(a.id()), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, a.label()));
                        put_text(ui.painter(), r.left_center(), Align2::LEFT_CENTER, a.label(), 13.0, 480.0, if resp.hovered() { p.accent } else { p.text }, r.width() - 260.0);
                        let mut x = r.right();
                        if self.set.keys.contains_key(a.id()) {
                            let b = Rect::from_center_size(pos2(x - 12.0, r.center().y), Vec2::splat(24.0));
                            let rr = ui.interact(b, resp.id.with("reset"), Sense::click()).on_hover_text("Back to the default");
                            put_icon(ui.painter(), b.center(), icons::ARROW_COUNTER_CLOCKWISE, 14.0, false, if rr.hovered() { p.text } else { p.faint });
                            if rr.clicked() {
                                self.set.keys.remove(a.id());
                            }
                            x -= 30.0;
                        }
                        if !keys.is_empty() {
                            let b = Rect::from_center_size(pos2(x - 12.0, r.center().y), Vec2::splat(24.0));
                            let rr = ui.interact(b, resp.id.with("none"), Sense::click()).on_hover_text("No key");
                            if resp.contains_pointer() {
                                put_icon(ui.painter(), b.center(), icons::X, 13.0, false, if rr.hovered() { p.text } else { p.faint });
                            }
                            if rr.clicked() {
                                self.set.keys.insert(a.id().into(), vec![]);
                            }
                        }
                        x -= 30.0;
                        if st.capture == Some(*a) {
                            put_text(ui.painter(), pos2(x, r.center().y), Align2::RIGHT_CENTER, "Press a key…  (Esc to cancel)", 12.5, 550.0, p.accent, 220.0);
                        } else {
                            for k in keys.iter().rev() {
                                x -= keycap(ui, pos2(x, r.center().y), &pretty(k)) + 6.0;
                            }
                        }
                        if resp.clicked() {
                            st.capture = Some(*a);
                        }
                    }
                });
            }
        }
    }
}

/// Lays a premultiplied picture over another.
pub fn blend(px: &mut [u8], size: [u32; 2], i: &crate::subtitle::render::Image) {
    let (ox, oy) = (i.rect[0].round() as i64, i.rect[1].round() as i64);
    let o = i.opacity.clamp(0.0, 1.0);
    for y in 0..i.size.1 as i64 {
        for x in 0..i.size.0 as i64 {
            let (tx, ty) = (ox + x, oy + y);
            if tx < 0 || ty < 0 || tx >= size[0] as i64 || ty >= size[1] as i64 {
                continue;
            }
            let s = &i.rgba[((y * i.size.0 as i64 + x) * 4) as usize..][..4];
            let d = &mut px[((ty * size[0] as i64 + tx) * 4) as usize..][..4];
            let a = 1.0 - s[3] as f32 / 255.0 * o;
            for c in 0..4 {
                d[c] = (s[c] as f32 * o + d[c] as f32 * a).round().min(255.0) as u8;
            }
        }
    }
}
