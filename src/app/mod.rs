//! The application: what it knows, and what happens when something is asked of it.

pub mod actions;
mod convert;
mod dialogs;
mod files;
pub mod history;
mod home;
pub mod icons;
mod panels;
mod picture;
mod player;
pub mod playing;
mod prefs;
mod root;
pub mod system;
pub mod theme;
mod thumbs;
mod visual;
pub mod widgets;
mod window;

use crate::audio;
use crate::engine::{Event, Kind, MediaInfo, Order, Player, Session, Source, State};
use crate::playlist::{Entry, Playlist, collect, is_media, is_video, path_from_url};
use crate::settings::{Deinterlace, DeinterlaceMode, Repeat, Resume, Settings, SnapshotFormat, Visualizer};
use crate::subtitle::{self, TrackId, overlay::Overlay};
use actions::{Action, Keys};
use eframe::glow;
use egui::{Context, Key, Vec2, ViewportCommand, vec2};
use history::{History, Played};
use picture::Screen;
use playing::Press;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Player,
    Home,
    Files,
    Network,
    Devices,
    Convert,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Panel {
    Queue,
    Chapters,
    Sound,
    Picture,
    Subtitles,
    Info,
}

/// What the files chosen in a dialog are for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pick {
    Open,
    Queue,
    Subtitles,
    SaveList,
    ConvertAdd,
    ConvertTo,
    SnapshotDir,
    RecordDir,
    Logo,
}

pub const ASPECTS: &[(&str, f32)] = &[
    ("Default", 0.0),
    ("16:9", 16.0 / 9.0),
    ("4:3", 4.0 / 3.0),
    ("1:1", 1.0),
    ("16:10", 1.6),
    ("2.21:1", 2.21),
    ("2.35:1", 2.35),
    ("2.39:1", 2.39),
    ("5:4", 1.25),
    ("Fill the window", -1.0),
];
pub const CROPS: &[(&str, f32)] = &[
    ("Default", 0.0),
    ("16:10", 1.6),
    ("16:9", 16.0 / 9.0),
    ("4:3", 4.0 / 3.0),
    ("1.85:1", 1.85),
    ("2.21:1", 2.21),
    ("2.35:1", 2.35),
    ("2.39:1", 2.39),
    ("5:3", 5.0 / 3.0),
    ("5:4", 1.25),
    ("1:1", 1.0),
];

/// How the picture is laid out; reset for every media.
#[derive(Clone, PartialEq, Debug)]
pub struct View {
    pub aspect: usize,
    pub crop: usize,
    /// 1 fits the window.
    pub zoom: f32,
    /// Shift of an enlarged picture, in parts of its size.
    pub pan: Vec2,
    pub turns: u8,
    pub flip_h: bool,
    pub flip_v: bool,
    pub sphere: Option<[f32; 4]>,
    /// Cut away at the left, top, right and bottom.
    pub edges: [f32; 4],
}
impl Default for View {
    fn default() -> Self {
        View { aspect: 0, crop: 0, zoom: 1.0, pan: Vec2::ZERO, turns: 0, flip_h: false, flip_v: false, sphere: None, edges: [0.0; 4] }
    }
}

/// A short message over the picture.
pub struct Osd {
    pub icon: &'static str,
    pub text: String,
    pub level: Option<f32>,
    pub at: Instant,
}

/// A message that stays for a while and may offer something to do.
/// What came of looking at an address as a list.
struct Fetched {
    id: u64,
    url: String,
    items: Vec<Entry>,
    /// Why it could not be played as it is.
    why: String,
}

pub struct Toast {
    pub text: String,
    pub bad: bool,
    pub until: Instant,
    pub offer: Option<(&'static str, Offer)>,
}
#[derive(Clone, Debug)]
pub enum Offer {
    Resume(f64),
    Folder(PathBuf),
    Messages,
}

pub enum Sleep {
    At(Instant),
    EndOfItem,
}

pub struct App {
    pub ctx: Context,
    pub player: Player,
    pub list: Playlist,
    pub set: Settings,
    applied: Arc<Settings>,
    save_at: Option<Instant>,
    pub history: History,
    pub keys: Arc<Keys>,
    pub page: Page,
    /// Where "back" leads from the player.
    pub library: Page,
    pub panel: Option<Panel>,
    last_panel: Panel,
    pub dialog: Option<dialogs::Dialog>,

    // The media being played.
    pub info: Option<Arc<MediaInfo>>,
    pub view: View,
    pub ended: bool,
    pub error: Option<String>,
    pub sub_delay: [f64; 2],
    sync_marks: [Option<f64>; 2],
    remembered: Instant,
    pub stats: bool,

    pub screen: Arc<parking_lot::Mutex<Screen>>,
    overlay: Overlay,
    thumbs: thumbs::Thumbs,
    cover: Option<egui::TextureHandle>,
    cover_file: Option<Arc<Vec<u8>>>,
    blurred: Option<egui::TextureHandle>,
    visual: visual::Visual,

    pub osd: Option<Osd>,
    pub toasts: Vec<Toast>,
    pub sleep: Option<Sleep>,
    awake: Option<system::Awake>,
    /// When the pointer last moved over the player.
    active_at: Instant,
    pointer: Option<egui::Pos2>,
    seeking: Option<f64>,
    sought_at: Instant,
    pub mini: Option<window::Restore>,
    resume_offer: Option<f64>,

    picks: (Sender<(Pick, Vec<PathBuf>)>, Receiver<(Pick, Vec<PathBuf>)>),
    /// Lists that come from the network, and the entry one is being fetched for.
    lists: (Sender<Fetched>, Receiver<Fetched>),
    pub fetching: Option<u64>,
    /// What came of looking for a newer version: nothing yet, or its number if there is one.
    pub newer: Arc<parking_lot::Mutex<Option<Result<Option<String>, String>>>>,
    browser: files::Browser,
    /// The sound devices, and when they were looked up.
    pub devices: Arc<parking_lot::Mutex<Option<(u64, Vec<audio::DeviceInfo>)>>>,
    home: home::HomeState,
    pub convert: convert::ConvertState,
    prefs: prefs::PrefsState,
    /// Set while a test runs the interface: nothing outside of it is touched.
    pub offline: bool,
    quit: bool,
    /// When the window was last drawn.
    drawn_at: Instant,
    system_dark: bool,
    remote: Option<crate::remote::Server>,
    remote_for: Option<(u16, String)>,
    remote_since: Instant,
    pub teller: playing::Teller,
    /// Files given to later starts of the program.
    pub others: Option<Receiver<crate::instance::Given>>,
    /// The files that starts of the program shortly after each other were given.
    given: Option<(Instant, Vec<String>)>,
    /// Subtitles named on the command line, for the first video.
    pub first_subtitles: Option<String>,
    /// The settings before and after the options of the command line were applied.
    pub options: Option<(Settings, Settings)>,
}

pub const MIN_SIZE: [f32; 2] = [480.0, 320.0];

/// The program's icon as RGBA.
pub fn icon(n: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    // Four samples a side smooth the edges.
    const S: u32 = 4;
    for y in 0..n {
        for x in 0..n {
            let mut sum = [0f32; 4];
            for s in 0..S * S {
                let px = ((x as f32 + ((s % S) as f32 + 0.5) / S as f32) / n as f32) * 100.0;
                let py = ((y as f32 + ((s / S) as f32 + 0.5) / S as f32) / n as f32) * 100.0;
                let d = (px - 50.0).abs();
                let half = 5.0 + (py - 6.0) / 74.0 * 25.0;
                let white = (24.0..40.0).contains(&py) || (56.0..72.0).contains(&py);
                let c = if (6.0..76.0).contains(&py) && d < half {
                    if white { [250.0, 250.0, 252.0] } else { [255.0, 138.0, 26.0] }
                } else if (74.0..88.0).contains(&py) && d < 32.0 + (py - 74.0) / 14.0 * 8.0 {
                    [255.0, 138.0, 26.0]
                } else if (74.0..95.0).contains(&py) && d < 32.0 + (py - 74.0) / 21.0 * 12.0 {
                    [232.0, 104.0, 8.0]
                } else {
                    continue;
                };
                (0..3).for_each(|i| sum[i] += c[i]);
                sum[3] += 1.0;
            }
            let k = sum[3].max(1.0);
            out.extend([(sum[0] / k) as u8, (sum[1] / k) as u8, (sum[2] / k) as u8, (sum[3] / (S * S) as f32 * 255.0) as u8]);
        }
    }
    out
}

impl App {
    pub fn new(ctx: &Context, gl: Arc<glow::Context>, set: Settings, history: History) -> App {
        theme::install(ctx);
        theme::apply(ctx, &set);
        let c = ctx.clone();
        let applied = Arc::new(set.clone());
        let player = Player::new(applied.clone(), Arc::new(move || c.request_repaint()));
        let c = ctx.clone();
        let mut list = Playlist::default();
        list.set_shuffle(set.shuffle);
        let start = history.last_folder.clone().unwrap_or_else(|| crate::settings::user_dir("videos"));
        App {
            ctx: ctx.clone(),
            player,
            list,
            keys: Arc::new(Keys::new(&set.keys)),
            applied,
            save_at: None,
            history,
            page: Page::Home,
            library: Page::Home,
            panel: None,
            last_panel: Panel::Queue,
            dialog: None,
            info: None,
            view: View::default(),
            ended: false,
            error: None,
            sub_delay: [0.0; 2],
            sync_marks: [None; 2],
            remembered: Instant::now(),
            stats: false,
            screen: Arc::new(parking_lot::Mutex::new(Screen::new(gl))),
            overlay: Overlay::new(move || c.request_repaint()),
            thumbs: thumbs::Thumbs::new(ctx),
            cover: None,
            cover_file: None,
            blurred: None,
            visual: visual::Visual::default(),
            osd: None,
            toasts: vec![],
            sleep: None,
            awake: None,
            active_at: Instant::now(),
            pointer: None,
            seeking: None,
            sought_at: Instant::now(),
            mini: None,
            resume_offer: None,
            picks: channel(),
            lists: channel(),
            fetching: None,
            newer: Arc::default(),
            browser: files::Browser::new(start),
            devices: Arc::default(),
            home: home::HomeState::default(),
            convert: convert::ConvertState::new(&set),
            prefs: prefs::PrefsState::default(),
            offline: false,
            quit: false,
            drawn_at: Instant::now(),
            system_dark: true,
            remote: None,
            remote_for: None,
            remote_since: Instant::now(),
            teller: playing::Teller::default(),
            others: None,
            given: None,
            first_subtitles: None,
            options: None,
            set,
        }
    }

    // ------------------------------------------------------------ messages

    pub fn osd(&mut self, icon: &'static str, text: impl Into<String>) {
        self.osd = Some(Osd { icon, text: text.into(), level: None, at: Instant::now() });
    }
    pub fn osd_level(&mut self, icon: &'static str, text: impl Into<String>, level: f32) {
        self.osd = Some(Osd { icon, text: text.into(), level: Some(level), at: Instant::now() });
    }
    pub fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast { text: text.into(), bad: false, until: Instant::now() + Duration::from_secs(4), offer: None });
    }
    pub fn complain(&mut self, text: impl Into<String>) {
        let text = text.into();
        log::warn!("{text}");
        self.toasts.push(Toast { text, bad: true, until: Instant::now() + Duration::from_secs(7), offer: Some(("Details", Offer::Messages)) });
    }

    // ------------------------------------------------------------ opening

    /// Opens files, folders, playlists and addresses, replacing the queue.
    pub fn open(&mut self, inputs: &[String]) {
        if let [first, rest @ ..] = inputs
            && first == "--enqueue"
        {
            return self.enqueue(rest);
        }
        let subs = |u: &String| path_from_url(u).is_some_and(|p| subtitle::EXTENSIONS.contains(&crate::playlist::ext_of(&p).as_str()) && !is_media(&p));
        // Subtitles dropped onto a playing video belong to it.
        if self.player.is_open() && !inputs.is_empty() && inputs.iter().all(subs) {
            for u in inputs {
                self.add_subtitles(Path::new(u));
            }
            return;
        }
        let mut new = collect(&inputs.iter().filter(|u| !subs(u)).cloned().collect::<Vec<_>>());
        let Some(first) = new.first().map(|e| e.id) else {
            if !inputs.is_empty() {
                self.complain("There is nothing to play in there.");
            }
            return;
        };
        // One file alone brings its neighbours along, so that the next episode follows.
        if self.set.autoplay_folder
            && let [one] = new.as_slice()
            && one.start.is_none()
            && let Some(p) = one.path()
            && is_video(&p)
            && let Some(d) = p.parent()
        {
            let id = one.id;
            let mut all: Vec<Entry> = crate::playlist::scan_folder(d, 0).into_iter().filter(|f| is_video(f)).map(|f| Entry::new(f.to_string_lossy())).collect();
            if let Some(i) = all.iter().position(|e| e.path().as_deref().and_then(Path::file_name) == p.file_name())
                && all.len() < 500
            {
                all[i].id = id;
                all[i].url = one.url.clone();
                new = all;
            }
        }
        if let [Some(d)] = [new.iter().find(|e| e.id == first).and_then(|e| e.path()).and_then(|p| p.parent().map(Path::to_path_buf))] {
            self.history.last_folder = Some(d);
        }
        self.remember();
        self.list.clear();
        self.list.add(new, None);
        self.play(first);
    }

    /// Opens what this or another start of the program was given. The Explorer starts it once for
    /// every file that was chosen, so files that come shortly after each other form one queue.
    pub fn open_given(&mut self, at: Instant, files: &[String]) {
        if files.is_empty() {
            return;
        }
        let media = files.iter().all(|u| path_from_url(u).is_some_and(|p| is_media(&p)));
        let before = self.given.take().filter(|(t, _)| media && at.saturating_duration_since(*t) < Duration::from_millis(1200) && self.player.is_open());
        let Some((_, mut all)) = before else {
            self.open(files);
            self.given = media.then(|| (at, files.to_vec()));
            return;
        };
        all.extend(files.iter().filter(|f| !all.contains(f)).cloned().collect::<Vec<_>>());
        let mut new = collect(&all);
        new.sort_by(|a, b| crate::playlist::natural(&a.url, &b.url));
        // What plays already goes on.
        if let Some(c) = self.list.current_entry().cloned()
            && let Some(e) = new.iter_mut().find(|e| e.url == c.url)
        {
            let id = c.id;
            *e = c;
            self.list.clear();
            self.list.add(new, None);
            self.list.current = Some(id);
        }
        self.given = Some((at, all));
    }

    pub fn enqueue(&mut self, inputs: &[String]) {
        let new = collect(inputs);
        let n = new.len();
        if n == 0 {
            return;
        }
        let first = self.list.add(new, None);
        if !self.player.is_open() {
            self.play(first.unwrap());
        } else {
            self.toast(if n == 1 { "Added to the queue".into() } else { format!("{n} items added to the queue") });
        }
    }

    fn source_of(&self, e: &Entry, at: Option<f64>) -> Source {
        let start = match (e.start, at) {
            (Some(s), a) => Some(s + a.unwrap_or(0.0)),
            (None, a) => a,
        };
        let (format, url) = match e.url.split_once("://") {
            // Capture devices: "capture://FORMAT/DEVICE".
            Some(("capture", r)) => r.split_once('/').map_or((None, e.url.clone()), |(f, d)| (Some(f.to_string()), d.to_string())),
            _ => (None, e.url.clone()),
        };
        Source { url, format, options: e.options.clone(), start }
    }

    /// Goes to another title of the DVD that is playing.
    pub fn play_title(&mut self, n: u32) {
        let Some(e) = self.list.current.and_then(|c| self.list.entry_mut(c)) else { return };
        e.options.retain(|o| o.0 != "title");
        e.options.push(("title".into(), n.to_string()));
        let id = e.id;
        self.play_at(id, None);
    }

    /// Plays an entry of the queue, from where it was left if the user likes that.
    pub fn play(&mut self, id: u64) {
        let saved = self.list.index_of(id).and_then(|i| self.history.get(&self.list.items[i].url)).and_then(Played::resume_at);
        let at = saved.filter(|_| self.set.resume == Resume::Always);
        self.play_at(id, at);
        self.resume_offer = saved.filter(|_| self.set.resume == Resume::Ask);
    }

    pub fn play_at(&mut self, id: u64, at: Option<f64>) {
        self.remember();
        let Some(i) = self.list.index_of(id) else { return };
        self.list.current = Some(id);
        self.list.items[i].failed = false;
        let e = self.list.items[i].clone();
        self.reset_media();
        self.player.open(self.source_of(&e, at), e.end);
        if let Some(s) = e.start {
            self.player.set_origin(s);
        }
        if self.page != Page::Player {
            self.library = self.page;
            self.page = Page::Player;
        }
        self.active_at = Instant::now();
    }

    fn reset_media(&mut self) {
        self.info = None;
        self.view = View { turns: 0, ..Default::default() };
        self.ended = false;
        self.error = None;
        self.fetching = None;
        self.sub_delay = [0.0; 2];
        self.sync_marks = [None; 2];
        self.cover = None;
        self.cover_file = None;
        self.blurred = None;
        self.seeking = None;
        self.resume_offer = None;
        self.toasts.retain(|t| !matches!(t.offer, Some((_, Offer::Resume(_)))));
        self.screen.lock().forget();
    }

    pub fn current_url(&self) -> Option<String> {
        self.list.current_entry().map(|e| e.url.clone())
    }

    /// Notes how far the current media has been played.
    pub fn remember(&mut self) {
        self.remembered = Instant::now();
        let (Some(e), Some(i)) = (self.list.current_entry(), self.info.clone()) else { return };
        // The place in an extra of a DVD says nothing about the film.
        let extra = !i.titles.is_empty() && crate::engine::dvd::longest(&i.titles) != Some(i.on_title);
        if !self.player.is_open() || !self.set.keep_history || e.url.starts_with("capture://") || extra {
            return;
        }
        let p = Played {
            url: e.url.clone(),
            title: e.title.clone(),
            artist: e.artist.clone(),
            position: if self.ended { 0.0 } else { self.player.position() },
            duration: self.player.duration(),
            video: i.has_video(),
            at: history::now(),
        };
        let listed = e.listed;
        // Of a list, its own address is enough.
        if i.network && !listed {
            self.history.note_stream(&p.url);
        }
        self.history.note(p);
    }

    pub fn stop(&mut self) {
        self.remember();
        self.player.stop();
        self.reset_media();
        self.list.current = None;
        if self.page == Page::Player {
            self.page = self.library;
        }
        self.leave_mini();
        self.set_fullscreen(false);
        self.ctx.send_viewport_cmd(ViewportCommand::Title("VLC Rust Edition".into()));
    }

    // ------------------------------------------------------------ events

    fn on_opened(&mut self) {
        let Some(info) = self.player.info() else { return };
        let duration = self.player.duration();
        self.info = Some(info.clone());
        if let Some(e) = self.list.current.and_then(|c| self.list.entry_mut(c)) {
            // Cue sheets know better than the file they point into.
            if e.start.is_none() {
                // A list often has a better name than the address of a stream.
                if e.title.is_empty() || info.tag("title").is_some() {
                    e.title = info.title.clone();
                }
                if let Some(a) = info.tag("artist").or_else(|| info.tag("album_artist")) {
                    e.artist = a.to_string();
                }
                if let Some(a) = info.tag("album") {
                    e.album = a.to_string();
                }
                e.duration = duration;
            }
            let t = e.display();
            self.ctx.send_viewport_cmd(ViewportCommand::Title(format!("{t} – VLC Rust Edition")));
            if self.set.show_title_on_start && info.has_video() {
                self.osd(icons::PLAY, t);
            }
        }
        if let (Some(url), Some(d)) = (self.current_url(), duration)
            && info.has_video()
            && self.set.seek_previews
            && !info.network
        {
            let title = self.list.current_entry().map_or(vec![], |e| e.options.iter().filter(|o| o.0 == "title").cloned().collect());
            self.thumbs.set_media(&url, title, d);
        }
        if let Some(c) = &info.cover {
            self.set_cover(c.clone());
        } else if !info.has_video()
            && let Some(p) = self.list.current_entry().and_then(Entry::path)
            && let Some(c) = home::folder_cover(&p)
        {
            self.set_cover(Arc::new(c));
        }
        if info.has_video() {
            self.fit_window(1.0, false);
            if self.set.start_fullscreen {
                self.set_fullscreen(true);
            }
        }
        if let Some(f) = self.first_subtitles.take() {
            self.add_subtitles(Path::new(&f));
        }
        if let Some(t) = self.resume_offer.take() {
            let text = format!("Stopped at {} last time", widgets::clock(t));
            self.toasts.push(Toast { text, bad: false, until: Instant::now() + Duration::from_secs(10), offer: Some(("Continue", Offer::Resume(t))) });
        }
        if self.set.keep_history
            && let Some(p) = self.list.current_entry().and_then(Entry::path)
        {
            system::remember_file(&p);
        }
        self.remember();
    }

    fn set_cover(&mut self, data: Arc<Vec<u8>>) {
        let Some(s) = crate::ff::decode_image(&data).ok().and_then(|f| crate::still::shrink(&mut Default::default(), &f, 1.0, 0, 640)) else { return };
        let load = |n: &str, s: &crate::still::Still| self.ctx.load_texture(n, egui::ColorImage::from_rgba_unmultiplied([s.w as usize, s.h as usize], &s.rgba), egui::TextureOptions::LINEAR);
        self.cover = Some(load("cover", &s));
        self.cover_file = Some(data);
        self.blurred = Some(load("blurred", &visual::blur(&s)));
    }

    /// An address without media may hold a list of some: that of a radio station or a podcast.
    fn try_as_list(&mut self, why: &str) -> bool {
        let Some(x) = self.list.current.and_then(|c| self.list.entry_mut(c)) else { return false };
        if !["http://", "https://", "ftp://"].iter().any(|s| x.url.to_lowercase().starts_with(s)) || std::mem::replace(&mut x.listed, true) {
            return false;
        }
        let (id, url, options, why) = (x.id, x.url.clone(), x.options.clone(), why.to_string());
        let (tx, ctx) = (self.lists.0.clone(), self.ctx.clone());
        self.player.stop();
        self.fetching = Some(id);
        std::thread::spawn(move || {
            let got = crate::ff::fetch(&url, &options, 32 << 20, Duration::from_secs(20));
            let items = got.ok().and_then(|d| crate::playlist::parse_remote(&crate::subtitle::to_utf8(&d, ""), &url)).unwrap_or_default();
            let _ = tx.send(Fetched { id, url, items, why });
            ctx.request_repaint();
        });
        true
    }

    fn got_list(&mut self, f: Fetched) {
        let waiting = self.fetching == Some(f.id) && self.list.current == Some(f.id);
        self.fetching = self.fetching.filter(|i| *i != f.id);
        let Some(i) = self.list.index_of(f.id) else { return };
        if f.items.is_empty() {
            if waiting {
                self.give_up(f.why);
            }
            return;
        }
        self.history.note_stream(&f.url);
        let first = self.list.add(f.items, Some(i + 1));
        self.list.remove(&[f.id]);
        if let Some(n) = first.filter(|_| waiting) {
            self.play(n);
        }
    }

    fn on_failed(&mut self, e: String) {
        if !self.try_as_list(&e) {
            self.give_up(e);
        }
    }

    fn give_up(&mut self, e: String) {
        let name = self.list.current_entry().map(Entry::display).unwrap_or_default();
        self.complain(format!("“{name}” cannot be played: {e}"));
        self.error = Some(e);
        if let Some(x) = self.list.current.and_then(|c| self.list.entry_mut(c)) {
            x.failed = true;
        }
        // Go on with the next one, but not round and round.
        if let Some(n) = self.list.neighbour(1, Repeat::Off).filter(|n| self.list.index_of(*n).is_some_and(|i| !self.list.items[i].failed)) {
            self.play(n);
        } else {
            self.player.stop();
        }
    }

    fn on_ended(&mut self) {
        let sleep_now = matches!(self.sleep, Some(Sleep::EndOfItem));
        self.ended = true;
        self.remember();
        if sleep_now {
            self.sleep = None;
            self.player.set_paused(true);
            return;
        }
        if self.set.repeat == Repeat::One {
            self.ended = false;
            self.player.seek(0.0, true);
        } else if let Some(n) = self.list.neighbour(1, self.set.repeat) {
            self.play(n);
        } else if self.set.quit_at_end {
            self.act(Action::Quit);
        } else {
            self.player.set_paused(true);
            if self.info.as_ref().is_some_and(|i| !i.has_video()) {
                self.stop();
            }
        }
    }

    fn events(&mut self) {
        for e in self.player.tick() {
            match e {
                Event::Opened => self.on_opened(),
                Event::Failed(e) => self.on_failed(e),
                Event::Ended => self.on_ended(),
                Event::Advanced(id) => {
                    self.ended = true;
                    self.remember();
                    self.list.current = Some(id);
                    self.reset_media();
                    self.on_opened();
                }
                // Whatever playback has to say is about something that went wrong.
                Event::Notice(s) => self.complain(s),
            }
        }
    }

    // ------------------------------------------------------------ every frame

    /// Runs before each frame, and also while the window is hidden.
    pub fn logic(&mut self) {
        let ctx = self.ctx.clone();
        self.events();
        while let Ok((what, files)) = self.picks.1.try_recv() {
            self.picked(what, files);
        }
        while let Ok(f) = self.lists.1.try_recv() {
            self.got_list(f);
        }
        self.serve_remote();
        self.drain_hidden();
        if self.player.is_ready() {
            if self.remembered.elapsed() > Duration::from_secs(10) && !self.player.paused() {
                self.remember();
            }
            self.preload();
        }
        if let Some(Sleep::At(t)) = self.sleep {
            if Instant::now() >= t {
                self.sleep = None;
                self.player.set_paused(true);
                self.toast("Sleep timer: paused");
            } else {
                ctx.request_repaint_after(t - Instant::now());
            }
        }
        // Playing pictures keep the screen on; music does not need it.
        let busy = self.player.is_open() && !self.player.paused() && !self.ended && self.set.keep_awake && self.info.as_ref().is_some_and(|i| i.has_video());
        if busy != self.awake.is_some() && !self.offline {
            self.awake = busy.then(system::Awake::new);
        }
        if self.set.pause_when_minimized && ctx.input(|i| i.viewport().minimized == Some(true)) && self.player.is_ready() && !self.player.paused() {
            self.player.set_paused(true);
        }
        let end = ctx.input(|i| i.viewport().close_requested());
        if (end || self.quit) && self.player.is_open() {
            self.remember();
        }
        if end || self.quit {
            self.shutdown();
        }
        if self.player.is_open() && !self.player.paused() {
            // Often enough to notice the end and the start of the next item.
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        self.talk_to_system();
        self.toasts.retain(|t| t.until > Instant::now());
        if let Some(t) = self.toasts.iter().map(|t| t.until).min() {
            ctx.request_repaint_after(t - Instant::now());
        }
    }

    fn save_settings(&self) {
        match &self.options {
            Some((loaded, started)) => self.set.without_options(loaded, started).save(),
            None => self.set.save(),
        }
    }

    /// Writes everything down before the program ends.
    pub fn shutdown(&mut self) {
        let v = self.ctx.input(|i| (i.viewport().inner_rect.map(|r| r.size()), i.viewport().maximized == Some(true)));
        if self.mini.is_none() && !self.is_fullscreen() && let (Some(s), max) = v {
            self.history.maximized = max;
            if !max {
                self.history.window = Some([s.x, s.y]);
            }
            self.history.dirty = true;
        }
        if !self.offline {
            self.history.save();
            self.save_settings();
        }
        self.awake = None;
    }

    fn preload(&mut self) {
        if !self.set.gapless || self.seeking.is_some() || matches!(self.sleep, Some(Sleep::EndOfItem)) || self.player.loop_ab().1.is_some() {
            return;
        }
        let Some(left) = self.player.duration().map(|d| (d - self.player.position()) / self.player.speed()) else { return };
        if left > 12.0 {
            return;
        }
        let next = if self.set.repeat == Repeat::One { self.list.current } else { self.list.neighbour(1, self.set.repeat) };
        if let Some(e) = next.and_then(|n| self.list.index_of(n)).map(|i| self.list.items[i].clone())
            && !e.failed
            && e.start.is_none()
            && e.end.is_none()
            && self.list.current_entry().is_some_and(|c| c.end.is_none())
            && self.history.get(&e.url).and_then(Played::resume_at).is_none_or(|_| self.set.resume == Resume::Never)
        {
            let src = self.source_of(&e, None);
            self.player.preload(e.id, src);
        }
    }

    /// Hands changed settings to whoever uses them, and saves them once things settle.
    pub fn sync_settings(&mut self) {
        if self.set != *self.applied {
            let old = self.applied.clone();
            let new = Arc::new(self.set.clone());
            self.applied = new.clone();
            self.player.set_settings(new);
            if (old.theme, old.accent, old.ui_scale) != (self.set.theme, self.set.accent, self.set.ui_scale) {
                theme::apply(&self.ctx, &self.set);
            }
            if old.keys != self.set.keys {
                self.keys = Arc::new(Keys::new(&self.set.keys));
            }
            if old.shuffle != self.set.shuffle {
                self.list.set_shuffle(self.set.shuffle);
                self.player.drop_next();
            }
            if old.repeat != self.set.repeat {
                self.player.drop_next();
            }
            if old.system_title_bar != self.set.system_title_bar {
                self.ctx.send_viewport_cmd(ViewportCommand::Decorations(self.set.system_title_bar));
            }
            if old.always_on_top != self.set.always_on_top {
                self.apply_level();
            }
            self.save_at = Some(Instant::now() + Duration::from_secs(1));
        }
        if self.save_at.is_some_and(|t| t <= Instant::now()) {
            self.save_at = None;
            if !self.offline {
                self.save_settings();
            }
        }
        if self.history.dirty && self.remembered.elapsed() > Duration::from_secs(1) && !self.offline {
            self.history.save();
        }
        if let Some(t) = self.save_at {
            self.ctx.request_repaint_after(t.saturating_duration_since(Instant::now()));
        }
    }

    // ------------------------------------------------------------ input

    /// Keys that no text field wanted.
    pub fn hotkeys(&mut self) {
        let ctx = self.ctx.clone();
        if ctx.egui_wants_keyboard_input() && ctx.text_edit_focused() || self.prefs.capturing() {
            return;
        }
        let modal = self.dialog.is_some();
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Key { key, pressed: true, repeat, modifiers, .. } => {
                    if modal {
                        if key == Key::Escape {
                            self.dialog = None;
                        }
                        continue;
                    }
                    // Tab and Enter move between controls and press them.
                    if ctx.memory(|m| m.focused().is_some()) && matches!(key, Key::Space | Key::Enter | Key::ArrowLeft | Key::ArrowRight) {
                        continue;
                    }
                    if let Some(a) = self.keys.find(modifiers, key) {
                        if !repeat || a.repeats() {
                            self.act(a);
                        }
                        continue;
                    }
                    let media = match key {
                        Key::MediaPlayPause => Some(Press::Toggle),
                        Key::MediaStop => Some(Press::Stop),
                        Key::MediaTrackNext => Some(Press::Next),
                        Key::MediaTrackPrevious => Some(Press::Previous),
                        _ => None,
                    };
                    if let Some(m) = media.filter(|_| !repeat) {
                        self.press(m, true);
                    }
                    // Digits jump to tenths of the media.
                    if modifiers.is_none()
                        && self.page == Page::Player
                        && let Some(n) = (Key::ALL.iter().filter(|k| matches!(k, Key::Num0 | Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 | Key::Num6 | Key::Num7 | Key::Num8 | Key::Num9))).position(|k| *k == key)
                        && let Some(d) = self.player.duration()
                    {
                        self.seek_to(d * n as f64 / 10.0);
                    }
                }
                egui::Event::Paste(s) if !modal => self.open_text(&s),
                _ => {}
            }
        }
        let dropped: Vec<String> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_string_lossy().into_owned()).collect());
        if !dropped.is_empty() {
            if ctx.input(|i| i.modifiers.shift) || self.panel == Some(Panel::Queue) && self.player.is_open() { self.enqueue(&dropped) } else { self.open(&dropped) }
        }
    }

    /// Opens an address or path the user pasted or typed.
    pub fn open_text(&mut self, s: &str) {
        let all: Vec<String> = s.lines().map(|l| l.trim().trim_matches('"').to_string()).filter(|l| !l.is_empty()).collect();
        if !all.is_empty() && all.iter().all(|l| l.contains("://") || Path::new(l).exists()) {
            self.open(&all);
        } else if !all.is_empty() {
            self.complain("The clipboard holds neither an address nor a file.");
        }
    }

    // ------------------------------------------------------------ playback helpers

    pub fn session(&self) -> Option<Arc<Session>> {
        self.player.session().cloned()
    }
    pub fn playing(&self) -> bool {
        self.player.is_open() && !self.player.paused() && !self.ended
    }

    pub fn toggle_play(&mut self) {
        if self.ended {
            self.ended = false;
            self.player.set_paused(false);
            self.player.seek(0.0, true);
        } else if self.player.is_open() {
            let p = !self.player.paused();
            self.player.set_paused(p);
            self.osd(if p { icons::PAUSE } else { icons::PLAY }, "");
            if p {
                self.remember();
            }
        } else if let Some(id) = self.list.current.or(self.list.items.first().map(|e| e.id)) {
            self.play(id);
        } else if let Some(p) = self.history.items.first().cloned() {
            self.open(&[p.url]);
        } else {
            self.act(Action::OpenFile);
        }
    }

    pub fn seek_to(&mut self, t: f64) {
        if self.info.as_ref().is_some_and(|i| i.seekable) {
            self.ended = false;
            self.player.seek(t, !self.set.fast_seek);
            self.sought_at = Instant::now();
        }
    }
    fn jump(&mut self, by: f64) {
        if !self.info.as_ref().is_some_and(|i| i.seekable) {
            self.osd(icons::PROHIBIT, "This stream cannot be moved through");
            return;
        }
        let was_ended = std::mem::take(&mut self.ended);
        let d = self.player.duration();
        let to = (self.player.position() + by).clamp(0.0, d.unwrap_or(f64::MAX));
        if was_ended && by < 0.0 {
            self.player.set_paused(false);
        }
        // Jumping past the end ends it.
        if by > 0.0 && d.is_some_and(|d| to >= d - 0.05) && self.list.neighbour(1, self.set.repeat).is_some() {
            self.act(Action::Next);
            return;
        }
        self.player.seek(to, !self.set.fast_seek);
        self.sought_at = Instant::now();
        let icon = if by < 0.0 { icons::REWIND } else { icons::FAST_FORWARD };
        let s = by.abs();
        let what = if s >= 60.0 { format!("{} min", (s / 60.0 * 10.0).round() / 10.0) } else { format!("{s} s") };
        self.osd(icon, format!("{}{what}   {}{}", if by < 0.0 { "−" } else { "+" }, widgets::clock(to), d.map(|d| format!(" / {}", widgets::clock(d))).unwrap_or_default()));
    }

    pub fn set_volume(&mut self, v: f32) {
        self.set.volume = ((v * 100.0).round() / 100.0).clamp(0.0, self.set.max_volume);
        self.set.muted = false;
        self.show_volume();
    }
    pub fn volume_icon(&self) -> &'static str {
        match self.set.volume {
            _ if self.set.muted => icons::SPEAKER_X,
            0.0 => icons::SPEAKER_NONE,
            v if v < 0.5 => icons::SPEAKER_LOW,
            _ => icons::SPEAKER_HIGH,
        }
    }
    fn show_volume(&mut self) {
        let v = self.set.volume;
        let t = if self.set.muted { "Muted".into() } else { format!("{:.0} %", v * 100.0) };
        self.osd_level(self.volume_icon(), t, if self.set.muted { 0.0 } else { v / self.set.max_volume });
    }

    pub fn set_speed(&mut self, v: f64) {
        let v = (v * 100.0).round() / 100.0;
        self.player.set_speed(v.clamp(0.1, 8.0));
        self.osd(icons::GAUGE, format!("{}×", self.player.speed()));
    }

    fn cycle<T: Copy + PartialEq>(all: &[T], now: T) -> T {
        all[(all.iter().position(|x| *x == now).unwrap_or(0) + 1) % all.len()]
    }

    pub fn audio_tracks(&self) -> Vec<(usize, String)> {
        self.info.iter().flat_map(|i| i.of(Kind::Audio)).enumerate().map(|(n, s)| (s.index, s.label(n + 1))).collect()
    }
    pub fn subtitle_tracks(&self) -> Vec<(TrackId, String)> {
        self.session().map(|s| s.subs.lock().tracks.iter().map(|t| (t.id.clone(), t.label.clone())).collect()).unwrap_or_default()
    }
    pub fn subtitle_active(&self, second: bool) -> Option<TrackId> {
        let s = self.session()?;
        let s = s.subs.lock();
        if second { s.second.clone() } else { s.active.clone() }
    }
    pub fn select_audio(&mut self, i: Option<usize>) {
        if let Some(s) = self.session() {
            s.select(Kind::Audio, i);
            let l = i.and_then(|i| self.audio_tracks().into_iter().find(|t| t.0 == i)).map_or("Sound off".into(), |t| t.1);
            self.osd(icons::SPEAKER_HIFI, l);
        }
    }
    pub fn select_subtitle(&mut self, id: Option<TrackId>, second: bool) {
        if let Some(s) = self.session() {
            let l = id.as_ref().and_then(|i| self.subtitle_tracks().into_iter().find(|t| t.0 == *i)).map_or("Subtitles off".into(), |t| t.1);
            s.select_subtitle(id, second);
            self.osd(icons::SUBTITLES, l);
        }
    }

    pub fn add_subtitles(&mut self, p: &Path) {
        let Some(s) = self.session() else { return };
        match subtitle::load_file(p, &self.set.sub_encoding) {
            Ok(tracks) if !tracks.is_empty() => {
                let mut first = None;
                for t in tracks {
                    let id = s.subs.lock().add(t);
                    first.get_or_insert(id);
                }
                self.select_subtitle(first, false);
            }
            Ok(_) => self.complain("This file holds no subtitles."),
            Err(e) => self.complain(format!("These subtitles cannot be read: {e}")),
        }
    }

    pub fn chapter_step(&mut self, by: i64) {
        let Some(i) = self.info.clone().filter(|i| !i.chapters.is_empty()) else { return };
        let t = self.player.position();
        let now = i.chapter_at(t).map_or(-1, |c| c as i64);
        // Going back first returns to the start of the chapter.
        let to = if by < 0 && now >= 0 && t - i.chapters[now as usize].start > 3.0 { now } else { now + by };
        if let Some(c) = usize::try_from(to).ok().and_then(|n| i.chapters.get(n)) {
            self.seek_to(c.start);
            self.osd(icons::BOOKMARKS, c.title.clone());
        }
    }

    pub fn snapshot(&mut self, copy: bool) {
        if !self.screen.lock().has_picture() {
            return;
        }
        if copy {
            let ctx = self.ctx.clone();
            self.screen.lock().take_snapshot(Box::new(move |w, h, d| ctx.copy_image(egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &d))));
            self.osd(icons::COPY, "Picture copied");
            self.ctx.request_repaint();
            return;
        }
        let (fmt, ext) = match self.set.snapshot_format {
            SnapshotFormat::Png => (crate::ff::ImageFormat::Png, "png"),
            SnapshotFormat::Jpeg => (crate::ff::ImageFormat::Jpeg, "jpg"),
        };
        let name = self.list.current_entry().map(|e| safe_name(&e.title)).unwrap_or_default();
        let dir = self.set.snapshot_folder();
        let at = widgets::clock(self.player.position()).replace(':', "-");
        let file = free_name(&dir, &format!("{name} {at}"), ext);
        let shown = file.clone();
        self.screen.lock().take_snapshot(Box::new(move |w, h, d| {
            std::thread::spawn(move || {
                let r = (|| {
                    let mut f = crate::ff::Frame::video(crate::ff::sys::AVPixelFormat::AV_PIX_FMT_RGBA, w as i32, h as i32).map_err(|e| e.to_string())?;
                    let (p, st) = f.plane_mut(0, h as usize).ok_or("no memory")?;
                    for (y, row) in d.chunks_exact(w as usize * 4).enumerate() {
                        p[y * st..][..row.len()].copy_from_slice(row);
                    }
                    let b = crate::ff::encode_image(&f, fmt, 95).map_err(|e| e.to_string())?;
                    std::fs::create_dir_all(file.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
                    std::fs::write(&file, b).map_err(|e| e.to_string())
                })();
                if let Err(e) = r {
                    log::error!("cannot save the snapshot: {e}");
                }
            });
        }));
        self.toasts.push(Toast {
            text: format!("Snapshot: {}", shown.file_name().unwrap_or_default().to_string_lossy()),
            bad: false,
            until: Instant::now() + Duration::from_secs(4),
            offer: Some(("Show", Offer::Folder(shown))),
        });
        self.ctx.request_repaint();
    }

    pub fn toggle_record(&mut self) {
        let Some(s) = self.session() else { return };
        if let Some(p) = s.recording() {
            s.order(Order::Record(None));
            self.toasts.push(Toast { text: "Recording saved".into(), bad: false, until: Instant::now() + Duration::from_secs(5), offer: Some(("Show", Offer::Folder(p))) });
        } else {
            let name = self.list.current_entry().map(|e| safe_name(&e.title)).unwrap_or_default();
            let ext = if self.info.as_ref().is_some_and(|i| i.has_video()) { "mkv" } else { "mka" };
            let p = free_name(&self.set.record_folder(), &format!("{name} recording"), ext);
            s.order(Order::Record(Some(p)));
            self.osd(icons::RECORD, "Recording");
        }
    }

    // ------------------------------------------------------------ dialogs

    pub fn ask_files(&mut self, what: Pick, mut ask: system::Ask) {
        if !ask.dir.is_dir() {
            ask.dir = self.history.last_folder.clone().filter(|d| d.is_dir()).unwrap_or_else(crate::settings::home);
        }
        let tx = self.picks.0.clone();
        let (a, b) = channel();
        let ctx = self.ctx.clone();
        if !self.offline && system::native_dialog(&ask, a, move || ctx.request_repaint()) {
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                if let Ok(v) = b.recv() {
                    let _ = tx.send((what, v));
                    ctx.request_repaint();
                }
            });
        } else {
            self.dialog = Some(dialogs::Dialog::Files(files::Browser::picker(ask), what));
        }
    }

    pub fn pick(&mut self, what: Pick) {
        use system::{Ask, Mode};
        let dir = self.history.last_folder.clone().unwrap_or_default();
        let media: Vec<&'static str> = [crate::playlist::VIDEO_EXT, crate::playlist::AUDIO_EXT, crate::playlist::PLAYLIST_EXT, &["iso"], crate::playlist::IMAGE_EXT].concat();
        let ask = |title, mode, ext, what, dir| Ask { title, mode, name: String::new(), dir, ext, what };
        let a = match what {
            Pick::Open => ask("Open", Mode::Files, media, "Media files", dir),
            Pick::Queue => ask("Add to the queue", Mode::Files, media, "Media files", dir),
            Pick::Subtitles => ask("Add subtitles", Mode::Files, subtitle::EXTENSIONS.to_vec(), "Subtitles", self.list.current_entry().and_then(Entry::path).and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or(dir)),
            Pick::SaveList => Ask { name: "Playlist.xspf".into(), ..ask("Save the queue", Mode::Save, vec!["xspf", "m3u8"], "Playlists", dir) },
            Pick::ConvertAdd => ask("Convert", Mode::Files, media, "Media files", dir),
            Pick::ConvertTo => ask("Where to save", Mode::Folder, vec![], "", self.convert.folder.clone()),
            Pick::SnapshotDir => ask("Folder for snapshots", Mode::Folder, vec![], "", self.set.snapshot_folder()),
            Pick::RecordDir => ask("Folder for recordings", Mode::Folder, vec![], "", self.set.record_folder()),
            Pick::Logo => ask("Logo", Mode::Files, crate::playlist::IMAGE_EXT.to_vec(), "Pictures", dir),
        };
        self.ask_files(what, a);
    }

    fn picked(&mut self, what: Pick, files: Vec<PathBuf>) {
        let Some(first) = files.first().cloned() else { return };
        let all: Vec<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        match what {
            Pick::Open => self.open(&all),
            Pick::Queue => self.enqueue(&all),
            Pick::Subtitles => files.iter().for_each(|p| self.add_subtitles(p)),
            Pick::SaveList => {
                let p = if first.extension().is_none() { first.with_extension("xspf") } else { first };
                match crate::playlist::save(&p, &self.list.items) {
                    Ok(()) => self.toast("Playlist saved"),
                    Err(e) => self.complain(format!("The playlist cannot be saved: {e}")),
                }
            }
            Pick::ConvertAdd => self.convert.add(&all),
            Pick::ConvertTo => self.convert.folder = first,
            Pick::SnapshotDir => self.set.snapshot_dir = Some(first),
            Pick::RecordDir => self.set.record_dir = Some(first),
            Pick::Logo => self.set.video_fx.logo = Some(first),
        }
    }

    pub fn accept(&mut self, o: Offer) {
        match o {
            Offer::Resume(t) => self.seek_to(t),
            Offer::Folder(p) => system::show_in_folder(&p),
            Offer::Messages => self.dialog = Some(dialogs::Dialog::Messages),
        }
    }

    pub fn toggle_panel(&mut self, p: Panel) {
        if self.page != Page::Player && self.player.is_open() {
            self.page = Page::Player;
            self.panel = Some(p);
        } else {
            self.panel = if self.panel == Some(p) { None } else { Some(p) };
        }
        if let Some(p) = self.panel {
            self.last_panel = p;
        }
    }

    pub fn go(&mut self, p: Page) {
        if p != Page::Player {
            self.library = p;
        }
        self.page = p;
        if p == Page::Files {
            self.browser.refresh();
        }
    }

    // ------------------------------------------------------------ actions

    pub fn act(&mut self, a: Action) {
        use Action::*;
        let has = self.player.is_open();
        let s = self.set.clone();
        match a {
            PlayPause => self.toggle_play(),
            Stop => self.stop(),
            Previous => {
                // Like most players: first back to the start, then to the one before.
                if self.player.position() > 5.0 && has && !self.ended {
                    self.seek_to(0.0);
                } else if let Some(p) = self.list.neighbour(-1, self.set.repeat) {
                    self.play(p);
                } else if has {
                    self.seek_to(0.0);
                }
            }
            Next => {
                if let Some(n) = self.list.neighbour(1, self.set.repeat) {
                    self.play(n);
                }
            }
            BackVeryShort => self.jump(-s.jump_very_short),
            ForwardVeryShort => self.jump(s.jump_very_short),
            BackShort => self.jump(-s.jump_short),
            ForwardShort => self.jump(s.jump_short),
            BackMedium => self.jump(-s.jump_medium),
            ForwardMedium => self.jump(s.jump_medium),
            BackLong => self.jump(-s.jump_long),
            ForwardLong => self.jump(s.jump_long),
            ToStart => self.seek_to(0.0),
            JumpTo if has => self.dialog = Some(dialogs::Dialog::JumpTo(String::new())),
            JumpTo => {}
            NextFrame => self.player.step(1),
            PreviousFrame => self.player.step(-1),
            Faster => self.set_speed(self.player.speed() * 1.5),
            Slower => self.set_speed(self.player.speed() / 1.5),
            FasterFine => self.set_speed(self.player.speed() + 0.1),
            SlowerFine => self.set_speed(self.player.speed() - 0.1),
            NormalSpeed => self.set_speed(1.0),
            LoopAb if has => {
                let t = self.player.position();
                match self.player.loop_ab() {
                    (None, _) => {
                        self.player.set_loop_ab(Some(t), None);
                        self.osd(icons::REPEAT, format!("Section starts at {}", widgets::clock(t)));
                    }
                    (Some(a), None) if t > a + 0.1 => {
                        self.player.set_loop_ab(Some(a), Some(t));
                        self.player.drop_next();
                        self.osd(icons::REPEAT, format!("Repeating {} – {}", widgets::clock(a), widgets::clock(t)));
                    }
                    _ => {
                        self.player.set_loop_ab(None, None);
                        self.osd(icons::REPEAT, "Section off");
                    }
                }
            }
            LoopAb => {}
            Repeat => {
                self.set.repeat = Self::cycle(crate::settings::Repeat::ALL, s.repeat);
                self.osd(if self.set.repeat == crate::settings::Repeat::One { icons::REPEAT_ONCE } else { icons::REPEAT }, self.set.repeat.label().replace("Off", "Repeat off"));
            }
            Shuffle => {
                self.set.shuffle = !s.shuffle;
                self.osd(icons::SHUFFLE, if self.set.shuffle { "Shuffle on" } else { "Shuffle off" });
            }
            NextChapter => self.chapter_step(1),
            PreviousChapter => self.chapter_step(-1),
            AddBookmark => {
                if let (Some(u), true) = (self.current_url(), has) {
                    let t = self.player.position();
                    self.history.add_mark(&u, t, format!("Bookmark {}", self.history.marks(&u).len() + 1));
                    self.osd(icons::BOOKMARK_SIMPLE, format!("Bookmark at {}", widgets::clock(t)));
                }
            }
            Record => self.toggle_record(),

            VolumeUp => self.set_volume(s.volume + s.volume_step),
            VolumeDown => self.set_volume(s.volume - s.volume_step),
            Mute => {
                self.set.muted = !s.muted;
                self.show_volume();
            }
            AudioTrack => {
                let t = self.audio_tracks();
                if let Some(s) = self.session().filter(|_| !t.is_empty()) {
                    let at = t.iter().position(|x| Some(x.0) == s.selection().audio);
                    self.select_audio(Some(t[at.map_or(0, |a| (a + 1) % t.len())].0));
                }
            }
            AudioDevice => {
                self.list_devices();
                let d = self.devices.lock().clone().unwrap_or_default().1;
                if !d.is_empty() {
                    let ids: Vec<Option<String>> = std::iter::once(None).chain(d.iter().map(|x| Some(x.id.clone()))).collect();
                    let i = (ids.iter().position(|x| *x == s.audio_device).unwrap_or(0) + 1) % ids.len();
                    self.set.audio_device = ids[i].clone();
                    self.osd(icons::SPEAKER_HIFI, if i == 0 { "System default".to_string() } else { d[i - 1].name.clone() });
                }
            }
            AudioLater | AudioEarlier => {
                let d = self.player.audio_delay() + if a == AudioLater { 0.05 } else { -0.05 };
                self.set_audio_delay(d);
            }
            Visualizer => {
                self.set.visualizer = Self::cycle(self::Visualizer::ALL, s.visualizer);
                self.osd(icons::WAVEFORM, self.set.visualizer.label());
            }

            Fullscreen => {
                let on = !self.is_fullscreen();
                self.set_fullscreen(on);
            }
            LeaveFullscreen => {
                if self.is_fullscreen() {
                    self.set_fullscreen(false);
                } else if self.mini.is_some() {
                    self.leave_mini();
                } else if self.page == Page::Player && self.panel.is_some() {
                    self.panel = None;
                } else if self.page == Page::Player {
                    self.page = self.library;
                } else if has {
                    self.page = Page::Player;
                }
            }
            AspectRatio => {
                self.view.aspect = (self.view.aspect + 1) % ASPECTS.len();
                self.osd(icons::RECTANGLE, format!("Aspect ratio: {}", ASPECTS[self.view.aspect].0));
            }
            Crop => {
                self.view.crop = (self.view.crop + 1) % CROPS.len();
                self.osd(icons::CROP, format!("Crop: {}", CROPS[self.view.crop].0));
            }
            ZoomIn | ZoomOut => {
                self.view.zoom = (self.view.zoom * if a == ZoomIn { 1.1 } else { 1.0 / 1.1 }).clamp(0.25, 8.0);
                self.osd(icons::MAGNIFYING_GLASS, format!("Zoom {:.0} %", self.view.zoom * 100.0));
            }
            ZoomReset => {
                self.view.zoom = 1.0;
                self.view.pan = Vec2::ZERO;
                self.osd(icons::ARROWS_OUT, "Fit to the window");
            }
            Rotate => {
                self.view.turns = (self.view.turns + 1) % 4;
                self.osd(icons::ARROW_CLOCKWISE, format!("Rotated by {}°", self.view.turns as u32 * 90));
            }
            Deinterlace => {
                self.set.deinterlace = if s.deinterlace == self::Deinterlace::Off { self::Deinterlace::On } else { self::Deinterlace::Off };
                self.osd(icons::ROWS, format!("Deinterlace: {}", self.set.deinterlace.label()));
            }
            DeinterlaceMode => {
                self.set.deinterlace_mode = Self::cycle(self::DeinterlaceMode::ALL, s.deinterlace_mode);
                self.osd(icons::ROWS, format!("Deinterlace: {}", self.set.deinterlace_mode.label()));
            }
            Snapshot => self.snapshot(false),
            SnapshotCopy => self.snapshot(true),
            MiniPlayer => self.toggle_mini(),
            AlwaysOnTop => {
                self.set.always_on_top = !s.always_on_top;
                self.osd(icons::PUSH_PIN, if self.set.always_on_top { "Always on top" } else { "Not on top any more" });
            }
            LookAround => {
                self.view.sphere = if self.view.sphere.is_some() { None } else { Some([0.0, 0.0, 0.0, 90.0]) };
                self.osd(icons::GLOBE, if self.view.sphere.is_some() { "360° view: drag to look around" } else { "360° view off" });
            }

            SubtitleTrack => {
                let t = self.subtitle_tracks();
                if t.is_empty() {
                    self.osd(icons::SUBTITLES, "No subtitles");
                } else {
                    let at = self.subtitle_active(false).and_then(|a| t.iter().position(|x| x.0 == a));
                    let next = match at {
                        None => Some(0),
                        Some(i) if i + 1 < t.len() => Some(i + 1),
                        _ => None,
                    };
                    self.select_subtitle(next.map(|i| t[i].0.clone()), false);
                }
            }
            SubtitlesOnOff => {
                if self.subtitle_active(false).is_some() {
                    self.select_subtitle(None, false);
                } else if let Some(t) = self.subtitle_tracks().first() {
                    self.select_subtitle(Some(t.0.clone()), false);
                }
            }
            SubtitlesLater | SubtitlesEarlier => {
                self.sub_delay[0] = ((self.sub_delay[0] + if a == SubtitlesLater { 0.05 } else { -0.05 }) * 1000.0).round() / 1000.0;
                self.osd(icons::SUBTITLES, format!("Subtitle delay {:+.0} ms", self.sub_delay[0] * 1000.0));
            }
            SubtitlesHeard | SubtitlesSeen => {
                self.sync_marks[(a == SubtitlesSeen) as usize] = Some(self.player.position());
                if let [Some(heard), Some(seen)] = self.sync_marks {
                    self.sub_delay[0] += heard - seen;
                    self.sync_marks = [None; 2];
                    self.osd(icons::SUBTITLES, format!("In sync: subtitle delay {:+.0} ms", self.sub_delay[0] * 1000.0));
                } else {
                    self.osd(icons::SUBTITLES, if a == SubtitlesHeard { "Heard. Now press the other key when the line appears" } else { "Seen. Now press the other key when you hear the line" });
                }
            }
            SubtitlesReset => {
                self.sub_delay = [0.0; 2];
                self.sync_marks = [None; 2];
                self.osd(icons::SUBTITLES, "Subtitle timing reset");
            }
            SubtitlesBigger | SubtitlesSmaller => {
                self.set.sub_style.scale = ((s.sub_style.scale + if a == SubtitlesBigger { 0.1 } else { -0.1 }) * 10.0).round().clamp(3.0, 40.0) / 10.0;
                self.osd(icons::TEXT_AA, format!("Subtitle size {:.0} %", self.set.sub_style.scale * 100.0));
            }
            AddSubtitles if has => self.pick(Pick::Subtitles),
            AddSubtitles => {}

            OpenFile => self.pick(Pick::Open),
            OpenFolder => {
                let dir = self.history.last_folder.clone().unwrap_or_default();
                self.ask_files(Pick::Open, system::Ask { title: "Open a folder", mode: system::Mode::Folder, name: String::new(), dir, ext: vec![], what: "" });
            }
            OpenStream => self.go(Page::Network),
            OpenDevice => self.go(Page::Devices),
            OpenClipboard => self.ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            SavePlaylist => {
                if self.list.items.is_empty() {
                    self.toast("The queue is empty");
                } else {
                    self.pick(Pick::SaveList);
                }
            }
            Convert => {
                if let Some(u) = self.current_url().filter(|_| has) {
                    self.convert.add(&[u]);
                }
                self.go(Page::Convert);
            }
            ShowInFolder => {
                if let Some(p) = self.list.current_entry().and_then(Entry::path) {
                    system::show_in_folder(&p);
                }
            }
            Quit => {
                self.quit = true;
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
            }

            CommandPalette => self.dialog = Some(dialogs::Dialog::Palette(String::new(), 0)),
            Home => self.go(Page::Home),
            Queue => self.toggle_panel(Panel::Queue),
            SoundPanel => self.toggle_panel(Panel::Sound),
            PicturePanel => self.toggle_panel(Panel::Picture),
            SubtitlePanel => self.toggle_panel(Panel::Subtitles),
            ChapterPanel => self.toggle_panel(Panel::Chapters),
            InfoPanel => self.toggle_panel(Panel::Info),
            Statistics => self.stats = !self.stats,
            Messages => self.dialog = Some(dialogs::Dialog::Messages),
            Preferences => self.go(Page::Settings),
            Shortcuts => self.dialog = Some(dialogs::Dialog::Shortcuts(String::new())),
            About => self.dialog = Some(dialogs::Dialog::About),
        }
        self.active_at = Instant::now();
        self.ctx.request_repaint();
    }

    pub fn set_audio_delay(&mut self, d: f64) {
        let d = (d * 1000.0).round() / 1000.0;
        self.player.set_audio_delay(d.clamp(-10.0, 10.0));
        self.osd(icons::TIMER, format!("Sound delay {:+.0} ms", d * 1000.0));
    }

    /// Looks for sound devices in the background, again only if one has come or gone.
    pub fn list_devices(&self) {
        let now = audio::DEVICE_CHANGES.load(std::sync::atomic::Ordering::Relaxed);
        let mut d = self.devices.lock();
        if self.offline || d.as_ref().is_some_and(|d| d.0 == now) {
            return;
        }
        *d = Some((now, d.take().map(|d| d.1).unwrap_or_default()));
        let (d, ctx) = (self.devices.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let v = audio::devices();
            if let Some(d) = &mut *d.lock() {
                d.1 = v;
            }
            ctx.request_repaint();
        });
    }

    pub fn state(&self) -> Option<State> {
        self.player.session().map(|s| s.state())
    }

    /// Resizes the window to the shape of the picture. `k` is the size relative to the picture.
    pub fn fit_window(&mut self, k: f32, exact: bool) {
        let ctx = self.ctx.clone();
        let busy = ctx.input(|i| i.viewport().maximized == Some(true)) || self.is_fullscreen() || self.mini.is_some();
        let Some(v) = self.info.as_ref().and_then(|i| i.of(Kind::Video).next().cloned()) else { return };
        if (!self.set.resize_to_video && !exact) || busy {
            return;
        }
        let ppp = ctx.pixels_per_point();
        let (w, h) = crate::video::display_size(v.width as u32, v.height as u32, ((v.sar * 10000.0) as i32, 10000), (v.rotation / 90) as u8);
        if w < 16.0 || h < 16.0 {
            return;
        }
        let monitor = ctx.input(|i| i.viewport().monitor_size).unwrap_or(vec2(1920.0, 1080.0));
        let now = ctx.content_rect().size();
        let mut size = vec2(w, h) * k / ppp;
        if !exact {
            // Keep about the area the user chose, but take on the shape of the picture.
            size *= ((now.x * now.y) / (size.x * size.y)).sqrt();
        }
        let room = monitor * 0.9;
        size *= (room.x / size.x).min(room.y / size.y).min(1.0);
        size *= (480.0 / size.x).max(270.0 / size.y).max(1.0);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size.round()));
    }
}

/// A file name that is not taken yet.
pub fn free_name(dir: &Path, name: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{name}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{name} ({n}).{ext}"));
        n += 1;
    }
    p
}

/// Without the characters file systems refuse.
pub fn safe_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let t = t.trim().trim_end_matches('.');
    if t.is_empty() { "video".into() } else { t.chars().take(120).collect() }
}
