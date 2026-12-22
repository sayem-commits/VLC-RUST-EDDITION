//! The page for converting files and sending them to the network.

use super::home::page_title;
use super::theme::{DANGER, GOOD, pal, text};
use super::widgets::*;
use super::{App, Pick, free_name, icons, safe_name};
use crate::convert::{ACodec, AudioPlan, LEVELS, Plan, Progress, VCodec, VideoPlan, run};
use crate::playlist::{Entry, collect};
use crate::settings::Settings;
use egui::*;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

pub struct Preset {
    name: &'static str,
    about: &'static str,
    ext: &'static str,
    format: &'static str,
    video: Option<Option<VCodec>>,
    audio: Option<Option<(ACodec, i32)>>,
}

/// `Some(None)` copies a stream as it is.
const PRESETS: &[Preset] = &[
    Preset { name: "MP4", about: "H.264 and AAC. Plays everywhere", ext: "mp4", format: "mp4", video: Some(Some(VCodec::H264)), audio: Some(Some((ACodec::Aac, 192))) },
    Preset { name: "MP4, small", about: "H.265 and AAC. Half the size, for newer devices", ext: "mp4", format: "mp4", video: Some(Some(VCodec::Hevc)), audio: Some(Some((ACodec::Aac, 160))) },
    Preset { name: "MKV, not converted", about: "Another container, the very same picture and sound. Takes seconds", ext: "mkv", format: "matroska", video: Some(None), audio: Some(None) },
    Preset { name: "MP4, not converted", about: "The same for devices that want MP4", ext: "mp4", format: "mp4", video: Some(None), audio: Some(None) },
    Preset { name: "WebM", about: "VP9 and Opus, for web pages", ext: "webm", format: "webm", video: Some(Some(VCodec::Vp9)), audio: Some(Some((ACodec::Opus, 128))) },
    Preset { name: "AV1", about: "AV1 and Opus. The smallest files", ext: "mkv", format: "matroska", video: Some(Some(VCodec::Av1)), audio: Some(Some((ACodec::Opus, 128))) },
    Preset { name: "AVI", about: "MPEG-4 and MP3, for old players", ext: "avi", format: "avi", video: Some(Some(VCodec::Mpeg4)), audio: Some(Some((ACodec::Mp3, 192))) },
    Preset { name: "MPEG-2", about: "For DVD players and televisions", ext: "ts", format: "mpegts", video: Some(Some(VCodec::Mpeg2)), audio: Some(Some((ACodec::Ac3, 384))) },
    Preset { name: "WMV", about: "WMV and WMA, for old Windows programs", ext: "wmv", format: "asf", video: Some(Some(VCodec::Wmv)), audio: Some(Some((ACodec::Wma, 192))) },
    Preset { name: "ProRes", about: "For editing. Very large", ext: "mov", format: "mov", video: Some(Some(VCodec::ProRes)), audio: Some(Some((ACodec::Pcm24, 0))) },
    Preset { name: "GIF", about: "A moving picture without sound. For short clips", ext: "gif", format: "gif", video: Some(Some(VCodec::Gif)), audio: None },
    Preset { name: "MP3", about: "Sound only. Plays everywhere", ext: "mp3", format: "mp3", video: None, audio: Some(Some((ACodec::Mp3, 256))) },
    Preset { name: "AAC", about: "Sound only, better than MP3 at the same size", ext: "m4a", format: "ipod", video: None, audio: Some(Some((ACodec::Aac, 192))) },
    Preset { name: "Opus", about: "Sound only, the best at small sizes", ext: "opus", format: "opus", video: None, audio: Some(Some((ACodec::Opus, 128))) },
    Preset { name: "Ogg Vorbis", about: "Sound only", ext: "ogg", format: "ogg", video: None, audio: Some(Some((ACodec::Vorbis, 192))) },
    Preset { name: "FLAC", about: "Sound only, nothing is lost", ext: "flac", format: "flac", video: None, audio: Some(Some((ACodec::Flac, 0))) },
    Preset { name: "WAV", about: "Sound only, uncompressed", ext: "wav", format: "wav", video: None, audio: Some(Some((ACodec::Pcm16, 0))) },
];

impl Preset {
    fn available(&self) -> bool {
        self.video.flatten().is_none_or(VCodec::available) && self.audio.flatten().is_none_or(|a| a.0.available())
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Waiting,
    Running,
    Done,
    Failed(String),
}

pub struct Job {
    pub name: String,
    pub plan: Plan,
    pub progress: Progress,
    pub status: Mutex<Status>,
}

#[derive(Default)]
struct Queue {
    jobs: Mutex<VecDeque<Arc<Job>>>,
    busy: Mutex<bool>,
}

pub struct ConvertState {
    files: Vec<Entry>,
    preset: usize,
    level: usize,
    height: Option<i32>,
    fps: Option<f64>,
    kbps: i32,
    channels: Option<usize>,
    rate: Option<i32>,
    deinterlace: bool,
    subtitles: bool,
    from: String,
    to: String,
    pub folder: PathBuf,
    address: String,
    send: bool,
    more: bool,
    pub jobs: Vec<Arc<Job>>,
    queue: Arc<Queue>,
}

impl ConvertState {
    /// How far the running conversion is, in steps of a hundredth.
    pub fn progress(&self) -> Option<f32> {
        let j = self.jobs.iter().find(|j| *j.status.lock() == Status::Running)?;
        j.progress.share().map(|s| (s * 100.0).round() / 100.0)
    }
    pub fn new(s: &Settings) -> ConvertState {
        ConvertState {
            files: vec![],
            preset: 0,
            level: 1,
            height: None,
            fps: None,
            kbps: 192,
            channels: None,
            rate: None,
            deinterlace: false,
            subtitles: true,
            from: String::new(),
            to: String::new(),
            folder: s.record_folder(),
            address: String::new(),
            send: false,
            more: false,
            jobs: vec![],
            queue: Arc::default(),
        }
    }
    pub fn add(&mut self, files: &[String]) {
        for e in collect(files) {
            if !self.files.iter().any(|f| f.url == e.url) {
                self.files.push(e);
            }
        }
    }
    pub fn busy(&self) -> bool {
        self.jobs.iter().any(|j| matches!(*j.status.lock(), Status::Running | Status::Waiting))
    }

    /// Puts all chosen files into the queue. `Err` says what is wrong.
    fn go(&mut self, ctx: &Context) -> Result<(), String> {
        let pr = &PRESETS[self.preset];
        let time = |s: &str, what: &str| if s.trim().is_empty() { Ok(None) } else { parse_time(s, None).map(Some).ok_or(format!("The {what} is not a time")) };
        let (from, to) = (time(&self.from, "beginning")?, time(&self.to, "end")?);
        if to.is_some_and(|t| t <= from.unwrap_or(0.0)) {
            return Err("The end comes before the beginning".into());
        }
        if self.send && !self.address.contains("://") {
            return Err("Enter an address such as udp://192.168.1.20:1234".into());
        }
        if !self.send {
            std::fs::create_dir_all(&self.folder).map_err(|e| format!("The folder cannot be used: {e}"))?;
        }
        let mut taken: Vec<PathBuf> = self.jobs.iter().map(|j| PathBuf::from(&j.plan.output)).collect();
        for e in std::mem::take(&mut self.files) {
            let name = safe_name(&e.title);
            let (output, format) = if self.send {
                let f = match self.address.split("://").next().unwrap_or("") {
                    "rtmp" | "rtmps" => "flv",
                    "rtsp" => "rtsp",
                    "http" | "https" | "icecast" if pr.video.is_none() => pr.format,
                    _ => "mpegts",
                };
                (self.address.trim().to_string(), f.to_string())
            } else {
                let mut p = free_name(&self.folder, &name, pr.ext);
                let mut n = 2;
                while taken.contains(&p) {
                    p = free_name(&self.folder, &format!("{name} ({n})"), pr.ext);
                    n += 1;
                }
                taken.push(p.clone());
                (p.to_string_lossy().into_owned(), pr.format.to_string())
            };
            let shift = |t: Option<f64>| t.map(|t| t + e.start.unwrap_or(0.0));
            let plan = Plan {
                input: e.url.clone(),
                input_options: e.options.clone(),
                output,
                format,
                video: pr.video.map(|v| match v {
                    None => VideoPlan::Copy,
                    Some(codec) => VideoPlan::Encode { codec, level: self.level, height: self.height, fps: self.fps, deinterlace: self.deinterlace },
                }),
                audio: pr.audio.map(|a| match a {
                    None => AudioPlan::Copy,
                    Some((codec, _)) => AudioPlan::Encode { codec, kbps: self.kbps, channels: self.channels, rate: self.rate },
                }),
                subtitles: self.subtitles,
                from: shift(from).or(e.start),
                to: shift(to).or(e.end),
                live: self.send,
            };
            let j = Arc::new(Job { name: e.display(), plan, progress: Progress::default(), status: Mutex::new(Status::Waiting) });
            self.jobs.insert(0, j.clone());
            self.queue.jobs.lock().push_back(j);
        }
        let mut busy = self.queue.busy.lock();
        if !std::mem::replace(&mut busy, true) {
            let (q, ctx) = (self.queue.clone(), ctx.clone());
            std::thread::Builder::new().name("convert".into()).spawn(move || work(q, ctx)).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn work(q: Arc<Queue>, ctx: Context) {
    loop {
        let j = {
            // Lock both, so that a new job is never missed.
            let mut busy = q.busy.lock();
            match q.jobs.lock().pop_front() {
                Some(j) => j,
                None => {
                    *busy = false;
                    return;
                }
            }
        };
        if j.progress.cancel.load(Relaxed) {
            continue;
        }
        *j.status.lock() = Status::Running;
        ctx.request_repaint();
        log::info!("converting {} to {}", j.plan.input, j.plan.output);
        let r = run(&j.plan, &j.progress);
        if let Err(e) = &r {
            log::warn!("converting {}: {e}", j.plan.input);
        }
        *j.status.lock() = match r {
            Ok(()) => Status::Done,
            Err(e) => Status::Failed(e),
        };
        ctx.request_repaint();
    }
}

impl App {
    pub fn convert_page(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        page_title(ui, "Convert");
        ui.label(text("Turn videos and music into other formats, cut a piece out, or send them over the network.", 13.0, 430.0).color(p.dim));
        ui.add_space(8.0);
        let mut pick = None;
        let mut go = false;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width().min(900.0) - 6.0;
            ui.set_max_width(w);
            let c = &mut self.convert;
            // The files.
            card(ui, |ui| {
                ui.add_space(4.0);
                if c.files.is_empty() {
                    ui.horizontal(|ui| {
                        put_label(ui, "Choose what to convert, or drop it here.", p.dim);
                    });
                }
                let mut gone = None;
                for (i, e) in c.files.iter().enumerate().take(200) {
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
                    put_icon(ui.painter(), r.left_center() + vec2(9.0, 0.0), if e.is_video() { icons::FILM_STRIP } else { icons::MUSIC_NOTES }, 16.0, false, p.dim);
                    put_text(ui.painter(), r.left_center() + vec2(28.0, 0.0), Align2::LEFT_CENTER, &e.display(), 13.0, 500.0, p.text, r.width() - 70.0);
                    let b = Rect::from_center_size(r.right_center() - vec2(14.0, 0.0), Vec2::splat(26.0));
                    let x = ui.interact(b, ui.scope_id().with(("gone", i)), Sense::click());
                    put_icon(ui.painter(), b.center(), icons::X, 13.0, false, if x.hovered() { p.text } else { p.faint });
                    if x.clicked() {
                        gone = Some(i);
                    }
                }
                if let Some(i) = gone {
                    c.files.remove(i);
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if button(ui, icons::PLUS, "Add files", Btn::Normal).clicked() {
                        pick = Some(Pick::ConvertAdd);
                    }
                    if c.files.len() > 1 && button(ui, "", "Remove all", Btn::Quiet).clicked() {
                        c.files.clear();
                    }
                });
                ui.add_space(4.0);
            });
            ui.add_space(8.0);
            // The format.
            caption(ui, "Format");
            let (n, cw) = super::home::columns(w, 200.0, 8.0);
            let known: Vec<usize> = (0..PRESETS.len()).filter(|i| PRESETS[*i].available()).collect();
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for row in known.chunks(n) {
                ui.horizontal(|ui| {
                    for i in row {
                        let (r, resp) = ui.allocate_exact_size(vec2(cw, 62.0), Sense::click());
                        let f = &PRESETS[*i];
                        let on = c.preset == *i;
                        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, f.name));
                        ui.painter().rect_filled(r, 10.0, if on { p.accent.gamma_multiply(0.15) } else if resp.hovered() { p.hover } else { p.surface });
                        ui.painter().rect_stroke(r, 10.0, Stroke::new(if on { 1.5 } else { 1.0 }, if on { p.accent } else { p.line }), StrokeKind::Inside);
                        put_text(ui.painter(), r.left_top() + vec2(12.0, 16.0), Align2::LEFT_CENTER, f.name, 13.5, 620.0, if on { p.accent } else { p.text }, cw - 24.0);
                        let mut job = text::LayoutJob::simple(f.about.into(), FontId::proportional(11.5), p.dim, cw - 24.0);
                        job.wrap.max_rows = 2;
                        let g = ui.painter().layout_job(job);
                        ui.painter().galley(r.left_top() + vec2(12.0, 27.0), g, p.dim);
                        if resp.clicked() {
                            c.preset = *i;
                            if let Some(Some((_, k))) = f.audio {
                                c.kbps = k;
                            }
                        }
                    }
                });
            }
            ui.add_space(4.0);
            // The details.
            let f = &PRESETS[c.preset];
            card(ui, |ui| {
                if let Some(Some(v)) = f.video {
                    if !matches!(v, VCodec::Gif | VCodec::Ffv1) {
                        row(ui, "Quality", "Better looks need more space", |ui| {
                            segmented(ui, &mut c.level, &LEVELS.iter().enumerate().map(|(i, l)| (i, *l)).collect::<Vec<_>>());
                        });
                    }
                    row(ui, "Picture size", "", |ui| {
                        let all = [(None, "As the source"), (Some(2160), "2160p (4K)"), (Some(1440), "1440p"), (Some(1080), "1080p (Full HD)"), (Some(720), "720p (HD)"), (Some(480), "480p"), (Some(360), "360p")];
                        dropdown(ui, all.iter().find(|a| a.0 == c.height).map_or("", |a| a.1), 180.0, |ui| {
                            for (h, l) in all {
                                if ui.add(item("", l).on(c.height == h)).clicked() {
                                    c.height = h;
                                }
                            }
                        });
                    });
                }
                if let Some(Some((a, _))) = f.audio
                    && !a.lossless()
                {
                    row(ui, "Sound quality", "", |ui| {
                        let all = [64, 96, 128, 160, 192, 256, 320, 384, 448, 640];
                        dropdown(ui, &format!("{} kbit/s", c.kbps), 140.0, |ui| {
                            for k in all {
                                if (k <= 320 || a == ACodec::Ac3) && ui.add(item("", &format!("{k} kbit/s")).on(c.kbps == k)).clicked() {
                                    c.kbps = k;
                                }
                            }
                        });
                    });
                }
                row(ui, "Only a part", "From and to, such as 1:30 and 2:45. Empty for all of it", |ui| {
                    ui.add(field(&mut c.to).hint_text("End").desired_width(74.0));
                    ui.add(field(&mut c.from).hint_text("Start").desired_width(74.0));
                });
                if c.more {
                    if f.video.flatten().is_some() {
                        row(ui, "Pictures per second", "", |ui| {
                            let all = [(None, "As the source"), (Some(60.0), "60"), (Some(50.0), "50"), (Some(30.0), "30"), (Some(25.0), "25"), (Some(24.0), "24"), (Some(15.0), "15")];
                            dropdown(ui, all.iter().find(|a| a.0 == c.fps).map_or("", |a| a.1), 150.0, |ui| {
                                for (h, l) in all {
                                    if ui.add(item("", l).on(c.fps == h)).clicked() {
                                        c.fps = h;
                                    }
                                }
                            });
                        });
                        row(ui, "Deinterlace", "Always; interlaced sources are noticed by themselves", |ui| {
                            toggle(ui, &mut c.deinterlace);
                        });
                    }
                    if f.audio.flatten().is_some() {
                        row(ui, "Channels", "", |ui| {
                            segmented(ui, &mut c.channels, &[(None, "As the source"), (Some(2), "Stereo"), (Some(1), "Mono")]);
                        });
                        row(ui, "Sample rate", "", |ui| {
                            let all = [(None, "As the source"), (Some(44100), "44.1 kHz"), (Some(48000), "48 kHz"), (Some(96000), "96 kHz")];
                            dropdown(ui, all.iter().find(|a| a.0 == c.rate).map_or("", |a| a.1), 150.0, |ui| {
                                for (h, l) in all {
                                    if ui.add(item("", l).on(c.rate == h)).clicked() {
                                        c.rate = h;
                                    }
                                }
                            });
                        });
                    }
                    row(ui, "Keep subtitles", "If the format can hold them", |ui| {
                        toggle(ui, &mut c.subtitles);
                    });
                    row(ui, "Send over the network instead", "To another player, a television or a server", |ui| {
                        toggle(ui, &mut c.send);
                    });
                }
                row(ui, if c.send { "Address" } else { "Save in" }, &if c.send { "udp://192.168.1.20:1234, srt://host:port, rtmp://server/app/key".to_string() } else { c.folder.to_string_lossy().into_owned() }, |ui| {
                    if c.send {
                        ui.add(field(&mut c.address).hint_text("udp://…").desired_width(230.0));
                    } else if button(ui, icons::FOLDER_OPEN, "Change", Btn::Normal).clicked() {
                        pick = Some(Pick::ConvertTo);
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let n = c.files.len();
                let l = if c.send { "Send".to_string() } else if n > 1 { format!("Convert {n} files") } else { "Convert".into() };
                if button_opt(ui, icons::EXPORT, &l, Btn::Primary, n > 0).clicked() {
                    go = true;
                }
                if button(ui, "", if c.more { "Fewer options" } else { "More options" }, Btn::Quiet).clicked() {
                    c.more = !c.more;
                }
            });
            // What is being done.
            if !c.jobs.is_empty() {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.label(text("Jobs", 16.0, 650.0).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let over = |j: &Arc<Job>| !matches!(*j.status.lock(), Status::Running | Status::Waiting);
                        if c.jobs.iter().any(over) && button(ui, icons::BROOM, "Clear finished", Btn::Quiet).clicked() {
                            c.jobs.retain(|j| !over(j));
                        }
                    });
                });
                let mut show = None;
                let mut drop = None;
                for (i, j) in c.jobs.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(vec2(w, 58.0), Sense::hover());
                    ui.painter().rect_filled(r, 10.0, p.surface);
                    ui.painter().rect_stroke(r, 10.0, Stroke::new(1.0, p.line), StrokeKind::Inside);
                    let st = j.status.lock().clone();
                    let out = if j.plan.live { j.plan.output.clone() } else { std::path::Path::new(&j.plan.output).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() };
                    put_text(ui.painter(), r.left_top() + vec2(14.0, 17.0), Align2::LEFT_CENTER, &format!("{}  →  {out}", j.name), 13.0, 560.0, p.text, w - 120.0);
                    let (l, col) = match &st {
                        Status::Waiting => ("Waiting".to_string(), p.faint),
                        Status::Running => {
                            let mut s = j.progress.share().map(|v| format!("{:.0} %  ·  ", v * 100.0)).unwrap_or_default();
                            s += &format!("{:.1}× speed  ·  {}", j.progress.speed(), bytes(j.progress.bytes.load(Relaxed)));
                            if let Some(t) = j.progress.left() {
                                s += &format!("  ·  {} left", clock(t));
                            }
                            let e = j.progress.encoder.lock().clone();
                            (if e.is_empty() { s } else { format!("{s}  ·  {e}") }, p.dim)
                        }
                        Status::Done => (format!("Done  ·  {}", std::fs::metadata(&j.plan.output).map(|m| bytes(m.len())).unwrap_or_default()), GOOD),
                        Status::Failed(e) if e == "cancelled" => ("Stopped".into(), p.faint),
                        Status::Failed(e) => (format!("Failed: {e}"), DANGER),
                    };
                    put_text(ui.painter(), r.left_top() + vec2(14.0, 35.0), Align2::LEFT_CENTER, &l, 12.0, 460.0, col, w - 120.0);
                    if st == Status::Running {
                        let b = Rect::from_min_size(r.left_bottom() + vec2(14.0, -9.0), vec2(w - 28.0, 3.0));
                        ui.painter().rect_filled(b, 1.5, p.hover);
                        ui.painter().rect_filled(Rect::from_min_size(b.min, vec2(b.width() * j.progress.share().unwrap_or(0.0), 3.0)), 1.5, p.accent);
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                    }
                    let b = Rect::from_center_size(r.right_center() - vec2(26.0, 6.0), Vec2::splat(32.0));
                    let resp = ui.interact(b, ui.scope_id().with(("job", Arc::as_ptr(j))), Sense::click());
                    let icon = match st {
                        Status::Done if !j.plan.live => icons::FOLDER_OPEN,
                        _ => icons::X,
                    };
                    put_icon(ui.painter(), b.center(), icon, 17.0, false, if resp.hovered() { p.text } else { p.faint });
                    if resp.clicked() {
                        match st {
                            Status::Running | Status::Waiting => {
                                j.progress.cancel();
                                if st == Status::Waiting {
                                    *j.status.lock() = Status::Failed("cancelled".into());
                                }
                            }
                            Status::Done if !j.plan.live => show = Some(PathBuf::from(&j.plan.output)),
                            _ => drop = Some(i),
                        }
                    }
                }
                if let Some(i) = drop {
                    c.jobs.remove(i);
                }
                if let Some(s) = show {
                    super::system::show_in_folder(&s);
                }
            }
            ui.add_space(30.0);
        });
        if go {
            let ctx = ui.ctx().clone();
            if let Err(e) = self.convert.go(&ctx) {
                self.complain(e);
            }
        }
        if let Some(p) = pick {
            self.pick(p);
        }
    }
}

fn put_label(ui: &mut Ui, s: &str, c: Color32) {
    ui.label(text(s, 13.0, 450.0).color(c));
}
