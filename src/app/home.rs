//! The pages around the player: sidebar, home, network streams and devices.

use super::history::{Played, ago};
use super::theme::{Palette, pal, text};
use super::widgets::*;
use super::window::BAR;
use super::system::DriveKind;
use super::{Action, App, Page, icons};
use crate::engine::info::name_from_url;
use crate::playlist::{is_audio, path_from_url};
use crate::upnp::{Item, Kind, Server};
use egui::*;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

#[derive(Default)]
pub struct HomeState {
    address: String,
    filter: String,
    /// Shows everything instead of the latest few.
    all: bool,
    devices: Option<Devices>,
    screen: ScreenOptions,
    lan: Lan,
}

/// The media servers in the network.
#[derive(Default)]
struct Lan {
    servers: Vec<Server>,
    /// Still waiting for answers.
    search: Option<Receiver<Server>>,
    looked: bool,
    /// The server that is open, and the way to the folder that is shown.
    open: Option<(Server, Vec<Folder>)>,
    items: Option<Result<Vec<Item>, String>>,
    asked: Option<Receiver<Result<Vec<Item>, String>>>,
}

#[derive(Clone)]
struct Folder {
    id: String,
    name: String,
}

struct Devices {
    capture: Vec<(String, String, bool)>,
}

struct ScreenOptions {
    fps: f32,
}
impl Default for ScreenOptions {
    fn default() -> Self {
        ScreenOptions { fps: 30.0 }
    }
}

/// The cover that lies next to a song.
pub fn folder_cover(p: &Path) -> Option<Vec<u8>> {
    let d = p.parent()?;
    let mut best: Option<(usize, PathBuf)> = None;
    for e in std::fs::read_dir(d).ok()?.flatten().take(2000) {
        let n = e.file_name().to_string_lossy().to_lowercase();
        let Some((stem, ext)) = n.rsplit_once('.') else { continue };
        if !matches!(ext, "jpg" | "jpeg" | "png" | "webp") {
            continue;
        }
        let rank = ["cover", "folder", "front", "album", "albumart", "artwork"].iter().position(|x| *x == stem);
        let rank = rank.or_else(|| (Some(stem) == p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).as_deref()).then_some(10));
        if let Some(r) = rank
            && best.as_ref().is_none_or(|b| r < b.0)
        {
            best = Some((r, e.path()));
        }
    }
    let f = best?.1;
    if std::fs::metadata(&f).ok()?.len() > 20 << 20 {
        return None;
    }
    std::fs::read(f).ok()
}

/// Big heading of a page.
pub fn page_title(ui: &mut Ui, s: &str) {
    ui.label(text(s, 26.0, 700.0).color(pal(ui).text));
}

fn section(ui: &mut Ui, s: &str, right: impl FnOnce(&mut Ui)) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.label(text(s, 16.0, 650.0).color(pal(ui).text));
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
    ui.add_space(4.0);
}

/// Room for cards of about `want` points, in as many columns as fit.
pub fn columns(width: f32, want: f32, gap: f32) -> (usize, f32) {
    let n = (((width + gap) / (want + gap)).round() as usize).max(1);
    (n, (width - gap * (n - 1) as f32) / n as f32)
}

impl App {
    /// The list of pages at the left.
    pub fn sidebar(&mut self, ui: &mut Ui, r: Rect) {
        let p = pal(ui);
        ui.painter().rect_filled(r, 0.0, p.surface);
        ui.painter().vline(r.right(), r.y_range(), Stroke::new(1.0, p.line));
        let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR));
        let d = ui.interact(bar, ui.scope_id().with("side bar"), Sense::click_and_drag());
        self.drag_window(&d);
        let narrow = r.width() < 120.0;
        let logo = pos2(r.left() + if narrow { r.width() / 2.0 } else { 28.0 }, bar.center().y + 4.0);
        cone(ui.painter(), logo, 22.0);
        if !narrow {
            put_text(ui.painter(), logo + vec2(20.0, 0.0), Align2::LEFT_CENTER, "VLC Rust", 15.5, 700.0, p.text, r.width() - 60.0);
        }
        let pages = [
            (Page::Home, icons::HOUSE, "Home"),
            (Page::Files, icons::FOLDER, "Files"),
            (Page::Network, icons::GLOBE, "Network"),
            (Page::Devices, icons::DISC, "Discs and devices"),
            (Page::Convert, icons::EXPORT, "Convert"),
        ];
        let mut y = logo.y + 28.0;
        let line = |ui: &mut Ui, y: &mut f32, icon: &str, label: &str, on: bool| {
            let b = Rect::from_min_size(pos2(r.left() + 10.0, *y), vec2(r.width() - 20.0, 38.0));
            *y += 42.0;
            let resp = ui.interact(b, ui.scope_id().with(label), Sense::click());
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, label));
            let hot = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
            let fill = if on { p.accent.gamma_multiply(0.16) } else { p.hover.gamma_multiply(hot) };
            ui.painter().rect_filled(b, 10.0, fill);
            if resp.has_focus() {
                ui.painter().rect_stroke(b, 10.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
            }
            let c = if on { p.accent } else { lerp_color(p.dim, p.text, hot) };
            let x = if narrow { b.center().x } else { b.left() + 22.0 };
            put_icon(ui.painter(), pos2(x, b.center().y), icon, 19.0, on, c);
            if !narrow {
                put_text(ui.painter(), pos2(b.left() + 44.0, b.center().y), Align2::LEFT_CENTER, label, 13.5, if on { 620.0 } else { 500.0 }, if on { p.accent } else { p.text }, b.width() - 50.0);
            }
            if narrow { resp.on_hover_text(label.to_string()).clicked() } else { resp.clicked() }
        };
        for (page, icon, label) in pages {
            if line(ui, &mut y, icon, label, self.page == page) {
                self.go(page);
            }
        }
        let mut y = r.bottom() - 96.0;
        if line(ui, &mut y, icons::COMMAND, "Commands", false) {
            self.act(Action::CommandPalette);
        }
        if line(ui, &mut y, icons::GEAR_SIX, "Settings", self.page == Page::Settings) {
            self.go(Page::Settings);
        }
    }

    // ------------------------------------------------------------ home

    pub fn home_page(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            page_title(ui, "Home");
        });
        ui.add_space(10.0);
        // What to do first.
        let w = ui.available_width();
        let (n, _) = columns(w, 230.0, 12.0);
        let tiles = [
            (icons::PLAY_CIRCLE, "Open files", "Videos and music", Action::OpenFile),
            (icons::FOLDER_OPEN, "Open a folder", "Play everything in it", Action::OpenFolder),
            (icons::GLOBE, "Network stream", "Radio, TV, cameras", Action::OpenStream),
            (icons::DISC, "Disc or device", "DVD, webcam, screen", Action::OpenDevice),
        ];
        let mut todo = None;
        // Four, two or one in a row; three would leave one alone.
        let n4 = [4, 2, 1].into_iter().find(|k| *k <= n).unwrap();
        let cw = (w - 12.0 * (n4 - 1) as f32) / n4 as f32;
        for row in tiles.chunks(n4) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for (icon, a, b, act) in row {
                    let (r, resp) = ui.allocate_exact_size(vec2(cw, 72.0), Sense::click());
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, *a));
                    let hot = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
                    ui.painter().rect_filled(r, 14.0, lerp_color(p.surface, p.raised, hot));
                    ui.painter().rect_stroke(r, 14.0, Stroke::new(1.0, if resp.has_focus() { p.accent } else { p.line }), StrokeKind::Inside);
                    let c = pos2(r.left() + 36.0, r.center().y);
                    ui.painter().circle_filled(c, 20.0, p.accent.gamma_multiply(0.16));
                    put_icon(ui.painter(), c, icon, 21.0, true, p.accent);
                    put_text(ui.painter(), pos2(c.x + 32.0, c.y - 9.0), Align2::LEFT_CENTER, a, 14.0, 620.0, p.text, r.width() - 76.0);
                    put_text(ui.painter(), pos2(c.x + 32.0, c.y + 10.0), Align2::LEFT_CENTER, b, 12.0, 430.0, p.dim, r.width() - 76.0);
                    if resp.clicked() {
                        todo = Some(*act);
                    }
                }
            });
            ui.add_space(6.0);
        }
        if let Some(a) = todo {
            self.act(a);
        }
        let items = self.history.items.clone();
        if items.is_empty() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(90.0, 90.0), Sense::hover());
                cone(ui.painter(), r.center(), 74.0);
                ui.add_space(10.0);
                ui.label(text("Drop a video, a song or a folder here", 17.0, 620.0).color(p.text));
                ui.label(text("What you play shows up on this page, ready to go on where you stopped.", 13.0, 430.0).color(p.dim));
            });
            return;
        }
        let going: Vec<Played> = items.iter().filter(|i| i.resume_at().is_some()).take(n.max(2) * 2).cloned().collect();
        let mut open: Option<Played> = None;
        let mut forget = None;
        if !going.is_empty() {
            section(ui, "Continue", |_| {});
            self.cards(ui, &going, &mut open, &mut forget);
        }
        if items.len() == going.len() {
            if let Some(i) = open {
                self.open(&[i.url]);
            }
            if let Some(u) = forget {
                self.history.forget(&u);
            }
            return;
        }
        let mut filter = std::mem::take(&mut self.home.filter);
        let many = items.len() > 12;
        let mut clear = false;
        section(ui, "Recently played", |ui| {
            clear = ui.add(icon_button(icons::TRASH, "Forget everything played").size(16.0)).clicked();
            if many {
                ui.add(field(&mut filter).hint_text("Search").desired_width(180.0));
            }
        });
        let f = filter.to_lowercase();
        let found: Vec<Played> = items.iter().filter(|i| !f.is_empty() || !going.iter().any(|g| g.url == i.url)).filter(|i| f.is_empty() || format!("{} {}", i.title, i.artist).to_lowercase().contains(&f)).cloned().collect();
        let most = if self.home.all || !f.is_empty() { found.len().min(200) } else { found.len().min(n * 4) };
        self.cards(ui, &found[..most], &mut open, &mut forget);
        if found.is_empty() && !f.is_empty() {
            ui.label(text("Nothing found.", 13.0, 450.0).color(p.faint));
        }
        if most < found.len() && !self.home.all && button(ui, "", &format!("Show all {}", found.len()), Btn::Normal).clicked() {
            self.home.all = true;
        }
        self.home.filter = filter;
        if clear {
            self.dialog = Some(super::dialogs::Dialog::Sure("Forget everything played?", "The list and the places where you stopped are deleted. Bookmarks stay.", super::dialogs::Yes::ClearHistory));
        }
        if let Some(u) = forget {
            self.history.forget(&u);
        }
        if let Some(i) = open {
            self.open(&[i.url]);
        }
    }

    fn cards(&mut self, ui: &mut Ui, items: &[Played], open: &mut Option<Played>, forget: &mut Option<String>) {
        let p = pal(ui);
        let gap = 14.0;
        let (n, w) = columns(ui.available_width(), 220.0, gap);
        let ph = w * 9.0 / 16.0;
        ui.spacing_mut().item_spacing = vec2(gap, 12.0);
        for row in items.chunks(n) {
            ui.horizontal(|ui| {
                for i in row {
                    let (r, resp) = ui.allocate_exact_size(vec2(w, ph + 46.0), Sense::click());
                    if !ui.is_rect_visible(r) {
                        continue;
                    }
                    let gone = path_from_url(&i.url).is_some_and(|p| !p.exists());
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &i.title));
                    let pic = Rect::from_min_size(r.min, vec2(w, ph));
                    let poster = if path_from_url(&i.url).is_some() && !gone { self.thumbs.poster(&i.url).and_then(|x| x.picture) } else { None };
                    let c = CardLook { title: &i.title, sub: &if gone { "The file is gone".to_string() } else if i.artist.is_empty() { ago(i.at) } else { format!("{}  ·  {}", i.artist, ago(i.at)) }, icon: if path_from_url(&i.url).is_none() { icons::GLOBE } else if i.video { icons::FILM_STRIP } else { icons::MUSIC_NOTES }, duration: i.duration, progress: if i.resume_at().is_some() { i.progress() } else { 0.0 } };
                    card_view(ui, &resp, pic, poster.as_ref(), &c);
                    if resp.clicked() {
                        *open = Some(i.clone());
                    }
                    Popup::context_menu(&resp).frame(menu_frame(&p)).show(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if ui.add(item(icons::PLAY, "Play")).clicked() {
                            *open = Some(i.clone());
                        }
                        if ui.add(item(icons::QUEUE, "Add to the queue")).clicked() {
                            self.enqueue(&[i.url.clone()]);
                        }
                        if ui.add(item(icons::FOLDER_OPEN, "Show in folder").enabled(!gone && path_from_url(&i.url).is_some())).clicked()
                            && let Some(p) = path_from_url(&i.url)
                        {
                            super::system::show_in_folder(&p);
                        }
                        if ui.add(item(icons::X, "Remove from this list")).clicked() {
                            *forget = Some(i.url.clone());
                        }
                    });
                }
            });
        }
    }

    // ------------------------------------------------------------ network

    pub fn network_page(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        page_title(ui, "Network");
        ui.label(text("Play from an address: http, https, HLS, DASH, rtsp, rtmp, udp, rtp, srt, ftp, smb and more.", 13.0, 430.0).color(p.dim));
        ui.add_space(10.0);
        let mut go = None;
        ui.horizontal(|ui| {
            let r = ui.add(field(&mut self.home.address).hint_text("https://example.com/video.m3u8").desired_width((ui.available_width() - 190.0).max(160.0)).min_size(vec2(0.0, 36.0)));
            let ok = self.home.address.trim().len() > 3;
            if (button_opt(ui, icons::PLAY, "Play", Btn::Primary, ok).clicked() || r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) && ok {
                go = Some((self.home.address.trim().to_string(), false));
            }
            if button_opt(ui, icons::PLUS, "Queue", Btn::Normal, ok).clicked() {
                go = Some((self.home.address.trim().to_string(), true));
            }
        });
        if self.media_servers(ui) {
            return self.play_address(go);
        }
        let streams = self.history.streams.clone();
        if streams.is_empty() {
            ui.add_space(26.0);
            for (icon, a, b) in [
                (icons::RADIO, "Internet radio", "Station addresses and .pls or .m3u lists, with the name of the song that is on"),
                (icons::MICROPHONE, "Podcasts", "The address of the feed; its episodes fill the queue"),
                (icons::TELEVISION_SIMPLE, "Live television", "Channel lists in M3U format, multicast with udp://@239.0.0.1:1234"),
                (icons::VIDEO_CAMERA, "Cameras", "rtsp://user:password@192.168.1.20/stream"),
            ] {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::hover());
                let c = r.left_center() + vec2(22.0, 0.0);
                ui.painter().circle_filled(c, 18.0, p.raised);
                put_icon(ui.painter(), c, icon, 18.0, false, p.dim);
                put_text(ui.painter(), c + vec2(32.0, -9.0), Align2::LEFT_CENTER, a, 13.5, 580.0, p.text, r.width() - 60.0);
                put_text(ui.painter(), c + vec2(32.0, 9.0), Align2::LEFT_CENTER, b, 12.0, 430.0, p.faint, r.width() - 60.0);
            }
        } else {
            section(ui, "Played before", |_| {});
            ui.spacing_mut().item_spacing.y = 2.0;
            for u in streams {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::hover());
                let resp = ui.interact(r, Id::unique(("stream", &u)), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(r, 10.0, p.hover);
                }
                put_icon(ui.painter(), r.left_center() + vec2(20.0, 0.0), icons::BROADCAST, 18.0, false, p.accent);
                let title = self.history.get(&u).map(|h| h.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| name_from_url(&u));
                put_text(ui.painter(), r.left_center() + vec2(42.0, -8.0), Align2::LEFT_CENTER, &title, 13.5, 550.0, p.text, r.width() - 90.0);
                put_text(ui.painter(), r.left_center() + vec2(42.0, 9.0), Align2::LEFT_CENTER, &u, 12.0, 430.0, p.faint, r.width() - 90.0);
                if resp.contains_pointer() {
                    let b = Rect::from_center_size(r.right_center() - vec2(20.0, 0.0), Vec2::splat(28.0));
                    let x = ui.interact(b, resp.id.with("x"), Sense::click()).on_hover_text("Remove");
                    put_icon(ui.painter(), b.center(), icons::X, 14.0, false, if x.hovered() { p.text } else { p.faint });
                    if x.clicked() {
                        self.history.streams.retain(|s| *s != u);
                        self.history.dirty = true;
                    }
                }
                if resp.clicked() {
                    go = Some((u, false));
                }
            }
        }
        self.play_address(go);
    }

    fn play_address(&mut self, go: Option<(String, bool)>) {
        if let Some((u, queue)) = go {
            let u = if u.contains("://") || Path::new(&u).exists() { u } else { format!("https://{u}") };
            self.home.address.clear();
            if queue { self.enqueue(&[u]) } else { self.open(&[u]) }
        }
    }

    fn look_for_servers(&mut self) {
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.home.lan = Lan { search: Some(rx), looked: true, ..Default::default() };
        std::thread::spawn(move || {
            let tx = Mutex::new(tx);
            crate::upnp::find(&|s| {
                let _ = tx.lock().send(s);
                ctx.request_repaint();
            });
            // Whoever waits is told that this was all.
            drop(tx);
            ctx.request_repaint();
        });
    }

    /// Shows a folder of a server. The first one of `way` is the server itself.
    fn enter(&mut self, s: Server, way: Vec<Folder>) {
        let (tx, rx) = channel();
        let (ctx, id) = (self.ctx.clone(), way.last().map_or("0".into(), |f| f.id.clone()));
        let lan = &mut self.home.lan;
        lan.items = None;
        lan.asked = Some(rx);
        lan.open = Some((s.clone(), way));
        std::thread::spawn(move || {
            let _ = tx.send(crate::upnp::browse(&s, &id));
            ctx.request_repaint();
        });
    }

    /// Media servers, or what is on the one that is open. True if it needs the whole page.
    fn media_servers(&mut self, ui: &mut Ui) -> bool {
        let p = pal(ui);
        let lan = &mut self.home.lan;
        if let Some(r) = &lan.search {
            loop {
                match r.try_recv() {
                    Ok(s) if !lan.servers.contains(&s) => lan.servers.push(s),
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        lan.search = None;
                        break;
                    }
                }
            }
        }
        if let Some(r) = lan.asked.as_ref().and_then(|r| r.try_recv().ok()) {
            (lan.items, lan.asked) = (Some(r), None);
        }
        let row = |ui: &mut Ui, salt: &str, icon: &str, a: &str, b: &str, end: &str| -> bool {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), if b.is_empty() { 40.0 } else { 48.0 }), Sense::hover());
            if !ui.is_rect_visible(r) {
                return false;
            }
            let resp = ui.interact(r, Id::unique(("media server", salt)), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, a));
            if resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(r, 10.0, p.hover);
            }
            let c = r.left_center() + vec2(20.0, 0.0);
            put_icon(ui.painter(), c, icon, 18.0, false, p.accent);
            let up = if b.is_empty() { 0.0 } else { 8.0 };
            put_text(ui.painter(), r.left_center() + vec2(42.0, -up), Align2::LEFT_CENTER, a, 13.5, 550.0, p.text, r.width() - 130.0);
            if !b.is_empty() {
                put_text(ui.painter(), r.left_center() + vec2(42.0, 9.0), Align2::LEFT_CENTER, b, 12.0, 430.0, p.faint, r.width() - 130.0);
            }
            put_text(ui.painter(), r.right_center() - vec2(14.0, 0.0), Align2::RIGHT_CENTER, end, 12.0, 450.0, p.dim, 80.0);
            resp.clicked()
        };
        let Some((server, way)) = self.home.lan.open.clone() else {
            let mut look = false;
            let busy = self.home.lan.search.is_some();
            if self.home.lan.looked {
                section(ui, "Media servers in your network", |ui| {
                    look = !busy && ui.add(icon_button(icons::ARROWS_CLOCKWISE, "Look again").size(16.0)).clicked();
                });
                ui.spacing_mut().item_spacing.y = 2.0;
                let servers = self.home.lan.servers.clone();
                for s in &servers {
                    if row(ui, &s.control, icons::HARD_DRIVES, &s.name, "", "") {
                        self.enter(s.clone(), vec![Folder { id: "0".into(), name: s.name.clone() }]);
                    }
                }
                if servers.is_empty() {
                    ui.label(text(if busy { "Looking for servers…" } else { "None has answered. Your firewall may keep their answers from this player." }, 12.5, 430.0).color(p.faint));
                }
                ui.add_space(8.0);
            } else {
                ui.add_space(16.0);
                look = row(ui, "look", icons::HARD_DRIVES, "Media servers in your network", "Films and music on a NAS, a computer or a phone (UPnP, DLNA)", "");
            }
            if look {
                self.look_for_servers();
            }
            return false;
        };
        // Inside of a server.
        ui.add_space(14.0);
        let items = self.home.lan.items.clone().unwrap_or(Ok(vec![]));
        let songs: Vec<Item> = items.iter().flatten().filter(|i| i.kind != Kind::Folder).cloned().collect();
        let mut go: Option<usize> = None;
        let mut enter: Option<Vec<Folder>> = None;
        let mut leave = false;
        ui.horizontal(|ui| {
            if ui.add(icon_button(icons::ARROW_LEFT, "Back").size(18.0)).clicked() {
                if way.len() > 1 { enter = Some(way[..way.len() - 1].to_vec()) } else { leave = true }
            }
            let names: Vec<&str> = way.iter().map(|f| f.name.as_str()).collect();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !songs.is_empty() && button(ui, icons::PLAY, "Play all", Btn::Normal).clicked() {
                    go = Some(0);
                }
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
                put_text(ui.painter(), r.left_center(), Align2::LEFT_CENTER, &names.join("  ›  "), 14.0, 600.0, p.text, r.width());
            });
        });
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        if self.home.lan.asked.is_some() {
            ui.label(text("Asking the server…", 13.0, 430.0).color(p.faint));
        }
        match &items {
            Err(e) => _ = ui.label(text(e, 13.0, 450.0).color(p.dim)),
            Ok(v) if v.is_empty() && self.home.lan.asked.is_none() => _ = ui.label(text("Nothing in here.", 13.0, 430.0).color(p.faint)),
            Ok(v) => {
                let mut n = 0;
                for (k, i) in v.iter().enumerate() {
                    let icon = match i.kind {
                        Kind::Folder => icons::FOLDER,
                        Kind::Video => icons::FILM_STRIP,
                        Kind::Sound => icons::MUSIC_NOTES,
                    };
                    let hit = row(ui, &format!("{k} {}", i.id), icon, &i.title, &i.artist, &i.secs.map(clock).unwrap_or_default());
                    if i.kind == Kind::Folder {
                        if hit {
                            enter = Some(way.iter().cloned().chain([Folder { id: i.id.clone(), name: i.title.clone() }]).collect());
                        }
                    } else {
                        if hit {
                            go = Some(n);
                        }
                        n += 1;
                    }
                }
            }
        }
        if leave {
            self.home.lan.open = None;
        }
        if let Some(w) = enter {
            self.enter(server, w);
        }
        if let Some(n) = go {
            // The rest of the folder follows, as it does with files.
            let v: Vec<_> = songs.iter().map(Item::entry).collect();
            let id = v[n].id;
            self.list.clear();
            self.list.add(v, None);
            self.play(id);
        }
        true
    }

    // ------------------------------------------------------------ discs and devices

    pub fn devices_page(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            page_title(ui, "Discs and devices");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(icon_button(icons::ARROWS_CLOCKWISE, "Look again").size(18.0)).clicked() {
                    self.home.devices = None;
                }
            });
        });
        let offline = self.offline;
        let d = self.home.devices.get_or_insert_with(|| {
            let c = self.ctx.clone();
            super::system::look_for_drives(move || c.request_repaint());
            Devices { capture: if offline { vec![] } else { crate::ff::capture_devices() } }
        });
        let caps = d.capture.clone();
        let mut go: Option<String> = None;
        let line = |ui: &mut Ui, icon: &str, a: &str, b: &str| {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
            let resp = ui.interact(r, ui.scope_id().with((a, b)), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, a));
            if resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(r, 10.0, p.hover);
            }
            let c = r.left_center() + vec2(24.0, 0.0);
            ui.painter().circle_filled(c, 18.0, p.accent.gamma_multiply(0.16));
            put_icon(ui.painter(), c, icon, 18.0, false, p.accent);
            put_text(ui.painter(), c + vec2(32.0, -9.0), Align2::LEFT_CENTER, a, 13.5, 580.0, p.text, r.width() - 70.0);
            put_text(ui.painter(), c + vec2(32.0, 9.0), Align2::LEFT_CENTER, b, 12.0, 430.0, p.faint, r.width() - 70.0);
            resp.clicked()
        };
        section(ui, "Discs and drives", |_| {});
        let mut any = false;
        // Playing a whole hard disk makes no sense.
        for d in super::system::drives().iter().filter(|d| d.kind != DriveKind::Disk) {
            let what = match d.kind {
                DriveKind::Dvd => "DVD",
                DriveKind::BluRay => "Blu-ray",
                DriveKind::AudioCd => "Audio CD",
                DriveKind::Disc => "Play everything on this disc",
                DriveKind::Stick => "Play everything on this stick",
                _ => "Play everything on this drive",
            };
            any = true;
            if line(ui, d.icon(), &d.name, what) {
                go = Some(d.path.to_string_lossy().into_owned());
            }
        }
        if !any {
            ui.label(text("No drive or stick is plugged in. Disc images (ISO) and disc folders open like files.", 12.5, 430.0).color(p.faint));
        }
        section(ui, "Cameras and microphones", |_| {});
        if caps.is_empty() {
            ui.label(text("None found.", 12.5, 430.0).color(p.faint));
        }
        for (url, name, video) in &caps {
            if line(ui, if *video { icons::VIDEO_CAMERA } else { icons::MICROPHONE }, name, if *video { "Camera" } else { "Sound input" }) {
                go = Some(url.clone());
            }
        }
        section(ui, "Screen", |_| {});
        let grab = ["gdigrab", "x11grab"].into_iter().find(|f| crate::ff::has_input_format(f) && (*f != "x11grab" || std::env::var_os("DISPLAY").is_some()));
        match grab {
            Some(f) => {
                if line(ui, icons::SCREENCAST, "This screen", "Show or record what is on it") {
                    let what = match f {
                        "gdigrab" => "desktop".to_string(),
                        _ => std::env::var("DISPLAY").unwrap_or(":0".into()),
                    };
                    let mut e = crate::playlist::Entry::new(format!("capture://{f}/{what}"));
                    e.title = "Screen".into();
                    e.options = vec![("framerate".into(), format!("{:.0}", self.home.screen.fps))];
                    let id = e.id;
                    self.list.add(vec![e], None);
                    self.play(id);
                }
                ui.horizontal(|ui| {
                    ui.add_space(56.0);
                    ui.label(text("Pictures per second", 12.5, 450.0).color(p.dim));
                    Slide::new(1.0..=60.0, 30.0).width(140.0).step(1.0).show(ui, &mut self.home.screen.fps);
                    ui.label(text(format!("{:.0}", self.home.screen.fps), 12.5, 550.0));
                });
            }
            None => {
                ui.label(text("Not possible on this system.", 12.5, 430.0).color(p.faint));
            }
        }
        if let Some(u) = go {
            self.open(&[u]);
        }
    }
}

pub struct CardLook<'a> {
    pub title: &'a str,
    pub sub: &'a str,
    pub icon: &'a str,
    pub duration: Option<f64>,
    pub progress: f32,
}

/// A picture with a title below, as used on the home and files pages.
pub fn card_view(ui: &mut Ui, resp: &Response, pic: Rect, poster: Option<&TextureHandle>, c: &CardLook) {
    let p = pal(ui);
    let hot = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() || resp.has_focus(), 0.12);
    let paint = ui.painter();
    paint.rect_filled(pic, 12.0, p.raised);
    match poster {
        Some(t) => super::player::fill_image(paint, pic, t, 12.0),
        None => put_icon(paint, pic.center(), c.icon, 34.0, false, p.faint),
    }
    if hot > 0.0 {
        paint.rect_filled(pic, 12.0, Color32::from_black_alpha((90.0 * hot) as u8));
        paint.circle_filled(pic.center(), 22.0 * (0.8 + 0.2 * hot), p.accent.gamma_multiply(hot));
        put_icon(paint, pic.center() + vec2(1.5, 0.0), icons::PLAY, 20.0, true, p.on_accent().gamma_multiply(hot));
        paint.rect_stroke(pic, 12.0, Stroke::new(1.5, p.accent.gamma_multiply(hot)), StrokeKind::Outside);
    }
    if let Some(d) = c.duration.filter(|d| *d > 0.0) {
        let g = line(paint, &clock(d), 11.0, 600.0, Color32::WHITE, 100.0);
        let r = Rect::from_min_size(pic.max - g.size() - vec2(18.0, 16.0), g.size() + vec2(12.0, 8.0));
        paint.rect_filled(r, 6.0, Color32::from_black_alpha(170));
        paint.galley(r.min + vec2(6.0, 4.0), g, Color32::WHITE);
    }
    if c.progress > 0.0 {
        let b = Rect::from_min_max(pos2(pic.left() + 10.0, pic.bottom() - 6.0), pos2(pic.right() - 10.0, pic.bottom() - 3.0));
        paint.rect_filled(b, 1.5, Color32::from_white_alpha(90));
        paint.rect_filled(Rect::from_min_size(b.min, vec2(b.width() * c.progress, b.height())), 1.5, p.accent);
    }
    put_text(paint, pos2(pic.left() + 2.0, pic.bottom() + 15.0), Align2::LEFT_CENTER, c.title, 13.0, 580.0, p.text, pic.width() - 4.0);
    put_text(paint, pos2(pic.left() + 2.0, pic.bottom() + 33.0), Align2::LEFT_CENTER, c.sub, 11.5, 430.0, p.faint, pic.width() - 4.0);
}

/// The traffic cone.
pub fn cone(p: &Painter, c: Pos2, size: f32) {
    let k = size / 100.0;
    let at = |x: f32, y: f32| c + vec2(x - 50.0, y - 50.0) * k;
    let (orange, dark) = (Color32::from_rgb(255, 138, 26), Color32::from_rgb(232, 104, 8));
    // Half the width of the cone at a height.
    let half = |y: f32| 5.0 + (y - 6.0) / 74.0 * 25.0;
    p.add(Shape::convex_polygon(vec![at(18.0, 74.0), at(82.0, 74.0), at(94.0, 95.0), at(6.0, 95.0)], dark, Stroke::NONE));
    p.add(Shape::convex_polygon(vec![at(18.0, 74.0), at(82.0, 74.0), at(90.0, 88.0), at(10.0, 88.0)], orange, Stroke::NONE));
    let band = |a: f32, b: f32, col: Color32| {
        p.add(Shape::convex_polygon(vec![at(50.0 - half(a), a), at(50.0 + half(a), a), at(50.0 + half(b), b), at(50.0 - half(b), b)], col, Stroke::NONE));
    };
    band(6.0, 82.0, orange);
    band(24.0, 40.0, Color32::from_rgb(250, 250, 252));
    band(56.0, 72.0, Color32::from_rgb(250, 250, 252));
}

pub fn kind_icon(p: &Path) -> &'static str {
    if is_audio(p) { icons::MUSIC_NOTES } else { icons::FILM_STRIP }
}

/// Left margin and top of the pages.
pub fn page_area(r: Rect, _p: &Palette) -> Rect {
    let m = (r.width() * 0.03).clamp(16.0, 40.0);
    Rect::from_min_max(r.min + vec2(m, 6.0), r.max - vec2(m, 0.0))
}
