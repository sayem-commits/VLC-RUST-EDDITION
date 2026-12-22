//! Reads ASS/SSA scripts: styles, and the override tags inside events.

use std::collections::HashMap;

/// Colours are RGB; alphas run from 0 (opaque) to 255 as in ASS files.
/// Index 0 is the text, 1 karaoke before it is sung, 2 the outline, 3 the shadow.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub font: String,
    pub size: f32,
    /// `size` is the em size rather than the height of a line.
    pub em: bool,
    pub color: [[u8; 3]; 4],
    pub alpha: [f32; 4],
    pub weight: u16,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub scale: (f32, f32),
    pub spacing: f32,
    pub angle: f32,
    /// 1: outline and shadow, 3: opaque box, 4: box behind each line plus outline.
    pub border_style: u8,
    pub outline: f32,
    pub shadow: f32,
    /// Softens only the shadow; not part of ASS.
    pub shadow_blur: f32,
    pub blur: f32,
    /// As on the numeric keypad.
    pub align: u8,
    /// Left, right, vertical.
    pub margin: [f32; 3],
}

impl Default for Style {
    fn default() -> Self {
        Style {
            font: "Arial".into(),
            size: 18.0,
            em: false,
            color: [[255; 3], [255, 255, 0], [0; 3], [0; 3]],
            alpha: [0.0, 0.0, 0.0, 128.0],
            weight: 400,
            italic: false,
            underline: false,
            strike: false,
            scale: (1.0, 1.0),
            spacing: 0.0,
            angle: 0.0,
            border_style: 1,
            outline: 2.0,
            shadow: 2.0,
            shadow_blur: 0.0,
            blur: 0.0,
            align: 2,
            margin: [10.0; 3],
        }
    }
}

#[derive(Clone, Debug)]
pub struct Script {
    pub play: (f32, f32),
    pub wrap: u8,
    /// Outlines and shadows grow with the picture.
    pub scaled_border: bool,
    pub styles: HashMap<String, Style>,
}

fn num(s: &str) -> f32 {
    let s = s.trim();
    let end = s.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*i == 0 && (*c == '-' || *c == '+')))).map_or(s.len(), |x| x.0);
    s[..end].parse().unwrap_or(0.0)
}

/// `&HAABBGGRR` or a decimal number, as (RGB, alpha).
pub fn colour(s: &str) -> ([u8; 3], u8) {
    let t = s.trim().trim_matches('&').trim_start_matches(['H', 'h']);
    let hex = s.contains(['H', 'h']) || s.contains('&');
    let v = if hex {
        let end = t.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(t.len());
        u64::from_str_radix(&t[..end], 16).unwrap_or(0) as u32
    } else {
        t.parse::<i64>().unwrap_or(0) as u32
    };
    ([v as u8, (v >> 8) as u8, (v >> 16) as u8], (v >> 24) as u8)
}

/// SSA counts alignment as 1–3 with 4 added for the top and 8 for the middle.
fn legacy_align(a: i32) -> u8 {
    let h = ((a - 1) & 3).min(2) as u8 + 1;
    match a & 12 {
        4 => h + 6,
        8 => h + 3,
        _ => h,
    }
}

impl Script {
    pub fn parse(header: &str) -> Script {
        let mut s = Script { play: (0.0, 0.0), wrap: 0, scaled_border: false, styles: HashMap::new() };
        let mut section = String::new();
        let mut format: Vec<String> = vec![];
        for l in header.lines().map(str::trim) {
            if l.starts_with('[') {
                section = l.to_ascii_lowercase();
                continue;
            }
            let Some((k, v)) = l.split_once(':') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if section.contains("script info") {
                match k.to_ascii_lowercase().as_str() {
                    "playresx" => s.play.0 = num(v),
                    "playresy" => s.play.1 = num(v),
                    "wrapstyle" => s.wrap = num(v) as u8,
                    "scaledborderandshadow" => s.scaled_border = v.eq_ignore_ascii_case("yes") || num(v) != 0.0,
                    _ => {}
                }
            } else if section.contains("styles") {
                if k.eq_ignore_ascii_case("format") {
                    format = v.split(',').map(|x| x.trim().to_ascii_lowercase()).collect();
                } else if k.eq_ignore_ascii_case("style") {
                    let (n, st) = Self::style(&format, v, !section.contains('+'));
                    s.styles.insert(n, st);
                }
            }
        }
        // Defaults of the original renderer.
        s.play = match s.play {
            (x, y) if x <= 0.0 && y <= 0.0 => (384.0, 288.0),
            (x, y) if y <= 0.0 => (x, if x == 1280.0 { 1024.0 } else { x * 0.75 }),
            (x, y) if x <= 0.0 => (if y == 1024.0 { 1280.0 } else { y * 4.0 / 3.0 }, y),
            p => p,
        };
        s
    }

    fn style(format: &[String], line: &str, legacy: bool) -> (String, Style) {
        const PLUS: &str = "name,fontname,fontsize,primarycolour,secondarycolour,outlinecolour,backcolour,bold,italic,underline,strikeout,scalex,scaley,spacing,angle,borderstyle,outline,shadow,alignment,marginl,marginr,marginv,encoding";
        let std: Vec<String> = PLUS.split(',').map(str::to_owned).collect();
        let format = if format.is_empty() { &std[..] } else { format };
        let (mut name, mut s) = (String::from("Default"), Style::default());
        for (k, v) in format.iter().zip(line.splitn(format.len(), ',')) {
            let v = v.trim();
            let col = |s: &mut Style, i: usize| {
                let (c, a) = colour(v);
                s.color[i] = c;
                s.alpha[i] = if legacy { [0.0, 0.0, 0.0, 128.0][i] } else { a as f32 };
            };
            match k.as_str() {
                "name" => name = v.trim_start_matches('*').to_string(),
                "fontname" => s.font = v.to_string(),
                "fontsize" => s.size = num(v),
                "primarycolour" => col(&mut s, 0),
                "secondarycolour" => col(&mut s, 1),
                "outlinecolour" | "tertiarycolour" => col(&mut s, 2),
                "backcolour" => col(&mut s, 3),
                "bold" => s.weight = weight(num(v) as i32),
                "italic" => s.italic = num(v) != 0.0,
                "underline" => s.underline = num(v) != 0.0,
                "strikeout" => s.strike = num(v) != 0.0,
                "scalex" => s.scale.0 = num(v) / 100.0,
                "scaley" => s.scale.1 = num(v) / 100.0,
                "spacing" => s.spacing = num(v),
                "angle" => s.angle = num(v),
                "borderstyle" => s.border_style = num(v) as u8,
                "outline" => s.outline = num(v),
                "shadow" => s.shadow = num(v),
                "alignment" => s.align = if legacy { legacy_align(num(v) as i32) } else { (num(v) as u8).clamp(1, 9) },
                "marginl" => s.margin[0] = num(v),
                "marginr" => s.margin[1] = num(v),
                "marginv" => s.margin[2] = num(v),
                _ => {}
            }
        }
        if s.border_style == 0 {
            s.border_style = 1;
        }
        (name, s)
    }

    pub fn style_for(&self, name: &str) -> Style {
        let n = name.trim_start_matches('*');
        self.styles.get(n).or_else(|| self.styles.get("Default")).cloned().unwrap_or_default()
    }
}

fn weight(b: i32) -> u16 {
    match b {
        0 => 400,
        1 | -1 => 700,
        b if b >= 100 => b.min(900) as u16,
        _ => 400,
    }
}

/// How a stretch of text looks at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Fmt {
    pub font: String,
    pub size: f32,
    pub em: bool,
    pub color: [[f32; 3]; 4],
    pub alpha: [f32; 4],
    pub weight: u16,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub scale: (f32, f32),
    pub spacing: f32,
    pub rot: [f32; 3],
    pub shear: (f32, f32),
    pub bord: (f32, f32),
    pub shad: (f32, f32),
    pub shadow_blur: f32,
    pub blur: f32,
    pub be: f32,
    pub border_style: u8,
}

impl From<&Style> for Fmt {
    fn from(s: &Style) -> Fmt {
        Fmt {
            font: s.font.clone(),
            size: s.size,
            em: s.em,
            color: s.color.map(|c| c.map(|v| v as f32)),
            alpha: s.alpha,
            weight: s.weight,
            italic: s.italic,
            underline: s.underline,
            strike: s.strike,
            scale: s.scale,
            spacing: s.spacing,
            rot: [0.0, 0.0, s.angle],
            shear: (0.0, 0.0),
            bord: (s.outline, s.outline),
            shad: (s.shadow, s.shadow),
            shadow_blur: s.shadow_blur,
            blur: s.blur,
            be: 0.0,
            border_style: s.border_style,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KaraokeKind {
    Switch,
    Sweep,
    Outline,
}

/// Seconds from the start of the event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Karaoke {
    pub kind: KaraokeKind,
    pub start: f32,
    pub end: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// Line breaks are `\n`.
    Text { fmt: Fmt, text: String, kara: Option<Karaoke> },
    /// Vector drawing; the number is its precision.
    Drawing { fmt: Fmt, cmds: String, level: u32, offset: f32, kara: Option<Karaoke> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Clip {
    Rect { r: [f32; 4], inverse: bool },
    Path { cmds: String, level: u32, inverse: bool },
}

/// An event with every tag resolved for one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub pieces: Vec<Piece>,
    pub align: u8,
    pub pos: Option<(f32, f32)>,
    pub org: Option<(f32, f32)>,
    pub clip: Option<Clip>,
    /// Opacity from fades.
    pub opacity: f32,
    /// Seconds since the event began.
    pub time: f32,
    pub wrap: u8,
    /// The look changes over time, beyond moving and fading.
    pub animated: bool,
    /// Position or opacity change over time.
    pub moving: bool,
}

struct Parser<'a> {
    script: &'a Script,
    base: &'a Style,
    /// Milliseconds since the event began, and its length.
    t: f32,
    dur: f32,
    fmt: Fmt,
    line: Line,
    level: u32,
    offset: f32,
    kara_at: f32,
    kara: Option<Karaoke>,
    aligned: bool,
}

/// Resolves the text of an event `t` seconds after its start.
pub fn resolve(script: &Script, style: &Style, text: &str, t: f32, dur: f32) -> Line {
    let mut p = Parser {
        script,
        base: style,
        t: t * 1000.0,
        dur: dur * 1000.0,
        fmt: Fmt::from(style),
        line: Line { pieces: vec![], align: style.align, pos: None, org: None, clip: None, opacity: 1.0, time: t, wrap: script.wrap, animated: false, moving: false },
        level: 0,
        offset: 0.0,
        kara_at: 0.0,
        kara: None,
        aligned: false,
    };
    let mut rest = text;
    while !rest.is_empty() {
        if rest.starts_with('{')
            && let Some(end) = rest.find('}')
        {
            p.tags(&rest[1..end], 1.0);
            rest = &rest[end + 1..];
            continue;
        }
        let end = rest.char_indices().skip(1).find(|(_, c)| *c == '{').map_or(rest.len(), |x| x.0);
        p.text(&rest[..end]);
        rest = &rest[end..];
    }
    p.line
}

fn lerp(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

const TAGS: &[&str] = &[
    "xbord", "ybord", "xshad", "yshad", "iclip", "alpha", "fscx", "fscy", "clip", "bord", "shad", "blur", "fade", "move", "fsc", "fsp", "frx", "fry", "frz", "fax", "fay", "fad", "pos", "org", "pbo", "1c", "2c", "3c", "4c", "1a",
    "2a", "3a", "4a", "fn", "fs", "fr", "an", "be", "kf", "ko", "kt", "a", "b", "i", "u", "s", "c", "r", "q", "k", "K", "t", "p",
];

impl Parser<'_> {
    fn text(&mut self, s: &str) {
        if self.level > 0 {
            let p = Piece::Drawing { fmt: self.fmt.clone(), cmds: s.to_string(), level: self.level, offset: self.offset, kara: self.kara };
            self.line.pieces.push(p);
            return;
        }
        let mut out = String::with_capacity(s.len());
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            match c {
                '\\' => match it.peek() {
                    Some('N') => {
                        it.next();
                        out.push('\n');
                    }
                    Some('n') => {
                        it.next();
                        out.push(if self.line.wrap == 2 { '\n' } else { ' ' });
                    }
                    Some('h') => {
                        it.next();
                        out.push('\u{a0}');
                    }
                    _ => out.push('\\'),
                },
                '\t' => out.push(' '),
                '\r' => {}
                c => out.push(c),
            }
        }
        if let Some(Piece::Text { fmt, text, kara }) = self.line.pieces.last_mut()
            && *fmt == self.fmt
            && *kara == self.kara
        {
            text.push_str(&out);
            return;
        }
        self.line.pieces.push(Piece::Text { fmt: self.fmt.clone(), text: out, kara: self.kara });
    }

    /// Applies the tags in `s`, going the fraction `k` of the way to their values.
    fn tags(&mut self, s: &str, k: f32) {
        let mut rest = s;
        while let Some(i) = rest.find('\\') {
            rest = rest[i + 1..].trim_start();
            let Some(name) = TAGS.iter().find(|t| rest.starts_with(**t)) else { continue };
            rest = &rest[name.len()..];
            let trimmed = rest.trim_start();
            let arg;
            if trimmed.starts_with('(') {
                let mut depth = 0;
                let end = trimmed
                    .char_indices()
                    .find(|(_, c)| {
                        depth += match c {
                            '(' => 1,
                            ')' => -1,
                            _ => 0,
                        };
                        depth == 0
                    })
                    .map_or(trimmed.len(), |x| x.0);
                arg = &trimmed[1..end];
                rest = trimmed.get(end + 1..).unwrap_or("");
            } else {
                let end = rest.find('\\').unwrap_or(rest.len());
                arg = rest[..end].trim();
                rest = &rest[end..];
            }
            self.tag(name, arg, k);
        }
    }

    fn tag(&mut self, name: &str, arg: &str, k: f32) {
        let has = !arg.is_empty();
        let v = num(arg);
        let args: Vec<f32> = arg.split(',').map(num).collect();
        let base = Fmt::from(self.base);
        let mix = |old: f32, new: f32, def: f32| lerp(old, if has { new } else { def }, k);
        let f = &mut self.fmt;
        match name {
            "fn" => {
                f.font = if has { arg.to_string() } else { base.font };
                f.em &= !has;
            }
            "fs" => {
                let new = if arg.starts_with(['+', '-']) { f.size * (1.0 + v / 10.0) } else { v };
                f.size = mix(f.size, if new > 0.0 { new } else { base.size }, base.size);
            }
            "b" => f.weight = if has { weight(v as i32) } else { base.weight },
            "i" => f.italic = if has { v != 0.0 } else { base.italic },
            "u" => f.underline = if has { v != 0.0 } else { base.underline },
            "s" => f.strike = if has { v != 0.0 } else { base.strike },
            "fscx" => f.scale.0 = mix(f.scale.0, v.max(0.0) / 100.0, base.scale.0),
            "fscy" => f.scale.1 = mix(f.scale.1, v.max(0.0) / 100.0, base.scale.1),
            "fsc" => f.scale = base.scale,
            "fsp" => f.spacing = mix(f.spacing, v, base.spacing),
            "frx" => f.rot[0] = mix(f.rot[0], v, 0.0),
            "fry" => f.rot[1] = mix(f.rot[1], v, 0.0),
            "frz" | "fr" => f.rot[2] = mix(f.rot[2], v, base.rot[2]),
            "fax" => f.shear.0 = mix(f.shear.0, v, 0.0),
            "fay" => f.shear.1 = mix(f.shear.1, v, 0.0),
            "bord" => f.bord = (mix(f.bord.0, v.max(0.0), base.bord.0), mix(f.bord.1, v.max(0.0), base.bord.1)),
            "xbord" => f.bord.0 = mix(f.bord.0, v.max(0.0), base.bord.0),
            "ybord" => f.bord.1 = mix(f.bord.1, v.max(0.0), base.bord.1),
            "shad" => f.shad = (mix(f.shad.0, v.max(0.0), base.shad.0), mix(f.shad.1, v.max(0.0), base.shad.1)),
            "xshad" => f.shad.0 = mix(f.shad.0, v, base.shad.0),
            "yshad" => f.shad.1 = mix(f.shad.1, v, base.shad.1),
            "blur" => f.blur = mix(f.blur, v.clamp(0.0, 100.0), base.blur),
            "be" => f.be = mix(f.be, v.clamp(0.0, 127.0), 0.0),
            "c" | "1c" | "2c" | "3c" | "4c" => {
                let i = if name == "c" { 0 } else { name.as_bytes()[0] as usize - b'1' as usize };
                let new = if has { colour(&format!("&H{}", arg.trim_start_matches(['&', 'H', 'h']))).0.map(|x| x as f32) } else { base.color[i] };
                for (o, n) in f.color[i].iter_mut().zip(new) {
                    *o = lerp(*o, n, k);
                }
            }
            "alpha" | "1a" | "2a" | "3a" | "4a" => {
                let new = colour(&format!("&H{}", arg.trim_start_matches(['&', 'H', 'h']))).0[0] as f32;
                let range = if name == "alpha" { 0..4 } else { let i = name.as_bytes()[0] as usize - b'1' as usize; i..i + 1 };
                for i in range {
                    f.alpha[i] = lerp(f.alpha[i], if has { new } else { base.alpha[i] }, k);
                }
            }
            "r" => {
                self.fmt = match self.script.styles.get(arg) {
                    Some(s) if has => Fmt::from(s),
                    _ => base,
                };
            }
            "an" | "a" => {
                // Only the first one counts.
                if !std::mem::replace(&mut self.aligned, true) {
                    let a = v as i32;
                    self.line.align = match name {
                        "an" if (1..=9).contains(&a) => a as u8,
                        "a" if (1..=11).contains(&a) => legacy_align(a),
                        _ => self.base.align,
                    };
                }
            }
            "pos" if args.len() >= 2 && self.line.pos.is_none() => self.line.pos = Some((args[0], args[1])),
            "move" if args.len() >= 4 && self.line.pos.is_none() => {
                let (mut a, mut b) = if args.len() >= 6 { (args[4].min(args[5]), args[4].max(args[5])) } else { (0.0, 0.0) };
                if b <= 0.0 {
                    (a, b) = (0.0, self.dur);
                }
                let q = if self.t <= a { 0.0 } else if self.t >= b { 1.0 } else { (self.t - a) / (b - a) };
                self.line.pos = Some((lerp(args[0], args[2], q), lerp(args[1], args[3], q)));
                self.line.moving = true;
            }
            "org" if args.len() >= 2 && self.line.org.is_none() => self.line.org = Some((args[0], args[1])),
            "fad" if args.len() >= 2 && args.len() < 7 => {
                let (a, b, t) = (args[0], args[1], self.t);
                let left = self.dur - t;
                self.line.opacity = (if a > 0.0 && t < a { (t / a).max(0.0) } else { 1.0 }) * if b > 0.0 && left < b { (left / b).clamp(0.0, 1.0) } else { 1.0 };
                self.line.moving = true;
            }
            "fade" | "fad" if args.len() >= 7 => {
                let t = self.t;
                let a = match t {
                    t if t < args[3] => args[0],
                    t if t < args[4] => lerp(args[0], args[1], (t - args[3]) / (args[4] - args[3])),
                    t if t < args[5] => args[1],
                    t if t < args[6] => lerp(args[1], args[2], (t - args[5]) / (args[6] - args[5])),
                    _ => args[2],
                };
                self.line.opacity = 1.0 - a / 255.0;
                self.line.moving = true;
            }
            "clip" | "iclip" => {
                let inverse = name == "iclip";
                if args.len() == 4 && !arg.contains(['m', 'l']) {
                    let old = match self.line.clip {
                        Some(Clip::Rect { r, .. }) => r,
                        _ => [0.0, 0.0, self.script.play.0, self.script.play.1],
                    };
                    let mut r = [0.0; 4];
                    for i in 0..4 {
                        r[i] = lerp(old[i], args[i], k);
                    }
                    self.line.clip = Some(Clip::Rect { r, inverse });
                } else {
                    let (level, cmds) = match arg.split_once(',') {
                        Some((l, c)) => (num(l) as u32, c),
                        None => (1, arg),
                    };
                    self.line.clip = Some(Clip::Path { cmds: cmds.to_string(), level: level.max(1), inverse });
                }
            }
            "q" => self.line.wrap = if has { v as u8 } else { self.script.wrap },
            "p" => self.level = v.max(0.0) as u32,
            "pbo" => self.offset = v,
            "k" | "K" | "kf" | "ko" => {
                let kind = match name {
                    "k" => KaraokeKind::Switch,
                    "ko" => KaraokeKind::Outline,
                    _ => KaraokeKind::Sweep,
                };
                let len = if has { v / 100.0 } else { 1.0 };
                self.kara = Some(Karaoke { kind, start: self.kara_at, end: self.kara_at + len });
                self.kara_at += len;
                self.line.animated = true;
            }
            "kt" => self.kara_at = v / 100.0,
            "t" => {
                let at = arg.find('\\').unwrap_or(arg.len());
                let n: Vec<f32> = arg[..at].split(',').filter(|x| !x.trim().is_empty()).map(num).collect();
                let (a, b, accel) = match n[..] {
                    [a, b, c, ..] => (a, b, c),
                    [a, b] => (a, b, 1.0),
                    [c] => (0.0, 0.0, c),
                    [] => (0.0, 0.0, 1.0),
                };
                let b = if b <= 0.0 { self.dur } else { b };
                let q = if self.t < a { 0.0 } else if self.t >= b { 1.0 } else { ((self.t - a) / (b - a)).powf(accel) };
                self.line.animated = true;
                if q > 0.0 {
                    self.tags(&arg[at..], q * k);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "[Script Info]\nPlayResX: 1280\nPlayResY: 720\nWrapStyle: 1\nScaledBorderAndShadow: yes\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00102030,&H80000000,-1,0,0,0,100,100,0,0,1,3,1,2,60,60,40,1\nStyle: Sign,Georgia,30,&H0000FF00,&H000000FF,&H00000000,&H00000000,0,-1,0,0,90,110,1.5,10,1,0,0,8,1,2,3,1\n";

    fn at(text: &str, t: f32) -> Line {
        let s = Script::parse(HEAD);
        resolve(&s, &s.style_for("Default"), text, t, 4.0)
    }
    fn fmt(l: &Line, i: usize) -> &Fmt {
        match &l.pieces[i] {
            Piece::Text { fmt, .. } | Piece::Drawing { fmt, .. } => fmt,
        }
    }

    #[test]
    fn styles() {
        let s = Script::parse(HEAD);
        assert_eq!((s.play, s.wrap, s.scaled_border), ((1280.0, 720.0), 1, true));
        let d = s.style_for("nope");
        assert_eq!((d.size, d.weight, d.color[2], d.alpha[3], d.margin), (48.0, 700, [0x30, 0x20, 0x10], 128.0, [60.0, 60.0, 40.0]));
        let g = s.style_for("*Sign");
        assert_eq!((g.italic, g.align, g.scale, g.color[0], g.angle), (true, 8, (0.9, 1.1), [0, 255, 0], 10.0));
        let old = Script::parse("[Script Info]\nPlayResY: 480\n[V4 Styles]\nFormat: Name, Fontsize, PrimaryColour, Alignment\nStyle: Default,20,65535,6\n");
        assert_eq!(old.play, (640.0, 480.0));
        assert_eq!((old.styles["Default"].align, old.styles["Default"].color[0]), (8, [255, 255, 0]));
    }

    #[test]
    fn tags_change_the_text_after_them() {
        let l = at("{\\an8}one {\\i1\\c&H0000FF&\\fs20}two{\\r} three\\Nfour\\hfive", 0.0);
        assert_eq!(l.align, 8);
        assert_eq!(l.pieces.len(), 3);
        assert_eq!(fmt(&l, 1).color[0], [255.0, 0.0, 0.0]);
        assert!(fmt(&l, 1).italic && fmt(&l, 1).size == 20.0);
        assert!(matches!(&l.pieces[2], Piece::Text { text, fmt, .. } if text == " three\nfour\u{a0}five" && fmt.size == 48.0));
        let l = at("{\\pos(100.5,200)\\bord5\\xshad-2\\blur1.5\\frz-30\\alpha&H80&\\3a&HFF&}x", 0.0);
        assert_eq!(l.pos, Some((100.5, 200.0)));
        let f = fmt(&l, 0);
        assert_eq!((f.bord, f.shad, f.blur, f.rot[2], f.alpha), ((5.0, 5.0), (-2.0, 1.0), 1.5, -30.0, [128.0, 128.0, 255.0, 128.0]));
        assert!(!l.animated && !l.moving);
        assert_eq!(fmt(&at("{\\rSign}x", 0.0), 0).font, "Georgia");
    }

    #[test]
    fn animation() {
        let l = at("{\\t(1000,2000,\\fscx200\\1c&H000000&)}x", 1.5);
        assert!(l.animated);
        assert_eq!((fmt(&l, 0).scale.0, fmt(&l, 0).color[0]), (1.5, [127.5; 3]));
        assert_eq!(fmt(&at("{\\t(\\fs96)}x", 1.0), 0).size, 60.0);
        let l = at("{\\move(0,0,100,50,0,1000)}x", 0.25);
        assert_eq!(l.pos, Some((25.0, 12.5)));
        assert!(l.moving && !l.animated);
        assert_eq!(at("{\\fad(500,1000)}x", 0.25).opacity, 0.5);
        assert_eq!(at("{\\fad(500,1000)}x", 3.5).opacity, 0.5);
        assert_eq!(at("{\\fade(255,0,255,0,1000,2000,3000)}x", 0.5).opacity, 0.5);
    }

    #[test]
    fn karaoke_drawings_and_clips() {
        let l = at("{\\k50}la {\\kf100}li", 0.0);
        let k: Vec<_> = l.pieces.iter().map(|p| if let Piece::Text { kara, .. } = p { kara.unwrap() } else { panic!() }).collect();
        assert_eq!((k[0].start, k[0].end, k[1].start, k[1].end, k[1].kind), (0.0, 0.5, 0.5, 1.5, KaraokeKind::Sweep));
        let l = at("{\\clip(1,2,3,4)\\p1}m 0 0 l 10 0 10 10{\\p0}text", 0.0);
        assert!(matches!(&l.pieces[0], Piece::Drawing { level: 1, cmds, .. } if cmds == "m 0 0 l 10 0 10 10"));
        assert!(matches!(&l.pieces[1], Piece::Text { text, .. } if text == "text"));
        assert_eq!(l.clip, Some(Clip::Rect { r: [1.0, 2.0, 3.0, 4.0], inverse: false }));
        assert!(matches!(at("{\\iclip(2,m 0 0 l 1 1)}x", 0.0).clip, Some(Clip::Path { level: 2, inverse: true, .. })));
        // Broken input must not panic.
        for s in ["{\\t(}x", "{\\pos(1}x", "{\\", "{}", "\\", "{\\fn}é{\\c}ñ", "{\\clip()}x", "{\\1c&}x", "{\\fs-}x", "{\\k}x", "আমি", "{আমি", "{\\i1}আ{"] {
            at(s, 0.1);
        }
    }
}
