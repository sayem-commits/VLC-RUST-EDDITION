//! Subtitles from OpenSubtitles.com, and whether there is a newer version of this program.

use crate::ff;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: u64,
    pub release: String,
    pub title: String,
    pub lang: String,
    pub downloads: u64,
    pub sdh: bool,
    /// Made for exactly this file.
    pub exact: bool,
}

fn server() -> String {
    // Tests use one of their own.
    std::env::var("VLC_RUST_OPENSUBTITLES").unwrap_or_else(|_| "https://api.opensubtitles.com".into())
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~,".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn ask(key: &str, path: &str, body: Option<&str>) -> Result<Value, String> {
    let mut o = vec![
        ("user_agent".to_string(), format!("VLC-Rust v{}", env!("CARGO_PKG_VERSION"))),
        ("headers".to_string(), format!("Api-Key: {}\r\nAccept: application/json\r\n{}", key.trim(), if body.is_some() { "Content-Type: application/json\r\n" } else { "" })),
    ];
    if let Some(b) = body {
        o.push(("method".into(), "POST".into()));
        o.push(("post_data".into(), b.bytes().map(|b| format!("{b:02x}")).collect()));
    }
    let d = ff::fetch(&format!("{}{path}", server()), &o, 8 << 20, Duration::from_secs(20)).map_err(|e| {
        let s = e.to_string();
        match s.to_lowercase() {
            l if l.contains("401") || l.contains("403") => "The key was refused. Check it in the settings.".to_string(),
            l if l.contains("protocol not found") => "This FFmpeg build cannot open secure connections.".into(),
            l if l.contains("4xx") || l.contains("400") => "The server refused the request. The daily limit may be used up.".into(),
            _ => format!("The server cannot be reached: {s}"),
        }
    })?;
    serde_json::from_slice(&d).map_err(|_| "The server sent something unexpected.".into())
}

/// The fingerprint OpenSubtitles knows files by: their size plus their first and last 64 KB.
pub fn hash(p: &Path) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let n = f.metadata().ok()?.len();
    if n < 131072 {
        return None;
    }
    let mut h = n;
    let mut b = [0u8; 65536];
    for at in [0, n - 65536] {
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut b).ok()?;
        h = b.chunks_exact(8).fold(h, |h, c| h.wrapping_add(u64::from_le_bytes(c.try_into().unwrap())));
    }
    Some(format!("{h:016x}"))
}

pub fn search(key: &str, query: &str, langs: &str, file: Option<&Path>) -> Result<Vec<Found>, String> {
    // The server wants its parameters sorted and in lower case.
    let mut l: Vec<String> = langs.to_lowercase().split([',', ' ']).filter(|s| !s.is_empty()).map(str::to_string).collect();
    l.sort();
    let mut q = String::new();
    if !l.is_empty() {
        q += &format!("languages={}&", l.join(","));
    }
    if let Some(h) = file.and_then(hash) {
        q += &format!("moviehash={h}&");
    }
    q += &format!("query={}", encode(&query.trim().to_lowercase()));
    let v = ask(key, &format!("/api/v1/subtitles?{q}"), None)?;
    Ok(read_list(&v))
}

fn read_list(v: &Value) -> Vec<Found> {
    let mut out: Vec<Found> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let a = &d["attributes"];
            Some(Found {
                id: a["files"][0]["file_id"].as_u64()?,
                release: a["release"].as_str().or(a["files"][0]["file_name"].as_str()).unwrap_or("?").to_string(),
                title: a["feature_details"]["movie_name"].as_str().or(a["feature_details"]["title"].as_str()).unwrap_or("").to_string(),
                lang: a["language"].as_str().unwrap_or("").to_string(),
                downloads: a["download_count"].as_u64().unwrap_or(0),
                sdh: a["hearing_impaired"].as_bool().unwrap_or(false),
                exact: a["moviehash_match"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    out.sort_by_key(|f| (!f.exact, std::cmp::Reverse(f.downloads)));
    out
}

/// Saves a subtitle next to the video, or in the cache if that is not possible.
pub fn download(key: &str, id: u64, near: Option<&Path>, lang: &str) -> Result<PathBuf, String> {
    let v = ask(key, "/api/v1/download", Some(&format!("{{\"file_id\":{id},\"sub_format\":\"srt\"}}")))?;
    let link = v["link"].as_str().ok_or_else(|| v["message"].as_str().unwrap_or("The server gave no file.").to_string())?;
    let d = ff::fetch(link, &[], 16 << 20, Duration::from_secs(30)).map_err(|e| e.to_string())?;
    let lang = crate::app::safe_name(lang);
    if let Some(p) = near.filter(|p| p.parent().is_some()) {
        let stem = p.file_stem().unwrap_or_default().to_string_lossy();
        let f = crate::app::free_name(p.parent().unwrap(), &format!("{stem}.{lang}"), "srt");
        if std::fs::write(&f, &d).is_ok() {
            return Ok(f);
        }
    }
    let f = crate::settings::cache_dir().join("subtitles").join(format!("{id}.{lang}.srt"));
    crate::settings::write_atomic(&f, &d).map_err(|e| e.to_string())?;
    Ok(f)
}

/// Numbers of a version like "v1.12.3".
fn version(s: &str) -> Option<Vec<u32>> {
    s.trim().trim_start_matches(['v', 'V']).split(['-', '+']).next()?.split('.').map(|p| p.parse().ok()).collect()
}

/// The version that can be downloaded, if it is newer than this one.
pub fn newer_version() -> Result<Option<String>, String> {
    let at = std::env::var("VLC_RUST_RELEASES").unwrap_or_else(|_| format!("{}/releases/latest", env!("CARGO_PKG_REPOSITORY").replace("https://github.com/", "https://api.github.com/repos/")));
    let o = [("user_agent".to_string(), format!("VLC-Rust v{}", env!("CARGO_PKG_VERSION")))];
    let d = match ff::fetch(&at, &o, 4 << 20, Duration::from_secs(15)) {
        Ok(d) => d,
        // Nothing has been released yet.
        Err(e) if e.to_string().contains("404") => return Ok(None),
        Err(e) => return Err(format!("The server cannot be reached: {e}")),
    };
    let v: Value = serde_json::from_slice(&d).map_err(|_| "The server sent something unexpected.")?;
    let there = v["tag_name"].as_str().and_then(|t| version(t).map(|n| (n, t.trim_start_matches(['v', 'V']).to_string()))).ok_or("The server sent something unexpected.")?;
    Ok((Some(there.0) > version(env!("CARGO_PKG_VERSION"))).then_some(there.1))
}

/// "Some.Film.2019.1080p.BluRay.x264-GRP" becomes "Some Film 2019".
pub fn clean_title(s: &str) -> String {
    let s = s.replace(['.', '_'], " ");
    let mut out: Vec<&str> = vec![];
    for w in s.split_whitespace() {
        let l = w.trim_matches(['[', ']', '(', ')', '-']).to_lowercase();
        let year = l.len() == 4 && l.parse::<u32>().is_ok_and(|y| (1900..2100).contains(&y));
        let episode = l.len() >= 6 && l.starts_with('s') && l.contains('e') && l[1..].chars().all(|c| c.is_ascii_digit() || c == 'e');
        let junk = ["1080p", "720p", "480p", "2160p", "4k", "uhd", "bluray", "brrip", "bdrip", "webrip", "web-dl", "web", "hdtv", "dvdrip", "x264", "x265", "h264", "h265", "hevc", "hdr", "remux", "proper", "repack", "aac", "dts"].contains(&l.as_str());
        if junk && !out.is_empty() {
            break;
        }
        if (year || episode) && !out.is_empty() {
            out.push(w.trim_matches(['[', ']', '(', ')']));
            break;
        }
        if !w.starts_with('[') {
            out.push(w);
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(clean_title("Some.Film.2019.1080p.BluRay.x264-GRP"), "Some Film 2019");
        assert_eq!(clean_title("The Show S02E05 The Name 720p"), "The Show S02E05");
        assert_eq!(clean_title("[Group] A Film - 1080p"), "A Film -");
        assert_eq!(clean_title("2012"), "2012");
        assert_eq!(clean_title("holiday"), "holiday");
    }

    #[test]
    fn answers() {
        let v = serde_json::json!({"data": [
            {"attributes": {"language": "en", "download_count": 10, "release": "A", "files": [{"file_id": 1}], "feature_details": {"movie_name": "2019 - F"}}},
            {"attributes": {"language": "en", "download_count": 2, "release": "B", "moviehash_match": true, "files": [{"file_id": 2}], "feature_details": {}}},
            {"attributes": {"language": "en", "files": []}}
        ]});
        let l = read_list(&v);
        assert_eq!(l.iter().map(|f| f.id).collect::<Vec<_>>(), [2, 1]);
        assert_eq!(l[1].title, "2019 - F");
    }
}
