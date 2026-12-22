//! What a file or stream contains.

use crate::ff::{self, Input, sys};
use std::sync::Arc;
use sys::AVMediaType as MT;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Video,
    Audio,
    Subtitle,
}

#[derive(Clone, Debug, Default)]
pub struct StreamInfo {
    pub index: usize,
    pub kind: Option<Kind>,
    pub codec: String,
    pub codec_long: String,
    pub profile: String,
    pub lang: String,
    pub title: String,
    pub default: bool,
    pub forced: bool,
    pub sdh: bool,
    pub commentary: bool,
    pub bitrate: i64,
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub sar: f64,
    pub pix_fmt: String,
    /// Clockwise rotation needed for upright display, in degrees.
    pub rotation: i32,
    pub hdr: &'static str,
    pub color: String,
    pub rate: i32,
    pub channels: usize,
    pub layout: String,
    pub bits: i32,
    pub metadata: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Chapter {
    pub start: f64,
    pub end: f64,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub id: i32,
    pub name: String,
    pub streams: Vec<usize>,
}

#[derive(Clone, Default)]
pub struct MediaInfo {
    pub url: String,
    pub title: String,
    pub format: String,
    pub format_long: String,
    pub duration: Option<f64>,
    /// Container time that counts as zero.
    pub start: f64,
    pub size: Option<u64>,
    pub bitrate: i64,
    pub seekable: bool,
    pub network: bool,
    pub is_image: bool,
    pub streams: Vec<StreamInfo>,
    pub chapters: Vec<Chapter>,
    pub programs: Vec<Program>,
    pub metadata: Vec<(String, String)>,
    /// Cover art as an encoded image.
    pub cover: Option<Arc<Vec<u8>>>,
    /// Fonts shipped with the file for its subtitles.
    pub fonts: Vec<Arc<Vec<u8>>>,
    /// What else is on the same DVD, and which of it this is.
    pub titles: Vec<super::dvd::Title>,
    pub on_title: u32,
}

impl MediaInfo {
    pub fn of(&self, k: Kind) -> impl Iterator<Item = &StreamInfo> {
        self.streams.iter().filter(move |s| s.kind == Some(k))
    }
    pub fn has_video(&self) -> bool {
        self.of(Kind::Video).next().is_some()
    }
    pub fn has_audio(&self) -> bool {
        self.of(Kind::Audio).next().is_some()
    }
    pub fn stream(&self, i: usize) -> Option<&StreamInfo> {
        self.streams.iter().find(|s| s.index == i)
    }
    pub fn tag(&self, key: &str) -> Option<&str> {
        let find = |m: &'_ [(String, String)]| m.iter().position(|(k, _)| k.eq_ignore_ascii_case(key));
        if let Some(i) = find(&self.metadata) {
            return Some(self.metadata[i].1.trim()).filter(|v| !v.is_empty());
        }
        // Ogg and Opus keep their tags on the stream.
        self.streams.iter().find_map(|s| find(&s.metadata).map(|i| s.metadata[i].1.trim())).filter(|v| !v.is_empty())
    }
    pub fn chapter_at(&self, t: f64) -> Option<usize> {
        self.chapters.iter().rposition(|c| c.start <= t + 0.001)
    }

    pub fn read(input: &Input, url: &str) -> MediaInfo {
        let raw = input.raw();
        let format = input.format_name();
        let start = input.start_time();
        let mut m = MediaInfo {
            url: url.to_string(),
            format_long: input.format_long_name(),
            duration: input.duration(),
            start,
            bitrate: raw.bit_rate,
            seekable: input.is_seekable(),
            network: is_network(url),
            metadata: input.metadata(),
            size: unsafe { raw.pb.as_ref().map(|_| sys::avio_size(raw.pb)).filter(|s| *s > 0).map(|s| s as u64) },
            ..Default::default()
        };
        for (i, st) in input.streams().iter().map(|s| unsafe { &**s }).enumerate() {
            let par = unsafe { &*st.codecpar };
            let metadata = ff::dict_items(st.metadata);
            let tag = |k: &str| metadata.iter().find(|(x, _)| x.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone()).unwrap_or_default();
            if st.disposition & sys::AV_DISPOSITION_ATTACHED_PIC != 0 {
                let p = &st.attached_pic;
                if m.cover.is_none() && !p.data.is_null() && p.size > 0 {
                    m.cover = Some(Arc::new(unsafe { std::slice::from_raw_parts(p.data, p.size as usize) }.to_vec()));
                }
                continue;
            }
            let kind = match par.codec_type {
                MT::AVMEDIA_TYPE_VIDEO => Kind::Video,
                MT::AVMEDIA_TYPE_AUDIO => Kind::Audio,
                MT::AVMEDIA_TYPE_SUBTITLE => Kind::Subtitle,
                MT::AVMEDIA_TYPE_ATTACHMENT => {
                    let name = tag("filename").to_lowercase();
                    let mime = tag("mimetype").to_lowercase();
                    let is_font = mime.contains("font") || [".ttf", ".otf", ".ttc"].iter().any(|e| name.ends_with(e));
                    if is_font && !par.extradata.is_null() && par.extradata_size > 0 {
                        let b = unsafe { std::slice::from_raw_parts(par.extradata, par.extradata_size as usize) };
                        m.fonts.push(Arc::new(b.to_vec()));
                    }
                    continue;
                }
                _ => continue,
            };
            let (codec, codec_long) = ff::codec_names(par.codec_id);
            let d = |f: i32| st.disposition & f != 0;
            let mut s = StreamInfo {
                index: i,
                kind: Some(kind),
                codec,
                codec_long,
                profile: ff::cstr(unsafe { sys::avcodec_profile_name(par.codec_id, par.profile) }),
                lang: tag("language"),
                title: tag("title"),
                default: d(sys::AV_DISPOSITION_DEFAULT),
                forced: d(sys::AV_DISPOSITION_FORCED),
                sdh: d(sys::AV_DISPOSITION_HEARING_IMPAIRED),
                commentary: d(sys::AV_DISPOSITION_COMMENT),
                bitrate: if par.bit_rate > 0 { par.bit_rate } else { tag("BPS").parse().unwrap_or(0) },
                metadata,
                ..Default::default()
            };
            match kind {
                Kind::Video => {
                    s.width = par.width;
                    s.height = par.height;
                    let r = unsafe { sys::av_guess_frame_rate(input.as_ptr(), input.streams()[i], std::ptr::null_mut()) };
                    s.fps = ff::q2d(r);
                    let sar = unsafe { sys::av_guess_sample_aspect_ratio(input.as_ptr(), input.streams()[i], std::ptr::null_mut()) };
                    s.sar = if sar.num > 0 && sar.den > 0 { ff::q2d(sar) } else { 1.0 };
                    s.pix_fmt = ff::pix_fmt_name(ff::pix_fmt_from(par.format));
                    s.rotation = rotation(par);
                    s.hdr = hdr_kind(par);
                    s.bits = ff::pix_desc(ff::pix_fmt_from(par.format)).map_or(8, |d| d.comp[0].depth);
                    s.color = unsafe { ff::cstr(sys::av_color_space_name(par.color_space)) };
                }
                Kind::Audio => {
                    s.rate = par.sample_rate;
                    s.channels = par.ch_layout.nb_channels.max(0) as usize;
                    s.layout = ff::Layout::describe(&par.ch_layout);
                    s.bits = par.bits_per_raw_sample.max(par.bits_per_coded_sample);
                }
                Kind::Subtitle => {
                    s.width = par.width;
                    s.height = par.height;
                }
            }
            m.streams.push(s);
        }
        // The clock of a DVD starts with its first picture.
        let marks = input.dvd.as_ref().map_or(&[][..], |d| &d.chapters);
        for (n, c) in marks.iter().enumerate() {
            m.chapters.push(Chapter { start: *c, end: marks.get(n + 1).copied().unwrap_or(m.duration.unwrap_or(*c)), title: format!("Chapter {}", n + 1) });
        }
        let ch = if raw.chapters.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(raw.chapters, raw.nb_chapters as usize) } };
        for (n, c) in ch.iter().map(|c| unsafe { &**c }).enumerate() {
            let t = ff::dict_items(c.metadata).into_iter().find(|(k, _)| k.eq_ignore_ascii_case("title")).map(|x| x.1);
            m.chapters.push(Chapter {
                start: (c.start as f64 * ff::q2d(c.time_base) - start).max(0.0),
                end: c.end as f64 * ff::q2d(c.time_base) - start,
                title: t.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| format!("Chapter {}", n + 1)),
            });
        }
        m.chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
        let pr = if raw.programs.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(raw.programs, raw.nb_programs as usize) } };
        for p in pr.iter().map(|p| unsafe { &**p }) {
            let meta = ff::dict_items(p.metadata);
            let name = meta.iter().find(|(k, _)| k == "service_name").map(|x| x.1.clone()).unwrap_or_else(|| format!("Program {}", p.id));
            let streams = if p.stream_index.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(p.stream_index, p.nb_stream_indexes as usize) } };
            m.programs.push(Program { id: p.id, name, streams: streams.iter().map(|s| *s as usize).collect() });
        }
        m.is_image = is_image_format(&format) || (format == "image2" || format == "gif" && m.duration.unwrap_or(0.0) < 0.2);
        if m.is_image {
            m.duration = None;
        }
        m.title = m.tag("title").map(str::to_owned).unwrap_or_else(|| name_from_url(url));
        m.format = format;
        m
    }
}

fn is_image_format(f: &str) -> bool {
    f.ends_with("_pipe") || f == "image2"
}

fn rotation(par: &sys::AVCodecParameters) -> i32 {
    unsafe {
        let sd = sys::av_packet_side_data_get(par.coded_side_data, par.nb_coded_side_data, sys::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX);
        if sd.is_null() || (*sd).size < 36 {
            return 0;
        }
        let deg = -sys::av_display_rotation_get((*sd).data as *const i32);
        if deg.is_finite() { ((deg / 90.0).round() as i32 * 90).rem_euclid(360) } else { 0 }
    }
}

fn hdr_kind(par: &sys::AVCodecParameters) -> &'static str {
    let has = |k| !unsafe { sys::av_packet_side_data_get(par.coded_side_data, par.nb_coded_side_data, k) }.is_null();
    match par.color_trc {
        _ if has(sys::AVPacketSideDataType::AV_PKT_DATA_DOVI_CONF) => "Dolby Vision",
        sys::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084 => "HDR10",
        sys::AVColorTransferCharacteristic::AVCOL_TRC_ARIB_STD_B67 => "HLG",
        _ => "",
    }
}

pub fn is_network(url: &str) -> bool {
    match url.split_once("://") {
        Some((s, _)) => s.len() > 1 && !["file", "dvd", "bluray", "cdda", "concat", "capture", "screen"].contains(&s.to_lowercase().as_str()),
        None => false,
    }
}

/// A readable name for a path or address.
pub fn name_from_url(url: &str) -> String {
    let net = is_network(url);
    let local = url.strip_prefix("file://");
    let s = local.unwrap_or(url);
    let s = if net { s.split(['?', '#']).next().unwrap_or(s) } else { s };
    let s = s.trim_end_matches(['/', '\\']);
    let base = s.rsplit(if net { &['/'][..] } else { &['/', '\\'][..] }).next().unwrap_or(s);
    let base = if net || local.is_some() { percent_decode(base) } else { base.to_string() };
    if base.is_empty() || base.contains("://") {
        return url.to_string();
    }
    // The kind of file is of little interest to people.
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && crate::playlist::is_media(std::path::Path::new(&format!("x.{ext}"))) => stem.to_string(),
        _ => base,
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// English name of a language tag as found in media files.
pub fn language_name(code: &str) -> String {
    const NAMES: &[(&str, &str)] = &[
        ("eng en", "English"), ("ben bn", "Bengali"), ("hin hi", "Hindi"), ("urd ur", "Urdu"), ("ara ar", "Arabic"),
        ("fre fra fr", "French"), ("ger deu de", "German"), ("spa es", "Spanish"), ("ita it", "Italian"), ("por pt", "Portuguese"),
        ("rus ru", "Russian"), ("jpn ja", "Japanese"), ("chi zho zh", "Chinese"), ("kor ko", "Korean"), ("tam ta", "Tamil"),
        ("tel te", "Telugu"), ("mal ml", "Malayalam"), ("kan kn", "Kannada"), ("mar mr", "Marathi"), ("guj gu", "Gujarati"),
        ("pan pa", "Punjabi"), ("asm as", "Assamese"), ("ori or", "Odia"), ("nep ne", "Nepali"), ("sin si", "Sinhala"),
        ("tur tr", "Turkish"), ("per fas fa", "Persian"), ("pol pl", "Polish"), ("dut nld nl", "Dutch"), ("swe sv", "Swedish"),
        ("nor no nob nb", "Norwegian"), ("dan da", "Danish"), ("fin fi", "Finnish"), ("cze ces cs", "Czech"), ("slo slk sk", "Slovak"),
        ("hun hu", "Hungarian"), ("rum ron ro", "Romanian"), ("bul bg", "Bulgarian"), ("gre ell el", "Greek"), ("heb he", "Hebrew"),
        ("ukr uk", "Ukrainian"), ("hrv hr", "Croatian"), ("srp sr", "Serbian"), ("slv sl", "Slovenian"), ("est et", "Estonian"),
        ("lav lv", "Latvian"), ("lit lt", "Lithuanian"), ("ind id", "Indonesian"), ("may msa ms", "Malay"), ("tha th", "Thai"),
        ("vie vi", "Vietnamese"), ("fil tl tgl", "Filipino"), ("bur mya my", "Burmese"), ("khm km", "Khmer"), ("lao lo", "Lao"),
        ("cat ca", "Catalan"), ("baq eus eu", "Basque"), ("glg gl", "Galician"), ("ice isl is", "Icelandic"), ("lat la", "Latin"),
        ("geo kat ka", "Georgian"), ("arm hye hy", "Armenian"), ("aze az", "Azerbaijani"), ("kaz kk", "Kazakh"), ("uzb uz", "Uzbek"),
        ("mon mn", "Mongolian"), ("alb sqi sq", "Albanian"), ("mac mkd mk", "Macedonian"), ("afr af", "Afrikaans"), ("swa sw", "Swahili"),
        ("yue", "Cantonese"), ("cmn", "Mandarin"), ("mul", "Multiple languages"), ("zxx", "No speech"),
    ];
    let c = code.to_lowercase();
    let base = c.split(['-', '_']).next().unwrap_or(&c);
    match NAMES.iter().find(|(k, _)| k.split(' ').any(|x| x == base)) {
        Some((_, n)) if base.len() < c.len() => format!("{n} ({})", code[base.len() + 1..].to_uppercase()),
        Some((_, n)) => n.to_string(),
        None if c.is_empty() || c == "und" => String::new(),
        None => code.to_string(),
    }
}

/// Whether `code` is one of the languages in a list such as "ben, eng".
pub fn language_rank(code: &str, prefs: &str) -> Option<usize> {
    let name = language_name(code);
    if name.is_empty() {
        return None;
    }
    let base = |s: &str| language_name(s.split(['-', '_']).next().unwrap_or(s)).to_lowercase();
    let want = base(code);
    prefs.split([',', ';', ' ']).map(str::trim).filter(|p| !p.is_empty()).position(|p| base(p) == want || p.eq_ignore_ascii_case(&want))
}

fn channel_label(s: &StreamInfo) -> String {
    match s.channels {
        1 => "Mono".into(),
        2 => "Stereo".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n} channels"),
    }
}

pub fn codec_label(id: &str) -> String {
    match id {
        "h264" => "H.264", "hevc" => "H.265", "av1" => "AV1", "vp9" => "VP9", "vp8" => "VP8", "mpeg4" => "MPEG-4", "mpeg2video" => "MPEG-2",
        "mpeg1video" => "MPEG-1", "vvc" => "H.266", "wmv3" => "WMV", "vc1" => "VC-1", "prores" => "ProRes", "mjpeg" => "MJPEG", "theora" => "Theora",
        "aac" => "AAC", "ac3" => "Dolby Digital", "eac3" => "Dolby Digital Plus", "truehd" => "Dolby TrueHD", "dts" => "DTS", "flac" => "FLAC",
        "opus" => "Opus", "vorbis" => "Vorbis", "mp3" => "MP3", "alac" => "ALAC", "wmav2" => "WMA", "mp2" => "MP2",
        "subrip" => "SRT", "ass" | "ssa" => "ASS", "webvtt" => "WebVTT", "mov_text" => "Text", "hdmv_pgs_subtitle" => "PGS",
        "dvd_subtitle" => "VobSub", "dvb_subtitle" => "DVB", "dvb_teletext" => "Teletext", "eia_608" => "CC",
        x if x.starts_with("pcm") => "PCM",
        x => return x.to_uppercase(),
    }
    .into()
}

impl StreamInfo {
    /// One-line description for menus.
    pub fn label(&self, number: usize) -> String {
        let mut parts = vec![];
        let lang = language_name(&self.lang);
        if !lang.is_empty() {
            parts.push(lang);
        }
        if !self.title.is_empty() && !parts.iter().any(|p| p.eq_ignore_ascii_case(&self.title)) {
            parts.push(self.title.clone());
        }
        match self.kind {
            Some(Kind::Audio) => parts.push(channel_label(self)),
            Some(Kind::Video) => parts.push(format!("{}×{}", self.width, self.height)),
            _ => {}
        }
        parts.push(codec_label(&self.codec));
        if self.forced && !self.title.to_lowercase().contains("forced") {
            parts.push("Forced".into());
        }
        if self.sdh && !self.title.to_lowercase().contains("sdh") {
            parts.push("SDH".into());
        }
        if parts.len() <= 2 && lang_empty(&self.lang) && self.title.is_empty() {
            parts.insert(0, format!("Track {number}"));
        }
        parts.join(" · ")
    }
}
fn lang_empty(l: &str) -> bool {
    language_name(l).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_addresses() {
        assert_eq!(name_from_url("/a/b/My Film.mkv"), "My Film");
        assert_eq!(name_from_url("C:\\Videos\\x.mp4"), "x");
        assert_eq!(name_from_url("https://h.org/p/One%20Two.mp4?token=1#t"), "One Two");
        assert_eq!(name_from_url("/odd/100%zz.mp4"), "100%zz");
        assert_eq!(name_from_url("/a/Vol. 2.5"), "Vol. 2.5");
        assert_eq!(name_from_url("https://h.org/"), "h.org");
    }

    #[test]
    fn languages() {
        assert_eq!(language_name("ben"), "Bengali");
        assert_eq!(language_name("pt-BR"), "Portuguese (BR)");
        assert_eq!(language_name("und"), "");
        assert_eq!(language_rank("en", "ben, eng"), Some(1));
        assert_eq!(language_rank("ben", "bn"), Some(0));
        assert_eq!(language_rank("fre", "ben eng"), None);
        assert_eq!(language_rank("deu", "German"), Some(0));
    }
}
