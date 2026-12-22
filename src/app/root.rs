//! The frame around the pages, and what the operating system wants to know.

use super::theme::{pal, text};
use super::widgets::*;
use super::window::BAR;
use super::{Action, App, Page, icons};
use crate::remote::{Answer, Ask, Kind as AskKind, Server};
use crate::settings::Repeat;
use egui::*;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl App {
    /// Draws the whole window.
    pub fn frame(&mut self, ui: &mut Ui) {
        self.drawn_at = Instant::now();
        let full = ui.ctx().content_rect();
        if self.set.theme == crate::settings::Theme::System {
            let dark = ui.ctx().system_theme().is_none_or(|t| t == Theme::Dark);
            if std::mem::replace(&mut self.system_dark, dark) != dark {
                super::theme::apply(&self.ctx, &self.set);
            }
        }
        self.hotkeys();
        self.window_edges();
        if self.page == Page::Player && (self.player.is_open() || self.error.is_some() || self.fetching.is_some()) {
            self.player_page(ui, full);
        } else {
            if self.page == Page::Player {
                self.page = self.library;
            }
            self.library_pages(ui, full);
        }
        let over = self.page == Page::Player;
        let bottom = if over { 116.0 } else if self.player.is_open() { 92.0 } else { 20.0 };
        self.show_toasts(ui, bottom);
        self.show_dialog(ui);
        self.drop_hint(ui, full);
        self.sync_settings();
    }

    fn library_pages(&mut self, ui: &mut Ui, full: Rect) {
        let p = pal(ui);
        ui.painter().rect_filled(full, 0.0, p.bg);
        let narrow = full.width() < 820.0;
        let side = Rect::from_min_size(full.min, vec2(if narrow { 64.0 } else { 204.0 }, full.height()));
        let open = self.player.is_open();
        let foot = if open { 76.0 } else { 0.0 };
        let bar = Rect::from_min_max(pos2(side.right(), full.top()), pos2(full.right(), full.top() + BAR));
        let drag = ui.interact(bar, ui.scope_id().with("page bar"), Sense::click_and_drag());
        self.drag_window(&drag);
        let taken = self.window_buttons(ui, bar);
        let body = Rect::from_min_max(pos2(side.right(), full.top() + BAR * 0.75), pos2(full.right(), full.bottom() - foot));
        let mut area = super::home::page_area(body, &p);
        // The panel can be open here too, for the queue and for effects.
        let w = if self.panel.is_some() { self.set.panel_width.clamp(300.0, 640.0).min(full.width() * 0.5) } else { 0.0 };
        if w > 0.0 {
            area.max.x -= w;
        }
        let _ = taken;
        let mut c = ui.new_child(UiBuilder::new().id_salt("side").max_rect(side));
        self.sidebar(&mut c, side);
        let page = self.page;
        let mut c = ui.new_child(UiBuilder::new().id_salt(("page", page as u8)).max_rect(area));
        c.set_clip_rect(area.expand2(vec2(8.0, 0.0)));
        match page {
            Page::Home | Page::Player => {
                ScrollArea::vertical().auto_shrink([false, false]).show(&mut c, |ui| {
                    ui.set_max_width(area.width() - 8.0);
                    self.home_page(ui);
                    ui.add_space(24.0);
                });
            }
            Page::Files => self.files_page(&mut c),
            Page::Network => {
                ScrollArea::vertical().auto_shrink([false, false]).show(&mut c, |ui| {
                    ui.set_max_width((area.width() - 8.0).min(900.0));
                    self.network_page(ui);
                });
            }
            Page::Devices => {
                ScrollArea::vertical().auto_shrink([false, false]).show(&mut c, |ui| {
                    ui.set_max_width((area.width() - 8.0).min(900.0));
                    self.devices_page(ui);
                });
            }
            Page::Convert => self.convert_page(&mut c),
            Page::Settings => self.settings_page(&mut c),
        }
        if open {
            let r = Rect::from_min_max(pos2(side.right(), full.bottom() - foot), full.max);
            let mut c = ui.new_child(UiBuilder::new().id_salt("now").max_rect(r));
            self.now_playing_bar(&mut c, r);
        }
        if w > 0.0 {
            let r = Rect::from_min_max(pos2(full.right() - w, full.top()), pos2(full.right(), full.bottom() - foot));
            let mut c = ui.new_child(UiBuilder::new().id_salt("panel").max_rect(r));
            c.set_clip_rect(r);
            self.panel_ui(&mut c, r);
        }
    }

    /// Shows where files dragged over the window will go.
    fn drop_hint(&self, ui: &mut Ui, full: Rect) {
        if ui.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let p = pal(ui);
        let paint = ui.ctx().layer_painter(LayerId::new(Order::Tooltip, Id::unique("drop hint")));
        paint.rect_filled(full, 0.0, Color32::from_black_alpha(170));
        let r = full.shrink(22.0);
        paint.rect_stroke(r, 18.0, Stroke::new(2.0, p.accent), StrokeKind::Inside);
        let queue = ui.input(|i| i.modifiers.shift) || self.panel == Some(super::Panel::Queue) && self.player.is_open();
        put_icon(&paint, r.center() - vec2(0.0, 30.0), if queue { icons::QUEUE } else { icons::PLAY_CIRCLE }, 54.0, true, p.accent);
        put_text(&paint, r.center() + vec2(0.0, 22.0), Align2::CENTER_CENTER, if queue { "Add to the queue" } else { "Play" }, 20.0, 650.0, Color32::WHITE, r.width());
        put_text(&paint, r.center() + vec2(0.0, 48.0), Align2::CENTER_CENTER, if queue { "" } else { "Hold Shift to add to the queue instead" }, 13.0, 450.0, Color32::from_white_alpha(170), r.width());
    }

    /// Pictures nobody looks at still have to be taken out, or the sound would starve.
    pub fn drain_hidden(&mut self) {
        if self.drawn_at.elapsed() > Duration::from_millis(250) && self.player.is_ready() && !self.player.paused() {
            let (_, wait) = self.player.frame(0.0, 0.0);
            self.ctx.request_repaint_after(Duration::from_secs_f64(wait.unwrap_or(0.05).clamp(0.01, 0.1)));
        }
    }

    // ------------------------------------------------------------ remote control

    /// Starts or stops the remote control as the settings say, and answers what it was asked.
    pub fn serve_remote(&mut self) {
        let want = (self.set.remote_enabled && !self.set.remote_password.is_empty() && !self.offline).then(|| (self.set.remote_port, self.set.remote_password.clone()));
        if want != self.remote_for {
            // Wait until the user has finished typing the password.
            if self.remote_since.elapsed() < Duration::from_millis(800) && want.is_some() {
                self.ctx.request_repaint_after(Duration::from_millis(300));
            } else {
                self.remote = None;
                self.remote_for = want.clone();
                if let Some((port, pw)) = want {
                    let c = self.ctx.clone();
                    match Server::start(port, pw, Arc::new(move || c.request_repaint())) {
                        Ok(s) => {
                            log::info!("remote control on port {}", s.port);
                            self.remote = Some(s);
                        }
                        Err(e) => self.complain(format!("The remote control cannot use port {port}: {e}")),
                    }
                }
            }
        } else {
            self.remote_since = Instant::now();
        }
        let asks: Vec<Ask> = self.remote.iter().flat_map(|r| r.asks.try_iter()).collect();
        for a in asks {
            let r = self.answer(&a);
            let _ = a.reply.send(r);
        }
        let more: Vec<_> = self.others.iter().flat_map(|o| o.try_iter()).collect();
        for (at, files) in more {
            self.open_given(at, &files);
            self.ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            self.ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    pub fn answer(&mut self, a: &Ask) -> Answer {
        match a.kind {
            AskKind::Art => match self.info.as_ref().and_then(|i| i.cover.clone()) {
                Some(c) => Answer::Bytes(c.to_vec()),
                None => Answer::None,
            },
            AskKind::Playlist => {
                let cur = self.list.current;
                let v: Vec<_> = self
                    .list
                    .items
                    .iter()
                    .map(|e| {
                        let mut o = json!({"ro": "rw", "type": "leaf", "name": e.display(), "id": e.id.to_string(), "duration": e.duration.map_or(-1, |d| d as i64), "uri": e.path().map_or(e.url.clone(), |p| crate::playlist::url_from_path(&p))});
                        if Some(e.id) == cur {
                            o["current"] = "current".into();
                        }
                        o
                    })
                    .collect();
                Answer::Json(json!({"ro": "rw", "type": "node", "name": "", "id": "0", "children": [
                    {"ro": "ro", "type": "node", "name": "Playlist", "id": "1", "children": v},
                    {"ro": "ro", "type": "node", "name": "Media Library", "id": "2", "children": []}]}))
            }
            AskKind::Status => {
                if let Some(c) = a.get("command") {
                    self.obey(c, a);
                }
                Answer::Json(self.remote_status())
            }
        }
    }

    fn remote_status(&self) -> serde_json::Value {
        let open = self.player.is_open();
        let (t, d) = (self.player.position(), self.player.duration().unwrap_or(0.0));
        let mut meta = serde_json::Map::new();
        if let Some(e) = self.list.current_entry().filter(|_| open) {
            meta.insert("filename".into(), e.path().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or(e.url.clone()).into());
            for (k, v) in [("title", &e.title), ("artist", &e.artist), ("album", &e.album)] {
                if !v.is_empty() {
                    meta.insert(k.into(), v.clone().into());
                }
            }
            if let Some(n) = self.session().and_then(|s| s.now_playing()) {
                meta.insert("now_playing".into(), n.into());
            }
        }
        let mut cat = serde_json::Map::from_iter([("meta".to_string(), serde_json::Value::Object(meta))]);
        for s in self.info.iter().filter(|_| open).flat_map(|i| &i.streams) {
            let kind = match s.kind {
                Some(crate::engine::Kind::Video) => "Video",
                Some(crate::engine::Kind::Audio) => "Audio",
                _ => "Subtitle",
            };
            let mut o = json!({"Type": kind, "Codec": s.codec_long});
            if !s.lang.is_empty() {
                o["Language"] = crate::engine::info::language_name(&s.lang).into();
            }
            if s.width > 0 {
                o["Video_resolution"] = format!("{}x{}", s.width, s.height).into();
                o["Frame_rate"] = format!("{:.3}", s.fps).into();
            }
            if s.rate > 0 {
                o["Sample_rate"] = format!("{} Hz", s.rate).into();
                o["Channels"] = s.layout.clone().into();
            }
            cat.insert(format!("Stream {}", s.index), o);
        }
        let chapters: Vec<usize> = (0..self.info.as_ref().map_or(0, |i| i.chapters.len())).collect();
        let gaps = self.player.sink().map_or(0, |k| k.underruns.load(std::sync::atomic::Ordering::Relaxed));
        let stats = self.session().map(|s| {
            let n = |v: &std::sync::atomic::AtomicU64| v.load(std::sync::atomic::Ordering::Relaxed);
            let s = &s.stats;
            json!({"displayedpictures": n(&s.shown), "lostpictures": n(&s.late), "decodedvideo": n(&s.decoded), "decodedaudio": n(&s.audio_blocks), "playedabuffers": n(&s.audio_blocks), "lostabuffers": gaps, "readbytes": n(&s.bytes), "inputbitrate": n(&s.bitrate) as f64 / 8e6, "demuxcorrupted": n(&s.decode_errors)})
        });
        json!({
            "apiversion": 3,
            "version": format!("3.0.21 VLC Rust Edition {}", env!("CARGO_PKG_VERSION")),
            "state": if !open { "stopped" } else if self.playing() { "playing" } else { "paused" },
            "time": t as i64,
            "length": d as i64,
            "position": if d > 0.0 { t / d } else { 0.0 },
            "volume": if self.set.muted { 0 } else { (self.set.volume * 256.0).round() as i64 },
            "rate": self.player.speed(),
            "audiodelay": self.player.audio_delay(),
            "subtitledelay": self.sub_delay[0],
            "fullscreen": self.is_fullscreen(),
            "random": self.set.shuffle,
            "loop": self.set.repeat == Repeat::All,
            "repeat": self.set.repeat == Repeat::One,
            "stats": stats,
            "currentplid": self.list.current.filter(|_| open).map_or(-1, |c| c as i64),
            "aspectratio": super::ASPECTS[self.view.aspect].0.to_lowercase(),
            "seek_sec": self.set.jump_short as i64,
            "equalizer": [],
            "audiofilters": {"filter_0": ""},
            "videoeffects": {"hue": self.set.video_fx.hue, "saturation": self.set.video_fx.saturation, "contrast": self.set.video_fx.contrast, "brightness": 1.0 + self.set.video_fx.brightness, "gamma": self.set.video_fx.gamma},
            "information": {"chapter": self.info.as_ref().and_then(|i| i.chapter_at(t)).unwrap_or(0), "title": 0, "chapters": chapters, "titles": [0], "category": cat},
        })
    }

    /// The commands of VLC's web interface.
    fn obey(&mut self, c: &str, a: &Ask) {
        let val = a.get("val").unwrap_or("").to_string();
        let num = val.trim().parse::<f64>().ok();
        let id = a.get("id").and_then(|i| i.trim_start_matches("plid_").parse::<u64>().ok());
        match c {
            "in_play" | "in_enqueue" => {
                if let Some(i) = a.get("input").map(str::to_string) {
                    if c == "in_play" { self.open(&[i]) } else { self.enqueue(&[i]) }
                }
            }
            "pl_play" => match id {
                Some(i) => self.play(i),
                None if self.player.is_open() => {
                    if !self.playing() {
                        self.toggle_play();
                    }
                }
                None => self.toggle_play(),
            },
            "pl_pause" => match id.filter(|_| !self.player.is_open()) {
                Some(i) => self.play(i),
                None => self.toggle_play(),
            },
            "pl_forcepause" if self.playing() => self.toggle_play(),
            "pl_forceresume" if self.player.is_open() && !self.playing() => self.toggle_play(),
            "pl_stop" => self.act(Action::Stop),
            "pl_next" => self.act(Action::Next),
            "pl_previous" => self.act(Action::Previous),
            "pl_delete" => {
                if let Some(i) = id {
                    self.list.remove(&[i]);
                }
            }
            "pl_empty" => {
                self.stop();
                self.list.clear();
            }
            "pl_random" => self.act(Action::Shuffle),
            "pl_loop" => self.set.repeat = if self.set.repeat == Repeat::All { Repeat::Off } else { Repeat::All },
            "pl_repeat" => self.set.repeat = if self.set.repeat == Repeat::One { Repeat::Off } else { Repeat::One },
            "fullscreen" => self.act(Action::Fullscreen),
            "snapshot" => self.act(Action::Snapshot),
            "volume" => {
                // 256 is 100 %. "+20" and "-20" change it, "50%" sets it.
                let pc = val.strip_suffix('%').and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v / 100.0);
                let v = pc.or(num.map(|n| n as f32 / 256.0));
                if let Some(v) = v {
                    let v = if val.starts_with(['+', '-']) { self.set.volume + v } else { v };
                    self.set_volume(v);
                }
            }
            "seek" => {
                let d = self.player.duration();
                let (sign, rest) = match val.trim() {
                    s if s.starts_with('+') => (1.0, &s[1..]),
                    s if s.starts_with('-') => (-1.0, &s[1..]),
                    s => (0.0, s),
                };
                let rest = rest.replace('H', "h").replace('M', "m").replace('S', "s");
                if let Some(t) = parse_time(&rest, d) {
                    self.seek_to(if sign == 0.0 { t } else { (self.player.position() + sign * t).max(0.0) });
                }
            }
            "rate" => {
                if let Some(v) = num.filter(|v| *v > 0.0) {
                    self.set_speed(v);
                }
            }
            "audiodelay" => {
                if let Some(v) = num {
                    self.set_audio_delay(v);
                }
            }
            "subdelay" => {
                if let Some(v) = num {
                    self.sub_delay[0] = v;
                }
            }
            "aspectratio" => {
                if let Some(i) = super::ASPECTS.iter().position(|x| x.0.eq_ignore_ascii_case(&val)) {
                    self.view.aspect = i;
                }
            }
            "chapter" => {
                let start = num.and_then(|n| self.info.as_ref()?.chapters.get(n as usize).map(|c| c.start));
                if let Some(t) = start {
                    self.seek_to(t);
                }
            }
            "audio_track" => self.select_audio(num.filter(|n| *n >= 0.0).map(|n| n as usize)),
            "subtitle_track" => self.select_subtitle(num.filter(|n| *n >= 0.0).map(|n| crate::subtitle::TrackId::Stream(n as usize)), false),
            "addsubtitle" => {
                if let Some(p) = crate::playlist::path_from_url(&val) {
                    self.add_subtitles(&p);
                }
            }
            "enableeq" => self.set.audio_fx.eq_on = num.is_some_and(|n| n != 0.0),
            "preamp" => {
                if let Some(v) = num {
                    self.set.audio_fx.preamp = (v as f32).clamp(-20.0, 20.0);
                }
            }
            "equalizer" => {
                if let (Some(b), Some(v)) = (a.get("band").and_then(|b| b.parse::<usize>().ok()), num)
                    && b < 10
                {
                    self.set.audio_fx.eq[b] = (v as f32).clamp(-12.0, 12.0);
                }
            }
            _ => log::info!("the remote control asked for {c}, which does not exist"),
        }
    }

    /// A line of text over the picture, chosen by the user. Knows VLC's placeholders.
    pub fn marquee(&self, ui: &Ui, area: Rect) {
        let m = self.set.video_fx.marquee.trim();
        if m.is_empty() {
            return;
        }
        let d = self.player.duration();
        let t = self.player.position();
        let e = self.list.current_entry();
        let s = m
            .replace("$t", e.map_or("", |e| &e.title))
            .replace("$a", e.map_or("", |e| &e.artist))
            .replace("$T", &clock(t))
            .replace("$D", &d.map(clock).unwrap_or_default())
            .replace("$L", &d.map(|d| clock(d - t)).unwrap_or_default());
        let size = (area.height() * 0.035).clamp(13.0, 60.0);
        let at = area.left_top() + vec2(size, size + if area.height() > 300.0 { 20.0 } else { 0.0 });
        let a = self.set.video_fx.logo_opacity;
        put_text(ui.painter(), at + vec2(1.5, 1.5), Align2::LEFT_CENTER, &s, size, 600.0, Color32::from_black_alpha((200.0 * a) as u8), area.width() - size * 2.0);
        put_text(ui.painter(), at, Align2::LEFT_CENTER, &s, size, 600.0, Color32::from_white_alpha((255.0 * a) as u8), area.width() - size * 2.0);
        if s.contains(':') && self.playing() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }

    /// Says when nothing can be shown at all.
    pub fn no_graphics(ui: &mut Ui) {
        ui.label(text("The graphics driver cannot show pictures. OpenGL 3.3 or OpenGL ES 3 is needed.", 14.0, 500.0));
    }
}
