//! Finds fonts for subtitles: the bundled one, fonts carried by the media, and the system's.

use fontique::{Attributes, Blob, Collection, CollectionOptions, FallbackKey, FontStyle, FontWeight, FontWidth, GenericFamily, QueryFamily, QueryFont, QueryStatus, Script, SourceCache};
use harfrust::{Buffer, Direction, ShapeOptions, ShaperFont};
use skrifa::instance::{Location, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, MetadataProvider, Tag};
use std::collections::HashMap;
use std::sync::Arc;
use vello_cpu::kurbo::BezPath;

/// Family name of the font shipped with the player.
pub const BUNDLED: &str = "Inter Variable";
static INTER: &[u8] = include_bytes!("../../assets/fonts/inter.ttf");

pub struct Face {
    data: Blob<u8>,
    index: u32,
    shaper: harfrust::Font,
    location: Location,
    /// Thicken outlines by this many ems, for bold text in fonts without a bold cut.
    pub embolden: f32,
    pub skew: f32,
    /// All of the following are in ems.
    pub ascent: f32,
    pub descent: f32,
    pub underline: (f32, f32),
    pub strike: (f32, f32),
    upem: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub id: u32,
    /// Byte offset in the shaped text.
    pub cluster: usize,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
}

struct Pen<'a>(&'a mut BezPath, f64);
impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64 + y as f64 * self.1, -y as f64));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64 + y as f64 * self.1, -y as f64));
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to((a as f64 + b as f64 * self.1, -b as f64), (x as f64 + y as f64 * self.1, -y as f64));
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.curve_to((a as f64 + b as f64 * self.1, -b as f64), (c as f64 + d as f64 * self.1, -d as f64), (x as f64 + y as f64 * self.1, -y as f64));
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}

impl Face {
    fn new(q: &QueryFont) -> Option<Face> {
        let data = q.blob.clone();
        let f = FontRef::from_index(data.as_ref(), q.index).ok()?;
        let vars: Vec<(Tag, f32)> = q.synthesis.variation_settings().iter().map(|(t, v)| (*t, *v)).collect();
        let location = f.axes().location(vars.iter().copied());
        let shared: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(data.clone());
        let base = harfrust::Font::new(harfrust::font::Blob::from(shared), q.index)?;
        let shaper = if vars.is_empty() { base } else { base.instance_builder().variations(vars.iter().copied()).build() };
        let m = f.metrics(Size::new(1.0), &location);
        let upem = m.units_per_em.max(1) as f32;
        // Line heights as Windows computes them, which is what subtitle authors rely on.
        let (mut asc, mut desc) = f.os2().map(|o| (o.us_win_ascent() as f32 / upem, o.us_win_descent() as f32 / upem)).unwrap_or((0.0, 0.0));
        if asc + desc < 0.3 {
            (asc, desc) = (m.ascent, -m.descent);
        }
        if asc + desc < 0.3 {
            (asc, desc) = (0.9, 0.3);
        }
        let deco = |d: Option<skrifa::metrics::Decoration>, y: f32| d.map_or((y, 0.06), |d| (d.offset, d.thickness.clamp(0.02, 0.2)));
        Some(Face {
            index: q.index,
            shaper,
            location,
            embolden: if q.synthesis.embolden() { 0.028 } else { 0.0 },
            skew: q.synthesis.skew().map_or(0.0, |a| a.to_radians().tan()),
            ascent: asc,
            descent: desc,
            underline: deco(m.underline, -0.12),
            strike: deco(m.strikeout, 0.28),
            upem,
            data,
        })
    }

    fn font(&self) -> FontRef<'_> {
        FontRef::from_index(self.data.as_ref(), self.index).expect("checked when loaded")
    }

    /// Glyphs in visual order, in ems.
    pub fn shape(&self, text: &str, rtl: bool, buf: &mut Buffer) -> Vec<Glyph> {
        buf.clear();
        buf.push_str(text);
        buf.guess_segment_properties();
        buf.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
        if harfrust::shape(&ShaperFont::new(&self.shaper), buf, ShapeOptions::new()).is_err() {
            return vec![];
        }
        let k = 1.0 / self.upem;
        buf.glyph_infos()
            .iter()
            .zip(buf.glyph_positions())
            .map(|(i, p)| Glyph { id: i.glyph_id, cluster: i.cluster as usize, x: p.x_offset as f32 * k, y: -(p.y_offset as f32) * k, advance: p.x_advance as f32 * k })
            .collect()
    }

    /// The font as the drawing library wants it, if this glyph has colours of its own.
    pub fn colour_glyph(&self, glyph: u32) -> Option<vello_cpu::peniko::FontData> {
        let (f, g) = (self.font(), skrifa::GlyphId::new(glyph));
        let coloured = f.color_glyphs().get(g).is_some() || (f.outline_glyphs().get(g).is_none() && f.bitmap_strikes().glyph_for_size(Size::new(64.0), g).is_some());
        coloured.then(|| vello_cpu::peniko::FontData::new(self.data.clone(), self.index))
    }

    /// The outline at `size` pixels per em, baseline at the origin, y pointing down.
    pub fn outline(&self, glyph: u32, size: f32) -> BezPath {
        let mut p = BezPath::new();
        if let Some(g) = self.font().outline_glyphs().get(skrifa::GlyphId::new(glyph)) {
            let _ = g.draw(DrawSettings::unhinted(Size::new(size), &self.location), &mut Pen(&mut p, self.skew as f64));
        }
        p
    }
}

type FaceKey = (String, u16, bool);

pub struct Fonts {
    col: Collection,
    cache: SourceCache,
    faces: Vec<Face>,
    by_blob: HashMap<(u64, u32, u16, bool), usize>,
    named: HashMap<FaceKey, usize>,
    fallback: HashMap<(char, u16, bool), Option<usize>>,
    /// Lower-case names of all families, for matching names loosely.
    names: HashMap<String, String>,
    added: bool,
}

impl Fonts {
    /// `system` also looks through the fonts installed on this computer, which takes a while.
    pub fn new(system: bool) -> Fonts {
        let mut col = Collection::new(CollectionOptions { shared: false, system_fonts: system });
        col.register_fonts(Blob::new(Arc::new(INTER)), None);
        let mut f = Fonts { col, cache: SourceCache::default(), faces: vec![], by_blob: HashMap::new(), named: HashMap::new(), fallback: HashMap::new(), names: HashMap::new(), added: false };
        f.index_names();
        f
    }
    fn index_names(&mut self) {
        self.names = self.col.family_names().map(|n| (n.to_lowercase(), n.to_string())).collect();
    }
    /// Adds a font file, such as one attached to a video.
    pub fn add(&mut self, data: Vec<u8>) {
        if !self.col.register_fonts(Blob::new(Arc::new(data)), None).is_empty() {
            self.added = true;
            self.index_names();
            self.named.clear();
            self.fallback.clear();
        }
    }
    /// Drops the fonts of the previous media.
    pub fn forget_added(&mut self) {
        if std::mem::take(&mut self.added) {
            self.col.clear();
            self.col.register_fonts(Blob::new(Arc::new(INTER)), None);
            self.index_names();
            self.named.clear();
            self.fallback.clear();
        }
    }
    pub fn families(&mut self) -> Vec<String> {
        let mut v: Vec<String> = self.names.values().filter(|n| !n.starts_with('.')).cloned().collect();
        v.sort_by_key(|n| n.to_lowercase());
        v
    }
    pub fn face(&self, i: usize) -> &Face {
        &self.faces[i]
    }

    fn intern(&mut self, q: &QueryFont, weight: u16, italic: bool) -> Option<usize> {
        let key = (q.blob.id(), q.index, weight, italic);
        if let Some(i) = self.by_blob.get(&key) {
            return Some(*i);
        }
        self.faces.push(Face::new(q)?);
        self.by_blob.insert(key, self.faces.len() - 1);
        Some(self.faces.len() - 1)
    }

    fn find(&mut self, families: &[QueryFamily<'_>], fallback: Option<FallbackKey>, weight: u16, italic: bool, need: Option<char>) -> Option<usize> {
        let mut found = None;
        {
            let mut q = self.col.query(&mut self.cache);
            q.set_families(families.iter().copied());
            q.set_attributes(Attributes::new(FontWidth::NORMAL, if italic { FontStyle::Italic } else { FontStyle::Normal }, FontWeight::new(weight as f32)));
            if let Some(k) = fallback {
                q.set_fallbacks(k);
            }
            q.matches_with(|f| {
                let ok = need.is_none_or(|c| f.charmap().and_then(|m| m.map(c)).is_some_and(|g| g != 0));
                if ok {
                    found = Some(f.clone());
                    QueryStatus::Stop
                } else {
                    QueryStatus::Continue
                }
            });
        }
        found.and_then(|f| self.intern(&f, weight, italic))
    }

    /// The face for a family name as written in a script.
    pub fn pick(&mut self, family: &str, weight: u16, italic: bool) -> usize {
        let key = (family.to_string(), weight, italic);
        if let Some(i) = self.named.get(&key) {
            return *i;
        }
        // '@' asks for vertical text; the rest of the name is what counts.
        let want = family.trim().trim_start_matches('@').to_lowercase();
        let similar = |w: &str| match w {
            "arial" | "helvetica" | "helvetica neue" => &["arial", "liberation sans", "arimo", "helvetica", "nimbus sans"][..],
            "times new roman" | "times" => &["times new roman", "liberation serif", "tinos", "times"][..],
            "courier new" | "courier" => &["courier new", "liberation mono", "cousine", "courier"][..],
            _ => &[],
        };
        let name = self.names.get(&want).cloned().or_else(|| similar(&want).iter().find_map(|n| self.names.get(*n).cloned()));
        let i = name
            .and_then(|n| self.find(&[QueryFamily::Named(&n)], None, weight, italic, None))
            .or_else(|| self.find(&[QueryFamily::Named(BUNDLED)], None, weight, italic, None))
            .expect("the bundled font is always there");
        self.named.insert(key, i);
        i
    }

    fn covers(&self, face: usize, cluster: &str) -> bool {
        let m = self.faces[face].font().charmap();
        cluster.chars().all(|c| is_ignorable(c) || m.map(c).is_some_and(|g| g.to_u32() != 0))
    }

    /// `first` if it can write `cluster`, or else another face that can.
    pub fn for_cluster(&mut self, first: usize, cluster: &str, weight: u16, italic: bool) -> usize {
        let Some(c) = cluster.chars().find(|c| !is_ignorable(*c)) else { return first };
        let emoji = is_emoji(c) || cluster.contains('\u{fe0f}');
        if !emoji && self.covers(first, cluster) {
            return first;
        }
        if let Some(f) = self.fallback.get(&(c, weight, italic)) {
            return f.unwrap_or(first);
        }
        let generic = [GenericFamily::SansSerif, GenericFamily::SystemUi, GenericFamily::Emoji, GenericFamily::Math, GenericFamily::Serif, GenericFamily::Monospace].map(QueryFamily::Generic);
        let mut f = if emoji { self.find(&[QueryFamily::Generic(GenericFamily::Emoji)], None, weight, italic, Some(c)) } else { None };
        f = f.or_else(|| self.find(&[QueryFamily::Named(BUNDLED)], None, weight, italic, Some(c)));
        if f.is_none()
            && let Some(s) = script_of(c)
        {
            f = self.find(&[], Some(FallbackKey::new(s, None)), weight, italic, Some(c));
        }
        f = f.or_else(|| self.find(&generic, None, weight, italic, Some(c)));
        if f.is_none() && is_cjk(c) {
            f = self.find(&[], Some(FallbackKey::new(Script::from_bytes(*b"Hani"), None)), weight, italic, Some(c));
        }
        if f.is_none() {
            // Last resort: any font that has it.
            let ids: Vec<_> = self.col.family_ids().collect();
            f = ids.into_iter().find_map(|id| self.find(&[QueryFamily::Id(id)], None, weight, italic, Some(c)));
        }
        self.fallback.insert((c, weight, italic), f);
        f.unwrap_or(first)
    }
}

fn script_of(c: char) -> Option<Script> {
    use unicode_script::{Script as U, UnicodeScript};
    match c.script() {
        U::Common | U::Inherited | U::Unknown => None,
        s => Script::parse(s.short_name()).ok(),
    }
}

/// Characters that only affect their neighbours and need no glyph.
fn is_ignorable(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ad}' | '\n' | '\r')
}

/// Characters that are pictures in colour unless asked otherwise.
fn is_emoji(c: char) -> bool {
    matches!(c, '\u{1f1e6}'..='\u{1f1ff}' | '\u{1f300}'..='\u{1faff}')
}

pub fn is_cjk(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11ff}' | '\u{2e80}'..='\u{9fff}' | '\u{a960}'..='\u{a97f}' | '\u{ac00}'..='\u{d7ff}' | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe4f}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}
