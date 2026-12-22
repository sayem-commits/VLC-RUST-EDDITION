//! Turns subtitle events into pictures to lay over the video.

use super::ass::{self, Clip, Fmt, KaraokeKind, Line, Piece, Script, Style};
use super::fonts::{Fonts, is_cjk};
use super::{Body, Event};
use crate::settings::{SubBackground, SubStyle};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use unicode_bidi::BidiInfo;
use unicode_segmentation::UnicodeSegmentation;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{self, Affine, BezPath, PathEl, Point, Rect, RoundedRect, Shape as _, Stroke};
use vello_cpu::peniko::{BlendMode, Compose, Fill, FontData, Mix};
use vello_cpu::{Glyph as VGlyph, Pixmap, RenderContext, Resources};
use vello_common::filter_effects::{EdgeMode, Filter, FilterPrimitive};

/// A picture to lay over the video, in pixels of the area given in `View`.
#[derive(Clone)]
pub struct Image {
    /// Differs whenever the contents differ.
    pub key: u64,
    /// Left, top, width and height on screen.
    pub rect: [f32; 4],
    pub size: (u32, u32),
    /// Premultiplied RGBA.
    pub rgba: Arc<Vec<u8>>,
    pub opacity: f32,
    /// Set for ordinary dialogue at the bottom, which may be moved out of the way of the controls:
    /// where its last line ends, whichever letters are in it.
    pub floor: Option<f32>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct View {
    /// Size of the area subtitles may use, in pixels.
    pub area: (u32, u32),
    /// Left, top, width and height of the picture in that area.
    pub picture: [f32; 4],
    /// Size of the picture as stored in the file.
    pub storage: (u32, u32),
    pub style: SubStyle,
}

/// What to draw from one track.
pub struct Source {
    pub header: Arc<String>,
    /// The look is up to the author of the script.
    pub styled: bool,
    pub canvas: (i32, i32),
    pub events: Vec<Arc<Event>>,
    /// Show it at the top, as a second language.
    pub top: bool,
}

/// How script units become pixels.
#[derive(Clone, Copy)]
struct Units {
    font: f32,
    border: f32,
    pos: (f32, f32),
    origin: (f32, f32),
}

struct Emoji {
    font: FontData,
    id: u32,
    x: f32,
    y: f32,
    size: f32,
}

/// Part of a line that is drawn with one format.
struct Part {
    piece: usize,
    path: BezPath,
    emoji: Vec<Emoji>,
    x: (f32, f32),
    /// Top and bottom of its line.
    y: (f32, f32),
    embolden: f32,
}

struct Block {
    w: f32,
    h: f32,
    parts: Vec<Part>,
}

/// A drawn event. Its position is relative to the point the event is anchored to.
#[derive(Clone)]
struct Drawn {
    key: u64,
    at: (f32, f32),
    size: (u32, u32),
    rgba: Arc<Vec<u8>>,
}

struct Cached {
    event: Arc<Event>,
    top: bool,
    /// Fixed looks are kept; animated ones only remember their size.
    drawn: Option<Drawn>,
    size: (f32, f32),
    used: u64,
}

#[derive(Clone)]
struct Placed {
    event: *const Event,
    layer: i32,
    rect: [f32; 4],
}

pub struct Renderer {
    fonts: Fonts,
    scripts: HashMap<usize, (Arc<String>, Script)>,
    ctx: RenderContext,
    res: Resources,
    buf: harfrust::Buffer,
    cache: Vec<Cached>,
    placed: Vec<Placed>,
    view: Option<View>,
    key: u64,
    tick: u64,
}

// Raw pointers are only compared, never followed.
unsafe impl Send for Renderer {}

struct Fields<'a> {
    layer: i32,
    style: &'a str,
    margins: [f32; 3],
    effect: &'a str,
    text: &'a str,
}

fn fields(s: &str) -> Option<Fields<'_>> {
    let f: Vec<&str> = s.splitn(8, ',').collect();
    let [layer, style, _, l, r, v, effect, text] = f[..] else { return None };
    let n = |s: &str| s.trim().parse::<f32>().unwrap_or(0.0);
    Some(Fields { layer: n(layer) as i32, style: style.trim(), margins: [n(l), n(r), n(v)], effect: effect.trim(), text })
}

/// Size FFmpeg gives to unstyled text; sizes in its tags are relative to this.
const PLAIN_SIZE: f32 = 16.0;

impl Renderer {
    pub fn new(system_fonts: bool) -> Renderer {
        Renderer {
            fonts: Fonts::new(system_fonts),
            scripts: HashMap::new(),
            ctx: RenderContext::new(16, 16),
            res: Resources::new(),
            buf: harfrust::Buffer::new(),
            cache: vec![],
            placed: vec![],
            view: None,
            key: 0,
            tick: 0,
        }
    }
    pub fn fonts(&mut self) -> &mut Fonts {
        self.cache.clear();
        &mut self.fonts
    }

    /// Draws what will be needed at a later time, without disturbing what is on screen.
    pub fn prepare(&mut self, sources: &[Source], time: [f64; 2], view: &View) {
        let keep = self.placed.clone();
        self.render(sources, time, view);
        self.placed = keep;
    }

    /// Everything visible at a time, from back to front.
    ///
    /// `time` holds the position for ordinary tracks and for tracks shown at the top.
    pub fn render(&mut self, sources: &[Source], time: [f64; 2], view: &View) -> Vec<Image> {
        if self.view.as_ref() != Some(view) {
            self.view = Some(view.clone());
            self.cache.clear();
            self.placed.clear();
        }
        self.tick += 1;
        let mut out = vec![];
        if view.area.0 < 8 || view.area.1 < 8 || view.picture[2] < 1.0 || view.picture[3] < 1.0 {
            return out;
        }
        let shown = |e: *const Event| sources.iter().any(|s| s.events.iter().any(|x| Arc::as_ptr(x) == e));
        self.placed.retain(|p| shown(p.event));
        for src in sources {
            let t = time[src.top as usize];
            let hid = Arc::as_ptr(&src.header) as usize;
            if !self.scripts.contains_key(&hid) {
                if self.scripts.len() > 32 {
                    self.scripts.clear();
                }
                self.scripts.insert(hid, (src.header.clone(), Script::parse(&src.header)));
            }
            let script = self.scripts[&hid].1.clone();
            let mut order: Vec<(i32, &Arc<Event>)> = src
                .events
                .iter()
                .map(|e| (if let Body::Ass(s) = &e.body { s.split(',').next().and_then(|l| l.trim().parse().ok()).unwrap_or(0) } else { 0 }, e))
                .collect();
            order.sort_by_key(|x| x.0);
            for (_, e) in order {
                match &e.body {
                    Body::Bitmap(b) => {
                        for b in b {
                            self.bitmap(src, e, b, view, &mut out);
                        }
                    }
                    Body::Ass(s) => {
                        if let Some(f) = fields(s) {
                            self.event(src, &script, e, &f, t, view, &mut out);
                        }
                    }
                }
            }
        }
        let tick = self.tick;
        self.cache.retain(|c| c.used + 240 > tick);
        out
    }

    fn bitmap(&mut self, src: &Source, e: &Arc<Event>, b: &super::Bitmap, view: &View, out: &mut Vec<Image>) {
        let [px, py, pw, ph] = view.picture;
        let (cw, ch) = match src.canvas {
            (w, h) if w > 0 && h > 0 => (w as f32, h as f32),
            _ => (view.storage.0.max(1) as f32, view.storage.1.max(1) as f32),
        };
        let sx = pw / cw;
        let storage = view.storage.0.max(1) as f32 / view.storage.1.max(1) as f32;
        // Discs keep subtitles for the full frame even when the picture has been cropped.
        let cropped = cw > 720.0 && (cw / ch / storage - 1.0).abs() > 0.02;
        let sy = if cropped { sx } else { ph / ch };
        let top = py + ph / 2.0 - ch * sy / 2.0;
        let k = view.style.scale.clamp(0.25, 4.0);
        let (mut x, mut y) = (px + b.x as f32 * sx, top + b.y as f32 * sy);
        let (w, h) = (b.w as f32 * sx, b.h as f32 * sy);
        // Scaling keeps the middle of the lower edge, or of the upper one near the top.
        x += w * (1.0 - k) / 2.0;
        if (b.y as f32 + b.h as f32 / 2.0) > ch / 2.0 {
            y += h * (1.0 - k);
        }
        let (w, h) = (w * k, h * k);
        if src.top {
            y = view.area.1 as f32 * 0.04;
        }
        y = y.min(view.area.1 as f32 - h).max(0.0);
        let id = b.rgba.as_ptr() as usize;
        let known = self.cache.iter_mut().find(|c| Arc::ptr_eq(&c.event, e) && c.drawn.as_ref().is_some_and(|d| d.at.0 as usize == id & 0xf_ffff));
        let d = match known {
            Some(c) => {
                c.used = self.tick;
                c.drawn.clone().unwrap()
            }
            None => {
                self.key += 1;
                let d = Drawn { key: self.key, at: ((id & 0xf_ffff) as f32, 0.0), size: (b.w as u32, b.h as u32), rgba: Arc::new(b.rgba.clone()) };
                self.cache.push(Cached { event: e.clone(), top: src.top, drawn: Some(d.clone()), size: (0.0, 0.0), used: self.tick });
                d
            }
        };
        out.push(Image { key: d.key, rect: [x, y, w, h], size: d.size, rgba: d.rgba, opacity: 1.0, floor: (!src.top && y > view.area.1 as f32 * 0.6).then_some(y + h) });
    }

    #[allow(clippy::too_many_arguments)]
    fn event(&mut self, src: &Source, script: &Script, e: &Arc<Event>, f: &Fields, t: f64, view: &View, out: &mut Vec<Image>) {
        let (aw, ah) = (view.area.0 as f32, view.area.1 as f32);
        let [px, py, pw, ph] = view.picture;
        let user = &view.style;
        let scaled = |s: f32| s.clamp(0.25, 4.0);
        // The author's look for scripts, the user's for everything else.
        let special = ["\\pos", "\\move", "\\clip", "\\iclip", "\\p1", "\\p2", "\\p3", "\\p4", "\\org"].iter().any(|t| f.text.contains(t));
        let plain = !src.styled || (user.override_ass && !special);
        let storage_h = view.storage.1.max(1) as f32;
        let mut style = script.style_for(f.style);
        let mut u = Units { font: ph / script.play.1, border: if script.scaled_border { ph / script.play.1 } else { ph / storage_h }, pos: (pw / script.play.0, ph / script.play.1), origin: (px, py) };
        let mut boxed = None;
        if plain {
            let keep = (style.align, style.size);
            let em = ah.min(aw) * 0.05 * scaled(user.scale);
            style = plain_style(user, em);
            if src.styled {
                style.align = keep.0;
                style.size = keep.1.max(1.0);
            }
            u.font = em / style.size;
            u.border = 1.0;
            if user.background == SubBackground::Box {
                boxed = Some(em);
            }
        } else if !special {
            u.font *= scaled(user.scale);
            u.border *= scaled(user.scale);
        }
        let (at, len) = ((t - e.start) as f32, if e.end.is_finite() { (e.end - e.start) as f32 } else { 5.0 });
        let text = if plain && src.styled { strip_tags(f.text) } else { f.text.to_string() };
        let mut line = ass::resolve(script, &style, &text, at.max(0.0), len);
        if src.top && line.pos.is_none() {
            line.align = 8;
        }
        if line.pieces.is_empty() || line.opacity <= 0.002 {
            return;
        }
        let (h, v) = ((line.align - 1) % 3, (line.align - 1) / 3);
        // Room for text.
        let mut m = [0, 1, 2].map(|i| if f.margins[i] != 0.0 && !plain { f.margins[i] } else { style.margin[i] });
        let (left, right, top, bottom);
        if plain && line.pos.is_none() {
            let side = aw * 0.05;
            (left, right) = (side, aw - side);
            // Use the black bars, but stay near the picture.
            let gap = ah * user.margin.clamp(0.0, 0.9);
            bottom = ah.min(py + ph + ah * 0.13) - gap;
            top = (py - ah * 0.13).max(0.0) + ah * 0.04;
        } else {
            m[0] *= u.pos.0;
            m[1] *= u.pos.0;
            m[2] *= u.pos.1;
            (left, right, top, bottom) = (px + m[0], px + pw - m[1], py + m[2], py + ph - m[2]);
        }
        let effect: Vec<&str> = f.effect.split(';').collect();
        let banner = effect[0].eq_ignore_ascii_case("banner");
        let max_w = if banner || line.wrap == 2 { f32::INFINITY } else { (right - left).max(20.0) };

        let animated = line.animated || (line.moving && line.clip.is_some());
        let hit = self.cache.iter().position(|c| Arc::ptr_eq(&c.event, e) && c.top == src.top);
        let reuse = hit.is_some_and(|i| self.cache[i].drawn.is_some()) && !animated;
        let (block, (bw, bh)) = if reuse {
            (None, self.cache[hit.unwrap()].size)
        } else {
            let b = self.layout(&line, u, max_w, h);
            let s = (b.w, b.h);
            (Some(b), s)
        };

        // The point the text hangs from.
        let mut floor = None;
        let anchor = if let Some((x, y)) = line.pos {
            (u.origin.0 + x * u.pos.0, u.origin.1 + y * u.pos.1)
        } else {
            let x = [left, (left + right) / 2.0, right][h as usize];
            let mut y = [bottom, (py + py + ph) / 2.0, top][v as usize];
            if banner {
                let delay = effect.get(1).and_then(|d| d.trim().parse::<f32>().ok()).unwrap_or(10.0).max(1.0);
                let shift = at * 1000.0 / delay * u.pos.0;
                let ltr = effect.get(2).is_some_and(|d| d.trim() == "1");
                let x = if ltr { px - bw + shift } else { px + pw - shift };
                self.emit(out, e, src.top, block, &line, u, (x + bw * h as f32 / 2.0, y), (bw, bh), h, v, view, boxed, None);
                return;
            }
            if f.effect.to_ascii_lowercase().starts_with("scroll") && effect.len() >= 4 {
                let n = |i: usize| effect[i].trim().parse::<f32>().unwrap_or(0.0);
                let (a, b) = (n(1).min(n(2)), n(1).max(n(2)));
                let shift = at * 1000.0 / n(3).max(1.0);
                let up = f.effect.to_ascii_lowercase().contains("up");
                let y = if up { py + (b - shift) * u.pos.1 } else { py + (a + shift) * u.pos.1 - bh };
                self.emit(out, e, src.top, block, &line, u, (x, y + bh * (2 - v) as f32 / 2.0), (bw, bh), h, v, view, boxed, None);
                return;
            }
            // Keep clear of other lines on the same layer.
            let x0 = x - bw * h as f32 / 2.0;
            let y0 = y - bh * (2 - v) as f32 / 2.0;
            let ptr = Arc::as_ptr(e);
            let mut r = [x0, y0, x0 + bw, y0 + bh];
            if let Some(p) = self.placed.iter_mut().find(|p| p.event == ptr && p.layer == f.layer) {
                let dy = if v == 2 { p.rect[1] - r[1] } else { p.rect[3] - r[3] };
                (r[1], r[3]) = (r[1] + dy, r[3] + dy);
                p.rect = r;
                y += dy;
            } else {
                for _ in 0..64 {
                    let Some(o) = self.placed.iter().find(|p| p.layer == f.layer && p.rect[0] < r[2] && p.rect[2] > r[0] && p.rect[1] < r[3] - 0.5 && p.rect[3] > r[1] + 0.5) else { break };
                    let dy = if v == 2 { o.rect[3] - r[1] } else { o.rect[1] - r[3] };
                    (r[1], r[3]) = (r[1] + dy, r[3] + dy);
                    y += dy;
                }
                self.placed.push(Placed { event: ptr, layer: f.layer, rect: r });
            }
            floor = (v == 0).then_some(y);
            // Whole pixels keep still text sharp.
            (x.round(), y.round())
        };
        self.emit(out, e, src.top, block, &line, u, anchor, (bw, bh), h, v, view, boxed, floor);
    }

    /// Draws the event unless it is cached, and adds it to `out`.
    #[allow(clippy::too_many_arguments)]
    fn emit(&mut self, out: &mut Vec<Image>, e: &Arc<Event>, top: bool, block: Option<Block>, line: &Line, u: Units, anchor: (f32, f32), size: (f32, f32), h: u8, v: u8, view: &View, boxed: Option<f32>, floor: Option<f32>) {
        let animated = line.animated || (line.moving && line.clip.is_some());
        let slot = self.cache.iter().position(|c| Arc::ptr_eq(&c.event, e) && c.top == top);
        let drawn = match block {
            None => {
                let c = &mut self.cache[slot.expect("only cached events come without a layout")];
                c.used = self.tick;
                c.drawn.clone()
            }
            Some(b) => {
                let offset = (-size.0 * h as f32 / 2.0, -size.1 * (2 - v) as f32 / 2.0);
                let d = self.draw(&b, line, u, anchor, offset, view, boxed, line.moving && !animated);
                let c = Cached { event: e.clone(), top, drawn: if animated { None } else { d.clone() }, size, used: self.tick };
                match slot {
                    Some(i) => self.cache[i] = c,
                    None => self.cache.push(c),
                }
                d
            }
        };
        if let Some(d) = drawn {
            let rect = [anchor.0 + d.at.0, anchor.1 + d.at.1, d.size.0 as f32, d.size.1 as f32];
            out.push(Image { key: d.key, rect, size: d.size, rgba: d.rgba, opacity: line.opacity, floor });
        }
    }

    fn em(&self, f: &Fmt, face: usize, u: Units) -> f32 {
        let k = self.fonts.face(face);
        (f.size * u.font / if f.em { 1.0 } else { k.ascent + k.descent }).clamp(0.5, 4000.0)
    }

    /// Lays the text out with its top left corner at the origin.
    fn layout(&mut self, line: &Line, u: Units, max_w: f32, h: u8) -> Block {
        // Split into paragraphs, with drawings standing in as one character.
        let mut paras: Vec<(String, Vec<(Range<usize>, usize)>)> = vec![(String::new(), vec![])];
        for (i, p) in line.pieces.iter().enumerate() {
            let text = match p {
                Piece::Text { text, .. } => text.as_str(),
                Piece::Drawing { .. } => "\u{fffc}",
            };
            for (k, part) in text.split('\n').enumerate() {
                if k > 0 {
                    paras.push((String::new(), vec![]));
                }
                let last = paras.last_mut().unwrap();
                let a = last.0.len();
                last.0.push_str(part);
                last.1.push((a..last.0.len(), i));
            }
        }
        struct Run {
            range: Range<usize>,
            piece: usize,
            face: usize,
            rtl: bool,
            em: f32,
            glyphs: Vec<super::fonts::Glyph>,
        }
        struct Row {
            para: usize,
            range: Range<usize>,
        }
        let mut shaped: Vec<(Vec<Run>, Option<BidiInfo>)> = vec![];
        let drawings: HashMap<usize, (BezPath, f32, f32)> = line
            .pieces
            .iter()
            .enumerate()
            .filter_map(|(i, p)| match p {
                Piece::Drawing { fmt, cmds, level, offset, .. } => {
                    let k = 1.0 / (1u32 << (level - 1).min(16)) as f32;
                    let mut path = drawing(cmds);
                    path.apply_affine(Affine::scale_non_uniform((k * u.pos.0 * fmt.scale.0) as f64, (k * u.pos.1 * fmt.scale.1) as f64));
                    let b = path.bounding_box();
                    let ok = !path.elements().is_empty();
                    Some((i, (path, if ok { b.width() as f32 } else { 0.0 }, if ok { b.height() as f32 - offset * u.pos.1 } else { 0.0 })))
                }
                _ => None,
            })
            .collect();
        let fmt_of = |i: usize| match &line.pieces[i] {
            Piece::Text { fmt, .. } | Piece::Drawing { fmt, .. } => fmt,
        };
        let mut rows: Vec<Row> = vec![];
        for (pi, (text, spans)) in paras.iter().enumerate() {
            let bidi = (!text.is_ascii()).then(|| BidiInfo::new(text, None));
            let level = |i: usize| bidi.as_ref().map_or(false, |b| b.levels[i].is_rtl());
            let mut runs: Vec<Run> = vec![];
            for (r, piece) in spans {
                if matches!(line.pieces[*piece], Piece::Drawing { .. }) {
                    runs.push(Run { range: r.clone(), piece: *piece, face: 0, rtl: false, em: 0.0, glyphs: vec![] });
                    continue;
                }
                let f = fmt_of(*piece);
                let first = self.fonts.pick(&f.font, f.weight, f.italic);
                for (i, g) in text[r.clone()].grapheme_indices(true) {
                    let (a, b) = (r.start + i, r.start + i + g.len());
                    let face = self.fonts.for_cluster(first, g, f.weight, f.italic);
                    let rtl = level(a);
                    match runs.last_mut() {
                        Some(x) if x.piece == *piece && x.face == face && x.rtl == rtl && x.range.end == a => x.range.end = b,
                        _ => runs.push(Run { range: a..b, piece: *piece, face, rtl, em: 0.0, glyphs: vec![] }),
                    }
                }
            }
            // Advance of every byte that starts a cluster.
            let mut adv = vec![0f32; text.len() + 1];
            for r in &mut runs {
                if let Some((_, w, _)) = drawings.get(&r.piece) {
                    adv[r.range.start] = *w;
                    continue;
                }
                let f = fmt_of(r.piece);
                r.em = self.em(f, r.face, u);
                let (kx, sp) = (r.em * f.scale.0, f.spacing * u.font * f.scale.0);
                r.glyphs = self.fonts.face(r.face).shape(&text[r.range.clone()], r.rtl, &mut self.buf);
                for g in &mut r.glyphs {
                    g.cluster += r.range.start;
                    g.x *= kx;
                    g.y *= r.em * f.scale.1;
                    g.advance = g.advance * kx + if g.advance != 0.0 { sp } else { 0.0 };
                    adv[g.cluster] += g.advance;
                }
            }
            for range in wrap(text, &adv, max_w, line.wrap) {
                rows.push(Row { para: pi, range });
            }
            shaped.push((runs, bidi));
        }
        // Place glyphs line by line.
        let mut out = Block { w: 0.0, h: 0.0, parts: vec![] };
        let mut widths = vec![];
        let mut y = 0.0;
        for row in &rows {
            let (runs, bidi) = &shaped[row.para];
            let (mut asc, mut desc) = (0f32, 0f32);
            for r in runs.iter().filter(|r| r.range.start < row.range.end.max(row.range.start + 1) && r.range.end > row.range.start) {
                if let Some((_, _, hh)) = drawings.get(&r.piece) {
                    asc = asc.max(*hh);
                } else {
                    let (k, f) = (self.fonts.face(r.face), fmt_of(r.piece));
                    asc = asc.max(k.ascent * r.em * f.scale.1);
                    desc = desc.max(k.descent * r.em * f.scale.1);
                }
            }
            if row.range.is_empty() {
                if asc + desc == 0.0 {
                    // An empty line takes half the height of the text around it.
                    let i = paras[row.para].1.last().map_or(0, |s| s.1);
                    let f = fmt_of(i);
                    asc = f.size * u.font * f.scale.1 * if f.em { 1.2 } else { 1.0 };
                }
                y += (asc + desc) * 0.5;
                widths.push(0.0);
                continue;
            }
            // Runs in the order they appear from left to right.
            let order: Vec<Range<usize>> = match bidi {
                Some(b) if !b.paragraphs.is_empty() => {
                    let p = b.paragraphs.iter().find(|p| p.range.contains(&row.range.start)).unwrap_or(&b.paragraphs[0]);
                    b.visual_runs(p, row.range.start..row.range.end.min(p.range.end)).1
                }
                _ => vec![row.range.clone()],
            };
            let base = y + asc;
            let mut x = 0f32;
            for vis in order {
                let mut inside: Vec<&Run> = runs.iter().filter(|r| r.range.start < vis.end && r.range.end > vis.start).collect();
                if bidi.as_ref().is_some_and(|b| b.levels[vis.start].is_rtl()) {
                    inside.reverse();
                }
                for r in inside {
                    let x0 = x;
                    let mut part = Part { piece: r.piece, path: BezPath::new(), emoji: vec![], x: (x0, x0), y: (y, y + asc + desc), embolden: 0.0 };
                    if let Some((path, w, _)) = drawings.get(&r.piece) {
                        let mut p = path.clone();
                        p.apply_affine(Affine::translate((x as f64, (base - asc_of(&drawings, r.piece)) as f64)));
                        part.path = p;
                        x += w;
                    } else {
                        let (f, face) = (fmt_of(r.piece), self.fonts.face(r.face));
                        for g in r.glyphs.iter().filter(|g| vis.contains(&g.cluster) && row.range.contains(&g.cluster)) {
                            if let Some(font) = face.colour_glyph(g.id) {
                                part.emoji.push(Emoji { font, id: g.id, x: x + g.x, y: base + g.y, size: r.em * f.scale.1 });
                            } else {
                                let mut p = face.outline(g.id, r.em);
                                p.apply_affine(Affine::translate(((x + g.x) as f64, (base + g.y) as f64)) * Affine::scale_non_uniform(f.scale.0 as f64, f.scale.1 as f64));
                                part.path.extend(p);
                            }
                            x += g.advance;
                        }
                        part.embolden = face.embolden * r.em;
                        for (on, (off, th)) in [(f.underline, face.underline), (f.strike, face.strike)] {
                            if on && x > x0 {
                                let (k, th) = (r.em * f.scale.1, (th * r.em * f.scale.1).max(1.0));
                                part.path.extend(Rect::new(x0 as f64, (base - off * k) as f64, x as f64, (base - off * k + th) as f64).path_elements(0.1));
                            }
                        }
                    }
                    part.x.1 = x;
                    // Join pieces that were only split for finding fonts.
                    match out.parts.last_mut() {
                        Some(l) if l.piece == part.piece && l.y == part.y && l.x.1 == part.x.0 && l.embolden == part.embolden => {
                            l.path.extend(part.path);
                            l.emoji.append(&mut part.emoji);
                            l.x.1 = part.x.1;
                        }
                        _ => out.parts.push(part),
                    }
                }
            }
            widths.push(x);
            out.w = out.w.max(x);
            y += asc + desc;
        }
        out.h = y;
        // Align the lines with each other.
        let tops: Vec<f32> = out.parts.iter().map(|p| p.y.0).collect();
        let mut row_of: Vec<(f32, f32)> = vec![];
        for (p, t) in out.parts.iter().zip(tops) {
            match row_of.last_mut() {
                Some(r) if r.0 == t => r.1 = r.1.max(p.x.1),
                _ => row_of.push((t, p.x.1)),
            }
        }
        for p in &mut out.parts {
            let w = row_of.iter().find(|r| r.0 == p.y.0).map_or(out.w, |r| r.1);
            let dx = (out.w - w) * h as f32 / 2.0;
            if dx != 0.0 {
                p.path.apply_affine(Affine::translate((dx as f64, 0.0)));
                p.x = (p.x.0 + dx, p.x.1 + dx);
                p.emoji.iter_mut().for_each(|e| e.x += dx);
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(&mut self, b: &Block, line: &Line, u: Units, anchor: (f32, f32), offset: (f32, f32), view: &View, boxed: Option<f32>, unclipped: bool) -> Option<Drawn> {
        struct Shape {
            fill: BezPath,
            edge: Option<BezPath>,
            x: (f64, f64),
            piece: usize,
            sigma: f32,
            shadow: Option<(f32, f32)>,
            sharp_fill: bool,
        }
        let org = line.org.map_or((0.0, 0.0), |(x, y)| (u.origin.0 + x * u.pos.0 - anchor.0, u.origin.1 + y * u.pos.1 - anchor.1));
        let place = Affine::translate((offset.0 as f64, offset.1 as f64));
        let mut shapes = vec![];
        let mut bounds: Option<Rect> = None;
        let mut grow = |r: Rect| {
            if r.x0.is_finite() && r.x1.is_finite() && r.width() + r.height() > 0.0 {
                bounds = Some(bounds.map_or(r, |b| b.union(r)));
            }
        };
        // A box behind the text, joined over all lines.
        let mut back: Option<(BezPath, Fmt)> = None;
        if let Some(em) = boxed {
            let mut p = BezPath::new();
            let mut rows: Vec<(f32, f32, f32, f32)> = vec![];
            for q in &b.parts {
                match rows.last_mut() {
                    Some(r) if r.0 == q.y.0 => (r.2, r.3) = (r.2.min(q.x.0), r.3.max(q.x.1)),
                    _ => rows.push((q.y.0, q.y.1, q.x.0, q.x.1)),
                }
            }
            for (y0, y1, x0, x1) in rows {
                let r = Rect::new((x0 - em * 0.35) as f64, (y0 - em * 0.06) as f64, (x1 + em * 0.35) as f64, (y1 + em * 0.06) as f64);
                p.extend(RoundedRect::from_rect(r, em as f64 * 0.2).path_elements(0.1));
            }
            p.apply_affine(place);
            grow(p.bounding_box());
            back = b.parts.first().map(|q| (p, fmt(line, q.piece).clone()));
        }
        for p in &b.parts {
            let f = fmt(line, p.piece);
            let (bx, by) = (f.bord.0 * u.border, f.bord.1 * u.border);
            let sigma = ((f.blur * 0.849 * u.border).powi(2) + f.be * 0.5).sqrt();
            let first = b.parts.iter().filter(|o| o.y == p.y).map(|o| o.x.0).fold(f32::MAX, f32::min);
            let warp = |mut q: BezPath| {
                q.apply_affine(place);
                transform(&mut q, f, org, (first + offset.0, p.y.0 + offset.1), view.picture[3] / view.storage.1.max(1) as f32);
                q
            };
            let mut fill = p.path.clone();
            if p.embolden > 0.0 {
                fill = thicken(&fill, p.embolden, p.embolden);
            }
            let boxes = f.border_style == 3;
            let edge = if boxes {
                Some(Rect::new((p.x.0 - bx) as f64, (p.y.0 - by) as f64, (p.x.1 + bx) as f64, (p.y.1 + by) as f64).to_path(0.1))
            } else if bx > 0.02 || by > 0.02 {
                let e = p.embolden;
                Some(thicken(&p.path, bx + e, by + e))
            } else {
                None
            };
            let (fill, edge) = (warp(fill), edge.map(warp));
            let shadow = (f.shad != (0.0, 0.0)).then_some((f.shad.0 * u.border, f.shad.1 * u.border));
            // Characters with their own colours have no outline to measure.
            let extra = p.emoji.iter().fold(None, |a: Option<Rect>, e| {
                let r = Rect::new(e.x as f64, (e.y - e.size) as f64, (e.x + e.size * 1.4) as f64, (e.y + e.size * 0.4) as f64) + kurbo::Vec2::new(offset.0 as f64, offset.1 as f64);
                Some(a.map_or(r, |a| a.union(r)))
            });
            let mut r = edge.as_ref().unwrap_or(&fill).bounding_box();
            if edge.is_some() {
                r = r.union(fill.bounding_box());
            }
            if fill.elements().is_empty() && edge.is_none() {
                r = extra.unwrap_or(Rect::ZERO);
            } else if let Some(e) = extra {
                r = r.union(e);
            }
            if r.width() + r.height() <= 0.0 {
                continue;
            }
            let r = r.inflate(sigma as f64 * 3.0 + 1.0, sigma as f64 * 3.0 + 1.0);
            grow(r);
            if let Some((x, y)) = shadow {
                grow(r + kurbo::Vec2::new(x as f64, y as f64));
            }
            shapes.push((Shape { sharp_fill: edge.is_some() && !boxes, fill, edge, x: ((p.x.0 + offset.0) as f64, (p.x.1 + offset.0) as f64), piece: p.piece, sigma, shadow }, p));
        }
        let mut r = bounds?.expand();
        // Only what can be seen.
        let seen = Rect::new(0.0, 0.0, view.area.0 as f64, view.area.1 as f64) - kurbo::Vec2::new(anchor.0 as f64, anchor.1 as f64);
        if !unclipped {
            r = r.intersect(seen.expand());
        }
        let clip = line.clip.as_ref().map(|c| {
            let map = Affine::translate(((u.origin.0 - anchor.0) as f64, (u.origin.1 - anchor.1) as f64)) * Affine::scale_non_uniform(u.pos.0 as f64, u.pos.1 as f64);
            let (mut p, inverse) = match c {
                Clip::Rect { r, inverse } => (Rect::new(r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64).to_path(0.1), *inverse),
                Clip::Path { cmds, level, inverse } => {
                    let mut p = drawing(cmds);
                    p.apply_affine(Affine::scale(1.0 / (1u32 << (level - 1).min(16)) as f64));
                    (p, *inverse)
                }
            };
            p.apply_affine(map);
            (p, inverse)
        });
        if let Some((p, false)) = &clip {
            r = r.intersect(p.bounding_box().expand());
        }
        let (w, h) = (r.width(), r.height());
        if !(w >= 1.0 && h >= 1.0) {
            return None;
        }
        let (w, h) = (w.min(8192.0) as u16, h.min(8192.0) as u16);
        let c = &mut self.ctx;
        c.reset_and_resize(w, h);
        let origin = Affine::translate((-r.x0, -r.y0));
        c.set_transform(origin);
        c.set_fill_rule(Fill::NonZero);
        let clipped = clip.is_some();
        if let Some((mut p, inverse)) = clip {
            if inverse {
                p.extend(r.inflate(2.0, 2.0).path_elements(0.1));
                c.set_fill_rule(Fill::EvenOdd);
            }
            c.push_clip_path(&p);
            c.set_fill_rule(Fill::NonZero);
        }
        if let Some((p, f)) = &back {
            c.set_paint(colour(f.color[3], 1.0 - f.alpha[3] / 255.0));
            c.fill_path(p);
        }
        let blur = |s: f32| (s > 0.1).then(|| Filter::from_primitive(FilterPrimitive::gaussian_blur(s, EdgeMode::None)));
        // `with(opacity, sigma, f)` draws a group that is blurred and faded as a whole.
        fn group(c: &mut RenderContext, opacity: f32, filter: Option<Filter>, f: impl FnOnce(&mut RenderContext)) {
            let n = (opacity < 0.999) as u32 + filter.is_some() as u32;
            if opacity < 0.999 {
                c.push_opacity_layer(opacity);
            }
            if let Some(x) = filter {
                c.push_filter_layer(x);
            }
            f(c);
            for _ in 0..n {
                c.pop_layer();
            }
        }
        let now = |s: &Shape| match &line.pieces[s.piece] {
            Piece::Text { kara, .. } | Piece::Drawing { kara, .. } => *kara,
        };
        // Shadows lie below all outlines, and those below all text.
        for (s, _) in &shapes {
            let f = fmt(line, s.piece);
            let a = 1.0 - f.alpha[3] / 255.0;
            if let Some((dx, dy)) = s.shadow
                && a > 0.003
                && boxed.is_none()
            {
                c.set_transform(origin * Affine::translate((dx as f64, dy as f64)));
                group(c, a, blur(s.sigma.max(f.blur_shadow(u))), |c| {
                    c.set_paint(colour(f.color[3], 1.0));
                    if s.sharp_fill || s.edge.is_none() {
                        c.fill_path(&s.fill);
                    }
                    if let Some(e) = &s.edge {
                        c.fill_path(e);
                    }
                });
                c.set_transform(origin);
            }
        }
        for (s, _) in &shapes {
            let f = fmt(line, s.piece);
            let a = 1.0 - f.alpha[2] / 255.0;
            let Some(e) = &s.edge else { continue };
            let hidden = now(s).is_some_and(|k| k.kind == KaraokeKind::Outline && line.time < k.start);
            if a <= 0.003 || hidden {
                continue;
            }
            let hollow = f.alpha[0] > 0.5 && s.sharp_fill;
            if hollow {
                c.push_opacity_layer(1.0);
            }
            group(c, a, blur(s.sigma), |c| {
                c.set_paint(colour(f.color[2], 1.0));
                if s.sharp_fill {
                    c.fill_path(&s.fill);
                }
                c.fill_path(e);
            });
            if hollow {
                // Nothing of the outline shows through see-through text.
                c.push_blend_layer(BlendMode::new(Mix::Normal, Compose::DestOut));
                c.set_paint(colour([0.0; 3], 1.0));
                c.fill_path(&s.fill);
                c.pop_layer();
                c.pop_layer();
            }
        }
        for (s, p) in &shapes {
            let f = fmt(line, s.piece);
            let mut paint = |c: &mut RenderContext, i: usize| {
                let a = 1.0 - f.alpha[i] / 255.0;
                if a <= 0.003 {
                    return;
                }
                group(c, 1.0, if s.sharp_fill { None } else { blur(s.sigma) }, |c| {
                    c.set_paint(colour(f.color[i], a));
                    c.fill_path(&s.fill);
                });
                for e in &p.emoji {
                    c.push_opacity_layer(a);
                    c.set_paint(colour([255.0; 3], 1.0));
                    let g = VGlyph { id: e.id, x: e.x + offset.0, y: e.y + offset.1 };
                    let _ = c.glyph_run(&mut self.res, &e.font).font_size(e.size).fill_glyphs(std::iter::once(g));
                    c.pop_layer();
                }
            };
            match now(s) {
                Some(k) if line.time < k.start => paint(c, 1),
                Some(k) if k.kind == KaraokeKind::Sweep && line.time < k.end => {
                    let q = ((line.time - k.start) / (k.end - k.start).max(1e-3)) as f64;
                    let x = s.x.0 + (s.x.1 - s.x.0) * q;
                    c.push_clip_rect(&Rect::new(r.x0 - 1.0, r.y0 - 1.0, x, r.y1 + 1.0));
                    paint(c, 0);
                    c.pop_clip();
                    c.push_clip_rect(&Rect::new(x, r.y0 - 1.0, r.x1 + 1.0, r.y1 + 1.0));
                    paint(c, 1);
                    c.pop_clip();
                }
                _ => paint(c, 0),
            }
        }
        if clipped {
            c.pop_clip();
        }
        c.flush();
        let mut pix = Pixmap::new(w, h);
        c.render(&mut pix, &mut self.res);
        self.key += 1;
        Some(Drawn { key: self.key, at: (r.x0 as f32, r.y0 as f32), size: (w as u32, h as u32), rgba: Arc::new(pix.data_as_u8_slice().to_vec()) })
    }
}

fn asc_of(d: &HashMap<usize, (BezPath, f32, f32)>, i: usize) -> f32 {
    d.get(&i).map_or(0.0, |x| x.2)
}

fn fmt(line: &Line, i: usize) -> &Fmt {
    match &line.pieces[i] {
        Piece::Text { fmt, .. } | Piece::Drawing { fmt, .. } => fmt,
    }
}

impl Fmt {
    /// Softness of the shadow alone, used by the player's own style.
    fn blur_shadow(&self, u: Units) -> f32 {
        self.shadow_blur * u.border
    }
}

fn colour(c: [f32; 3], a: f32) -> AlphaColor<Srgb> {
    AlphaColor::from_rgba8(c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, (a * 255.0).round() as u8)
}

/// The user's own style as a script style in pixels.
fn plain_style(s: &SubStyle, em: f32) -> Style {
    let edge = match s.background {
        SubBackground::Outline => s.outline * em * 0.055,
        _ => 0.0,
    };
    let (off, soft, a) = match s.background {
        SubBackground::Box => (0.0, 0.0, 0.0),
        SubBackground::Outline => (s.shadow * em * 0.05, s.shadow * em * 0.07, (0.35 + s.shadow * 0.5).min(0.9)),
        SubBackground::Shadow => ((0.4 + s.shadow) * em * 0.05, em * 0.05, 0.95),
    };
    let a = if s.background == SubBackground::Box { s.background_opacity } else { a };
    Style {
        font: if s.font.is_empty() { super::fonts::BUNDLED.into() } else { s.font.clone() },
        size: PLAIN_SIZE,
        em: true,
        color: [s.color, s.color, s.outline_color, if s.background == SubBackground::Box { s.outline_color } else { [0; 3] }],
        alpha: [255.0 * (1.0 - s.opacity.clamp(0.05, 1.0)), 0.0, 0.0, 255.0 * (1.0 - a.clamp(0.0, 1.0))],
        weight: if s.bold { 700 } else { 500 },
        outline: edge,
        shadow: off,
        shadow_blur: soft,
        margin: [0.0; 3],
        ..Style::default()
    }
}

/// Keeps only what a plain style needs: italics, bold, underline and alignment.
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(a) = rest.find('{') {
        let Some(b) = rest[a..].find('}') else { break };
        out.push_str(&rest[..a]);
        for t in rest[a + 1..a + b].split('\\').skip(1) {
            let n = t.trim_start_matches(|c: char| c.is_alphabetic());
            let name = &t[..t.len() - n.len()];
            if matches!(name, "i" | "b" | "u" | "s" | "an" | "a" | "r") {
                out.push_str("{\\");
                out.push_str(if name == "r" { "r" } else { t.trim() });
                out.push('}');
            }
        }
        rest = &rest[a + b + 1..];
    }
    out.push_str(rest);
    out
}

/// Grows an outline by `x` and `y` pixels on every side.
fn thicken(p: &BezPath, x: f32, y: f32) -> BezPath {
    let (x, y) = (x.max(0.01) as f64, y.max(0.01) as f64);
    let st = Stroke::new(2.0).with_join(kurbo::Join::Round).with_caps(kurbo::Cap::Round);
    let mut q = p.clone();
    q.apply_affine(Affine::scale_non_uniform(1.0 / x, 1.0 / y));
    // Contours have to be closed for the stroke to go all the way round.
    let mut closed = BezPath::new();
    let els = q.elements();
    for (i, e) in els.iter().enumerate() {
        closed.push(*e);
        if !matches!(e, PathEl::ClosePath) && matches!(els.get(i + 1), None | Some(PathEl::MoveTo(_))) && !matches!(e, PathEl::MoveTo(_)) {
            closed.push(PathEl::ClosePath);
        }
    }
    let mut s = kurbo::stroke(closed, &st, &Default::default(), 0.1 / x.max(y).max(1.0));
    s.apply_affine(Affine::scale_non_uniform(x, y));
    s
}

/// Rotation about three axes around `org`, after slanting relative to `corner`, the start of the
/// line's upper edge.
fn transform(p: &mut BezPath, f: &Fmt, org: (f32, f32), corner: (f32, f32), px: f32) {
    if f.rot == [0.0; 3] && f.shear == (0.0, 0.0) {
        return;
    }
    let (sx, cx) = (-f.rot[0] as f64).to_radians().sin_cos();
    let (sy, cy) = (f.rot[1] as f64).to_radians().sin_cos();
    let (sz, cz) = (-f.rot[2] as f64).to_radians().sin_cos();
    let stretch = (f.scale.0.max(0.01) / f.scale.1.max(0.01)) as f64;
    let (fax, fay) = (f.shear.0 as f64 * stretch, f.shear.1 as f64 / stretch);
    let dist = 312.5 * px.max(0.05) as f64;
    let m = |q: Point| {
        let (x, y) = (q.x + fax * (q.y - corner.1 as f64), q.y + fay * (q.x - corner.0 as f64));
        let (x, y) = (x - org.0 as f64, y - org.1 as f64);
        let (x, y) = (x * cz - y * sz, x * sz + y * cz);
        let (y, z) = (y * cx, y * sx);
        let (x, z) = (x * cy - z * sy, x * sy + z * cy);
        let k = dist / (dist + z).max(dist * 0.05);
        Point::new(x * k + org.0 as f64, y * k + org.1 as f64)
    };
    for e in p.elements_mut() {
        *e = match *e {
            PathEl::MoveTo(a) => PathEl::MoveTo(m(a)),
            PathEl::LineTo(a) => PathEl::LineTo(m(a)),
            PathEl::QuadTo(a, b) => PathEl::QuadTo(m(a), m(b)),
            PathEl::CurveTo(a, b, c) => PathEl::CurveTo(m(a), m(b), m(c)),
            PathEl::ClosePath => PathEl::ClosePath,
        };
    }
}

/// Reads the drawing commands of `\p` and `\clip`.
fn drawing(cmds: &str) -> BezPath {
    let mut p = BezPath::new();
    let mut cmd = ' ';
    let mut n: Vec<f64> = vec![];
    let mut spline: Vec<Point> = vec![];
    let (mut open, mut start) = (false, Point::ZERO);
    let flush = |p: &mut BezPath, s: &mut Vec<Point>, closed: bool| {
        if s.len() >= 4 {
            if closed {
                let first: Vec<_> = s[..3].to_vec();
                s.extend(first);
            }
            for w in s.windows(4) {
                let q = |a: usize, b: usize, k: f64| Point::new(w[a].x + (w[b].x - w[a].x) * k, w[a].y + (w[b].y - w[a].y) * k);
                let (b, c) = (q(1, 2, 1.0 / 3.0), q(1, 2, 2.0 / 3.0));
                let e = Point::new((w[1].x + 4.0 * w[2].x + w[3].x) / 6.0, (w[1].y + 4.0 * w[2].y + w[3].y) / 6.0);
                p.curve_to(b, c, e);
            }
        } else {
            for q in s.iter().skip(1) {
                p.line_to(*q);
            }
        }
        s.clear();
    };
    for tok in cmds.split_whitespace() {
        // Commands may touch the number after them.
        let mut rest = tok;
        while !rest.is_empty() {
            let c = rest.chars().next().unwrap();
            if c.is_ascii_alphabetic() {
                if cmd == 's' && c != 'p' {
                    flush(&mut p, &mut spline, c == 'c');
                }
                cmd = if c == 'c' { ' ' } else { c };
                n.clear();
                rest = &rest[1..];
                continue;
            }
            let end = rest.char_indices().skip(1).find(|(_, c)| c.is_ascii_alphabetic()).map_or(rest.len(), |x| x.0);
            let Ok(v) = rest[..end].parse::<f64>() else {
                rest = &rest[end..];
                continue;
            };
            rest = &rest[end..];
            n.push(v);
            let pt = |i: usize| Point::new(n[i], n[i + 1]);
            match (cmd, n.len()) {
                ('m' | 'n', 2) => {
                    let q = pt(0);
                    if open && cmd == 'm' {
                        p.close_path();
                    }
                    p.move_to(q);
                    (open, start) = (true, q);
                    n.clear();
                }
                ('l', 2) => {
                    let q = pt(0);
                    if !open {
                        p.move_to(q);
                        (open, start) = (true, q);
                    } else {
                        p.line_to(q);
                    }
                    n.clear();
                }
                ('b', 6) => {
                    if !open {
                        p.move_to(start);
                        open = true;
                    }
                    let (a, b, c) = (pt(0), pt(2), pt(4));
                    p.curve_to(a, b, c);
                    n.clear();
                }
                ('s' | 'p', 2) => {
                    let q = pt(0);
                    if spline.is_empty() {
                        spline.push(p.elements().last().and_then(|e| e.end_point()).unwrap_or(q));
                        if !open {
                            p.move_to(q);
                            open = true;
                        }
                    }
                    spline.push(q);
                    n.clear();
                }
                (' ', _) => n.clear(),
                _ => {}
            }
        }
    }
    if matches!(cmd, 's' | 'p') || !spline.is_empty() {
        flush(&mut p, &mut spline, false);
    }
    if open {
        p.close_path();
    }
    p
}

/// Splits a paragraph into lines no wider than `max`. `adv` holds the advance of each cluster.
fn wrap(text: &str, adv: &[f32], max: f32, mode: u8) -> Vec<Range<usize>> {
    let trim = |r: Range<usize>| {
        let s = &text[r.clone()];
        let a = r.start + (s.len() - s.trim_start_matches(' ').len());
        a..(r.start + s.trim_end_matches(' ').len()).max(a)
    };
    let width = |r: Range<usize>| adv[trim(r)].iter().sum::<f32>();
    let all = 0..text.len();
    if mode == 2 || width(all.clone()) <= max || text.is_empty() {
        return vec![trim(all)];
    }
    // Places where a line may end.
    let no_start = "、。，．！？」』）】〉》〕｝’”ー々ゝヽ…‥・：；";
    let no_end = "「『（【〈《〔｛‘“";
    let mut stops: Vec<usize> = vec![];
    let g: Vec<(usize, &str)> = text.grapheme_indices(true).collect();
    for w in g.windows(2) {
        let (a, b) = (w[0].1.chars().next().unwrap(), w[1].1.chars().next().unwrap());
        let cjk = (is_cjk(a) || is_cjk(b)) && !no_start.contains(b) && !no_end.contains(a) && a != '\u{a0}' && b != '\u{a0}';
        if (a == ' ' && b != ' ') || a == '\u{200b}' || (cjk && b != ' ') {
            stops.push(w[1].0);
        }
    }
    stops.push(text.len());
    let greedy = |max: f32| -> Option<Vec<Range<usize>>> {
        let (mut out, mut from, mut last) = (vec![], 0, None);
        let mut i = 0;
        while i < stops.len() {
            let to = stops[i];
            if width(from..to) <= max {
                last = Some(to);
                i += 1;
            } else if let Some(l) = last.take() {
                out.push(from..l);
                from = l;
            } else {
                return None;
            }
        }
        out.push(from..text.len());
        Some(out)
    };
    let mut lines = match greedy(max) {
        Some(l) => l,
        None => {
            // A word is wider than the line: break anywhere.
            let (mut out, mut from, mut x) = (vec![], 0, 0.0);
            let mut good = 0;
            for (i, s) in &g {
                let w: f32 = adv[*i..*i + s.len()].iter().sum();
                if x + w > max && *i > from {
                    let cut = if good > from { good } else { *i };
                    out.push(from..cut);
                    x = adv[cut..*i].iter().sum();
                    from = cut;
                }
                x += w;
                if stops.contains(&(*i + s.len())) {
                    good = *i + s.len();
                }
            }
            out.push(from..text.len());
            return out.into_iter().map(trim).collect();
        }
    };
    if mode != 1 {
        // Make the lines about equally long, without needing more of them.
        let (mut lo, mut hi) = (width(all) / lines.len() as f32, max);
        for _ in 0..12 {
            let mid = (lo + hi) / 2.0;
            match greedy(mid) {
                Some(l) if l.len() <= lines.len() => {
                    lines = l;
                    hi = mid;
                }
                _ => lo = mid,
            }
        }
    }
    lines.into_iter().map(trim).collect()
}
