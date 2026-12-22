//! Keeps recent log messages for the messages window and prints them to the terminal.

use log::{Level, LevelFilter, Metadata, Record};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct Line {
    /// Seconds since the program started.
    pub at: f64,
    pub level: Level,
    pub from: String,
    pub text: String,
}

struct Logger {
    start: Instant,
    lines: Mutex<VecDeque<Line>>,
    /// Level printed to the terminal.
    print: LevelFilter,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();
const KEEP: usize = 2000;

/// Sets up logging; `print` is what also goes to the terminal.
pub fn init(print: LevelFilter) {
    let l = LOGGER.get_or_init(|| Logger { start: Instant::now(), lines: Mutex::default(), print });
    if log::set_logger(l).is_ok() {
        log::set_max_level(print.max(LevelFilter::Debug));
    }
}

/// A copy of the messages kept so far, oldest first.
pub fn lines() -> Vec<Line> {
    LOGGER.get().map(|l| l.lines.lock().iter().cloned().collect()).unwrap_or_default()
}
pub fn clear() {
    if let Some(l) = LOGGER.get() {
        l.lines.lock().clear();
    }
}

impl log::Log for Logger {
    fn enabled(&self, m: &Metadata) -> bool {
        // Libraries are only of interest when something goes wrong.
        m.target().starts_with("vlcr") || m.target().starts_with("ffmpeg") || m.level() <= Level::Warn
    }
    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = Line {
            at: self.start.elapsed().as_secs_f64(),
            level: r.level(),
            from: r.target().trim_start_matches("vlcr::").to_string(),
            text: r.args().to_string(),
        };
        if r.level() <= self.print {
            eprintln!("[{:8.3}] {:5} {}: {}", line.at, line.level, line.from, line.text);
        }
        let mut l = self.lines.lock();
        if l.len() >= KEEP {
            l.pop_front();
        }
        l.push_back(line);
    }
    fn flush(&self) {}
}
