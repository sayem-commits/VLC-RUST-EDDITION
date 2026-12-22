#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use std::path::Path;
use vlcr::app::history::History;
use vlcr::app::{App, MIN_SIZE, actions::Action, system};
use vlcr::settings::{Repeat, Settings};
use vlcr::{instance, logging};

const HELP: &str = "\
Usage: vlc-rust [options] [files, folders or addresses]

  -f, --fullscreen         start in full screen
      --enqueue            add to the queue of the window that is open
      --start-time SEC     begin at this second
      --rate X             playback speed
      --volume PERCENT     volume, 100 is normal
      --sub-file FILE      load these subtitles
      --audio-device ID    play through this device
  -L, --loop               repeat the queue
  -R, --repeat             repeat the current item
  -Z, --random             play in random order
      --play-and-exit      quit when the queue has been played
      --new-window         do not use a window that is already open
      --software           decode without the graphics card
  -v, --verbose            print messages; twice for more
      --version            print the version
  -h, --help               print this text
";

#[derive(Default)]
struct Args {
    files: Vec<String>,
    fullscreen: bool,
    enqueue: bool,
    start: Option<f64>,
    rate: Option<f64>,
    volume: Option<f32>,
    subs: Option<String>,
    device: Option<String>,
    repeat: Option<Repeat>,
    random: bool,
    quit: bool,
    new_window: bool,
    software: bool,
    verbose: u8,
}

/// `Ok(None)` when there is nothing left to do.
fn read_args(list: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut it = list;
    let mut only_files = false;
    while let Some(s) = it.next() {
        if only_files || !s.starts_with('-') || s == "-" {
            // The window that opens it may have another working folder.
            let p = Path::new(&s);
            a.files.push(if !s.contains("://") && p.exists() { std::path::absolute(p).map(|p| p.to_string_lossy().into_owned()).unwrap_or(s) } else { s });
            continue;
        }
        let (k, v) = s.split_once('=').map_or((s.clone(), None), |(k, v)| (k.to_string(), Some(v.to_string())));
        let mut value = || v.clone().or_else(|| it.next()).ok_or(format!("{k} needs a value"));
        let number = |v: String| v.trim_end_matches('%').parse::<f64>().map_err(|_| format!("{v} is not a number"));
        match k.as_str() {
            "-f" | "--fullscreen" => a.fullscreen = true,
            "--enqueue" | "--playlist-enqueue" => a.enqueue = true,
            "--start-time" => a.start = Some(number(value()?)?),
            "--rate" => a.rate = Some(number(value()?)?),
            "--volume" => a.volume = Some(number(value()?)? as f32 / 100.0),
            "--sub-file" => a.subs = Some(value()?),
            "--audio-device" => a.device = Some(value()?),
            "-L" | "--loop" => a.repeat = Some(Repeat::All),
            "-R" | "--repeat" => a.repeat = Some(Repeat::One),
            "-Z" | "--random" => a.random = true,
            "--play-and-exit" => a.quit = true,
            "--new-window" | "--no-one-instance" => a.new_window = true,
            "--software" => a.software = true,
            "-v" | "--verbose" => a.verbose += 1,
            "-vv" => a.verbose += 2,
            "--" => only_files = true,
            "--version" => {
                println!("{}", vlcr::versions());
                return Ok(None);
            }
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            _ => return Err(format!("unknown option {k}; see --help")),
        }
    }
    Ok(Some(a))
}

struct Shell(App);

impl eframe::App for Shell {
    fn logic(&mut self, _: &egui::Context, _: &mut eframe::Frame) {
        self.0.logic();
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.0.frame(ui);
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.0.shutdown();
        self.0.player.stop();
        self.0.screen.lock().destroy();
    }
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }
    fn persist_egui_memory(&self) -> bool {
        false
    }
}

fn main() {
    system::use_console();
    let a = match read_args(std::env::args().skip(1)) {
        Ok(Some(a)) => a,
        Ok(None) => return,
        Err(e) => {
            eprintln!("vlc-rust: {e}");
            std::process::exit(2);
        }
    };
    logging::init(match a.verbose {
        0 => log::LevelFilter::Error,
        1 => log::LevelFilter::Info,
        _ => log::LevelFilter::Debug,
    });
    let mut set = Settings::load();
    if set.single_instance && !a.new_window {
        let mut files = a.files.clone();
        if a.enqueue && !files.is_empty() {
            files.insert(0, "--enqueue".into());
        }
        if instance::hand_over(&files) {
            return;
        }
    }
    log::info!("{}", vlcr::versions());
    if let Some(r) = a.repeat {
        set.repeat = r;
    }
    if let Some(v) = a.volume {
        set.volume = v.clamp(0.0, set.max_volume);
        set.muted = false;
    }
    set.shuffle |= a.random;
    set.quit_at_end |= a.quit;
    set.hw_decoding &= !a.software;
    if a.device.is_some() {
        set.audio_device = a.device.clone();
    }
    let history = History::load();
    let icon = vlcr::app::icon(256);
    let mut view = egui::ViewportBuilder::default()
        .with_title("VLC Rust Edition")
        .with_app_id("vlc-rust")
        .with_icon(egui::IconData { rgba: icon, width: 256, height: 256 })
        .with_inner_size(history.window.unwrap_or([1120.0, 680.0]))
        .with_min_inner_size(MIN_SIZE)
        .with_maximized(history.maximized)
        .with_fullscreen(a.fullscreen)
        .with_drag_and_drop(true);
    if cfg!(target_os = "macos") && !set.system_title_bar {
        // Keeps the three round buttons, over our own content.
        view = view.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false);
    } else {
        view = view.with_decorations(set.system_title_bar);
    }
    let mut options = eframe::NativeOptions { viewport: view, ..Default::default() };
    options.glow_options.vsync = set.vsync;
    options.centered = true;
    let r = eframe::run_native(
        "vlc-rust",
        options,
        Box::new(move |cc| {
            let gl = cc.gl.clone().ok_or("no OpenGL")?;
            let mut app = App::new(&cc.egui_ctx, gl, set, history);
            if app.set.single_instance {
                let c = cc.egui_ctx.clone();
                app.others = instance::listen(move || c.request_repaint());
            }
            if let Some(r) = a.rate {
                app.set_speed(r);
                app.osd = None;
            }
            app.first_subtitles = a.subs.clone();
            if !a.files.is_empty() {
                app.open(&a.files);
                if let (Some(t), Some(id)) = (a.start, app.list.current) {
                    app.play_at(id, Some(t));
                }
            }
            if a.fullscreen && a.files.is_empty() {
                app.act(Action::Home);
            }
            Ok(Box::new(Shell(app)))
        }),
    );
    instance::forget();
    if let Err(e) = r {
        system::alert(&format!("The window cannot be opened: {e}\n\nThe pictures are drawn with OpenGL. A new driver for the graphics card often helps."));
        std::process::exit(1);
    }
}
