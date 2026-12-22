//! What was played, how far, and the places the user marked.

use crate::settings::{load_json, save_json};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Played {
    pub url: String,
    pub title: String,
    pub artist: String,
    pub position: f64,
    pub duration: Option<f64>,
    pub video: bool,
    /// Seconds since 1970.
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bookmark {
    pub time: f64,
    pub name: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// Newest first.
    pub items: Vec<Played>,
    pub bookmarks: BTreeMap<String, Vec<Bookmark>>,
    /// Network addresses, newest first.
    pub streams: Vec<String>,
    pub last_folder: Option<PathBuf>,
    /// Size of the window when it was closed.
    pub window: Option<[f32; 2]>,
    pub maximized: bool,
    #[serde(skip)]
    pub dirty: bool,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Played {
    /// Share of the media already seen.
    pub fn progress(&self) -> f32 {
        self.duration.filter(|d| *d > 0.0).map_or(0.0, |d| (self.position / d).clamp(0.0, 1.0) as f32)
    }
    /// Where to go on, unless it had barely begun or was as good as over.
    pub fn resume_at(&self) -> Option<f64> {
        let d = self.duration?;
        (d >= 60.0 && self.position > 10.0 && self.position < d * 0.95 && d - self.position > 8.0).then_some(self.position)
    }
}

impl History {
    pub fn load() -> History {
        load_json("history.json")
    }
    pub fn save(&mut self) {
        if std::mem::take(&mut self.dirty) {
            save_json("history.json", self);
        }
    }
    pub fn get(&self, url: &str) -> Option<&Played> {
        self.items.iter().find(|p| p.url == url)
    }
    pub fn note(&mut self, p: Played) {
        self.items.retain(|x| x.url != p.url);
        self.items.insert(0, p);
        self.items.truncate(400);
        self.dirty = true;
    }
    pub fn forget(&mut self, url: &str) {
        self.items.retain(|x| x.url != url);
        self.dirty = true;
    }
    pub fn note_stream(&mut self, url: &str) {
        self.streams.retain(|s| s != url);
        self.streams.insert(0, url.to_string());
        self.streams.truncate(40);
        self.dirty = true;
    }
    pub fn marks(&self, url: &str) -> &[Bookmark] {
        self.bookmarks.get(url).map_or(&[], |v| v)
    }
    pub fn add_mark(&mut self, url: &str, time: f64, name: String) {
        let v = self.bookmarks.entry(url.to_string()).or_default();
        v.push(Bookmark { time, name });
        v.sort_by(|a, b| a.time.total_cmp(&b.time));
        self.dirty = true;
    }
    pub fn remove_mark(&mut self, url: &str, i: usize) {
        if let Some(v) = self.bookmarks.get_mut(url) {
            if i < v.len() {
                v.remove(i);
            }
            if v.is_empty() {
                self.bookmarks.remove(url);
            }
            self.dirty = true;
        }
    }
}

/// "just now", "3 hours ago", "yesterday" and so on.
pub fn ago(at: u64) -> String {
    let s = now().saturating_sub(at);
    let n = |v: u64, w: &str| format!("{v} {w}{} ago", if v == 1 { "" } else { "s" });
    match s {
        0..=59 => "just now".into(),
        60..=3599 => n(s / 60, "minute"),
        3600..=86399 => n(s / 3600, "hour"),
        86400..=172799 => "yesterday".into(),
        172800..=2591999 => n(s / 86400, "day"),
        2592000..=31535999 => n(s / 2592000, "month"),
        _ => n(s / 31536000, "year"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_makes_sense() {
        let p = |position, d| Played { position, duration: Some(d), ..Default::default() }.resume_at();
        assert_eq!(p(300.0, 3600.0), Some(300.0));
        assert_eq!(p(4.0, 3600.0), None, "barely begun");
        assert_eq!(p(3590.0, 3600.0), None, "only credits left");
        assert_eq!(p(20.0, 40.0), None, "too short to bother");
    }

    #[test]
    fn newest_first_without_doubles() {
        let mut h = History::default();
        for u in ["a", "b", "a"] {
            h.note(Played { url: u.into(), ..Default::default() });
        }
        assert_eq!(h.items.iter().map(|p| p.url.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        h.add_mark("a", 20.0, "later".into());
        h.add_mark("a", 10.0, "earlier".into());
        assert_eq!(h.marks("a")[0].name, "earlier");
        h.remove_mark("a", 0);
        h.remove_mark("a", 0);
        assert!(h.bookmarks.is_empty());
    }
}
