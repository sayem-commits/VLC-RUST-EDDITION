//! Draws pictures with OpenGL 3.0 or OpenGL ES 3.0.
//!
//! A picture goes through up to four passes: conversion to RGB at its own size, scaling along
//! each axis, and effects. The simple cases need just one.

use super::color::{Color, Mat, Transfer};
use super::{Placement, Quality};
use crate::engine::pixfmt::{self, Plan};
use crate::ff::{self, Frame, sys};
use crate::settings::{Distort, Look, Scaler, Stereo3d, ToneMap, VideoFx};
use crate::subtitle::render::Image;
use eframe::glow::{self, HasContext as _, PixelUnpackData};
use std::collections::HashMap;
use std::sync::Arc;

const VERTEX: &str = "
void main() {
    gl_Position = vec4(float((gl_VertexID & 1) * 4 - 1), float((gl_VertexID & 2) * 2 - 1), 0.0, 1.0);
}";

/// `pos` counts pixels from the top left corner, whichever way up the target is.
const HEAD: &str = "
out vec4 outc;
uniform vec4 view;
uniform float up;
vec2 pos() { vec2 p = gl_FragCoord.xy - view.xy; return up > 0.5 ? vec2(p.x, view.w - p.y) : p; }
float grid_noise() { return fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715)))); }
vec3 dithered(vec3 c) { return c + (grid_noise() - 0.5) * (0.98 / 255.0); }
float hash(vec2 p) { vec3 q = fract(vec3(p.xyx) * 0.1031); q += dot(q, q.yzx + 33.33); return fract((q.x + q.y) * q.z); }
";

/// Catmull-Rom interpolation from nine filtered samples.
const CUBIC: &str = "
vec4 cubic(sampler2D t, vec2 uv) {
    vec2 n = vec2(textureSize(t, 0)), p = uv * n, c = floor(p - 0.5) + 0.5, f = p - c;
    vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f)), w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f)), w3 = f * f * (-0.5 + 0.5 * f);
    vec2 wm = w1 + w2, a = (c - 1.0) / n, m = (c + w2 / wm) / n, b = (c + 2.0) / n;
    return (texture(t, a) * w0.x + texture(t, vec2(m.x, a.y)) * wm.x + texture(t, vec2(b.x, a.y)) * w3.x) * w0.y
         + (texture(t, vec2(a.x, m.y)) * w0.x + texture(t, m) * wm.x + texture(t, vec2(b.x, m.y)) * w3.x) * wm.y
         + (texture(t, vec2(a.x, b.y)) * w0.x + texture(t, vec2(m.x, b.y)) * wm.x + texture(t, b) * w3.x) * w3.y;
}
";

const HDR: &str = "
const float M1 = 0.1593017578125, M2 = 78.84375, C1 = 0.8359375, C2 = 18.8515625, C3 = 18.6875;
uniform float peak, white;
vec3 pq_nits(vec3 e) {
    vec3 p = pow(clamp(e, 0.0, 1.0), vec3(1.0 / M2));
    return 10000.0 * pow(max(p - C1, 0.0) / (C2 - C3 * p), vec3(1.0 / M1));
}
float pq(float n) { float y = pow(n / 10000.0, M1); return pow((C1 + C2 * y) / (1.0 + C3 * y), M2); }
vec3 hlg_nits(vec3 e) {
    e = clamp(e, 0.0, 1.0);
    vec3 s = mix(e * e / 3.0, (exp((e - 0.55991073) / 0.17883277) + 0.28466892) / 12.0, step(0.5, e));
    return 1000.0 * pow(max(dot(s, vec3(0.2627, 0.6780, 0.0593)), 1e-6), 0.2) * s;
}
float hable(float x) { return (x * (0.15 * x + 0.05) + 0.004) / (x * (0.15 * x + 0.5) + 0.06) - 0.02 / 0.3; }
// Brings `n` nits into the range of the screen, whose brightest point is `white`.
float tone(float n) {
#if TONE == 3
    return min(n, white);
#else
    if (peak <= white) return n;
#if TONE == 1
    return white * hable(n / white * 2.0) / hable(peak / white * 2.0);
#elif TONE == 2
    float x = n / white, p = peak / white;
    return white * x / (x + 1.0) * (p + 1.0) / p;
#else
    float top = pq(peak), e = min(pq(n) / top, 1.0), mx = pq(white) / top, ks = 1.5 * mx - 0.5;
    if (e > ks) {
        float t = (e - ks) / (1.0 - ks), t2 = t * t, t3 = t2 * t;
        e = (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks) + (3.0 * t2 - 2.0 * t3) * mx;
    }
    return pq_nits(vec3(e * top)).x;
#endif
#endif
}
";

/// Colours the screen cannot show lose saturation rather than their brightness.
const FIT: &str = "
vec3 fit(vec3 c) {
    float l = clamp(dot(c, vec3(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
    float lo = min(c.r, min(c.g, c.b)), hi = max(c.r, max(c.g, c.b));
    if (lo < 0.0) c = l + (c - l) * (l / max(l - lo, 1e-6));
    if (hi > 1.0) c = l + (c - l) * ((1.0 - l) / max(hi - l, 1e-6));
    return clamp(c, 0.0, 1.0);
}
";

const DEBAND: &str = "
uniform float seed, band;
vec4 even(sampler2D t, vec2 uv, vec4 c) {
    vec2 px = 1.0 / vec2(textureSize(t, 0));
    for (int i = 1; i <= 2; i++) {
        float r = hash(gl_FragCoord.xy + seed + float(i) * 17.0) * 14.0 * float(i) + 1.0;
        float a = hash(gl_FragCoord.yx + seed * 1.7 + float(i) * 31.0) * 6.2831853;
        vec2 o = vec2(cos(a), sin(a)) * r;
        vec4 m = (texture(t, uv + o * px) + texture(t, uv - o * px) + texture(t, uv + vec2(-o.y, o.x) * px) + texture(t, uv + vec2(o.y, -o.x) * px)) * 0.25;
        c = mix(m, c, step(vec4(band / float(i)), abs(m - c)));
    }
    return c;
}
";

const SCALE: &str = "
uniform sampler2D tex, lut;
uniform int taps, last, across;
void main() {
    ivec2 p = ivec2(pos());
    int i = across == 1 ? p.x : p.y, first = int(texelFetch(lut, ivec2(i, 0), 0).x);
    vec4 c = vec4(0.0);
    for (int k = 0; k < taps; k += 4) {
        vec4 w = texelFetch(lut, ivec2(i, 1 + k / 4), 0);
        ivec4 j = clamp(ivec4(first + k) + ivec4(0, 1, 2, 3), 0, last);
        if (across == 1) c += w.x * texelFetch(tex, ivec2(j.x, p.y), 0) + w.y * texelFetch(tex, ivec2(j.y, p.y), 0) + w.z * texelFetch(tex, ivec2(j.z, p.y), 0) + w.w * texelFetch(tex, ivec2(j.w, p.y), 0);
        else c += w.x * texelFetch(tex, ivec2(p.x, j.x), 0) + w.y * texelFetch(tex, ivec2(p.x, j.y), 0) + w.z * texelFetch(tex, ivec2(p.x, j.z), 0) + w.w * texelFetch(tex, ivec2(p.x, j.w), 0);
    }
#if LAST
#if LINEAR
    c.rgb = pow(clamp(c.rgb, 0.0, 1.0), vec3(1.0 / 2.2));
#endif
    outc = vec4(dithered(c.rgb), 1.0);
#else
    outc = c;
#endif
}";

const SPHERE: &str = "
uniform sampler2D tex;
uniform vec4 part;
uniform mat3 look;
uniform vec2 tan_half;
void main() {
    vec2 q = (part.xy + pos() * part.zw) * 2.0 - 1.0;
    vec3 d = look * normalize(vec3(q.x * tan_half.x, -q.y * tan_half.y, 1.0));
    vec2 uv = vec2(atan(d.x, d.z) / 6.2831853 + 0.5, 0.5 - asin(clamp(d.y, -1.0, 1.0)) / 3.14159265);
    vec3 c = cubic(tex, uv).rgb;
#if FILTERED
    outc = vec4(c, 1.0);
#else
    outc = vec4(dithered(c), 1.0);
#endif
}";

const EFFECTS: &str = "
uniform sampler2D tex;
uniform vec4 part;
uniform float time, sharpen, grain, vignette, wide;
const vec3 L = vec3(0.2126, 0.7152, 0.0722);
vec2 px;
vec3 at(vec2 uv) { return clamp(textureLod(tex, uv, 0.0).rgb, 0.0, 1.0); }
vec3 hue(vec3 c, float a) {
    vec3 k = vec3(0.57735);
    return c * cos(a) + cross(k, c) * sin(a) + k * dot(k, c) * (1.0 - cos(a));
}
float edges(vec2 uv, float s) {
    vec2 e = px * s;
    float a = dot(at(uv + vec2(-e.x, -e.y)), L), b = dot(at(uv + vec2(0.0, -e.y)), L), c = dot(at(uv + vec2(e.x, -e.y)), L);
    float d = dot(at(uv + vec2(-e.x, 0.0)), L), f = dot(at(uv + vec2(e.x, 0.0)), L);
    float g = dot(at(uv + vec2(-e.x, e.y)), L), h = dot(at(uv + vec2(0.0, e.y)), L), i = dot(at(uv + e), L);
    return length(vec2(c + 2.0 * f + i - a - 2.0 * d - g, g + 2.0 * h + i - a - 2.0 * b - c));
}
void main() {
    px = 1.0 / vec2(textureSize(tex, 0));
    vec2 p = pos() * px, full = part.xy + p * part.zw, uv = p;
#if DISTORT == 1
    uv += vec2(sin(uv.y * 38.0 + time * 2.3) + sin(uv.y * 17.0 - time * 1.7), cos(uv.x * 31.0 + time * 1.9) + cos(uv.x * 13.0 - time * 2.1)) * 0.0025;
#elif DISTORT == 2
    uv.x += sin(uv.y * 18.0 + time * 3.0) * 0.015;
#elif DISTORT == 3
    uv.x = uv.x > 0.5 ? 1.0 - uv.x : uv.x;
#elif DISTORT == 4
    vec2 k = (uv - 0.5) * vec2(wide, 1.0);
    float r = length(k), a = mod(atan(k.y, k.x), 1.04719755);
    a = abs(a - 0.52359878);
    uv = abs(fract((vec2(cos(a), sin(a)) * r / vec2(wide, 1.0) + 0.5) * 0.5) * 2.0 - 1.0);
#elif DISTORT == 5
    uv = fract(uv * 3.0);
#elif DISTORT == 6
    vec2 k = uv * 2.0 - 1.0;
    uv = k * (0.62 + 0.38 * dot(k, k) * 0.5) * 0.5 + 0.5;
#endif
    vec3 c = at(uv);
    if (sharpen > 0.0) {
        // Adapts to the contrast already there, so that edges get no halos.
        vec3 n = at(uv - vec2(0.0, px.y)), s = at(uv + vec2(0.0, px.y)), w = at(uv - vec2(px.x, 0.0)), e = at(uv + vec2(px.x, 0.0));
        vec3 lo = min(c, min(min(n, s), min(w, e))), hi = max(c, max(max(n, s), max(w, e)));
        vec3 k = -sqrt(clamp(min(lo, 1.0 - hi) / max(hi, 1e-4), 0.0, 1.0)) * mix(0.08, 0.2, sharpen) * min(sharpen * 4.0, 1.0);
        c = clamp((c + (n + s + w + e) * k) / (1.0 + 4.0 * k), 0.0, 1.0);
    }
    float l = dot(c, L);
#if LOOK == 1
    c = vec3(l);
#elif LOOK == 2
    c = vec3(dot(c, vec3(0.393, 0.769, 0.189)), dot(c, vec3(0.349, 0.686, 0.168)), dot(c, vec3(0.272, 0.534, 0.131)));
#elif LOOK == 3
    c = 1.0 - c;
#elif LOOK == 4
    c = floor(c * 4.999) / 4.0;
#elif LOOK == 5
    c = vec3(clamp(edges(uv, 1.0), 0.0, 1.0));
#elif LOOK == 6
    c = mix(vec3(l), (floor(c * 6.0) + 0.5) / 6.5, 1.25) * (1.0 - smoothstep(0.25, 0.7, edges(uv, 1.2)));
#elif LOOK == 7
    c = pow(c, vec3(0.92, 0.98, 1.1)) * vec3(1.04, 1.0, 0.9);
#elif LOOK == 8
    c = pow(c, vec3(1.08, 1.0, 0.92)) * vec3(0.92, 0.99, 1.05);
#elif LOOK == 9
    c = mix(vec3(l), c, 0.62) * vec3(0.95, 0.88, 0.74) + vec3(0.075, 0.055, 0.05);
    c *= 1.0 - 0.45 * smoothstep(0.45, 1.0, length((full - 0.5) * vec2(1.25, 1.15)));
#elif LOOK == 10
    c = clamp(hue(mix(vec3(l), c, 1.6), l * 6.0 + time * 1.2), 0.0, 1.0);
#elif LOOK == 11
    c = vec3(step(0.5, l));
#endif
    if (vignette > 0.0) c *= 1.0 - vignette * smoothstep(0.35, 0.95, length((full - 0.5) * vec2(1.2, 1.1)));
    if (grain > 0.0) {
        float g = hash(gl_FragCoord.xy + fract(time * 7.13) * 911.0) + hash(gl_FragCoord.yx + fract(time * 3.71) * 577.0) - 1.0;
        c += g * grain * 0.16 * (1.0 - 0.6 * l);
    }
    outc = vec4(dithered(c), 1.0);
}";

const IMAGE_VERTEX: &str = "
uniform vec4 rect;
out vec2 uv;
void main() {
    uv = vec2(float(gl_VertexID & 1), float((gl_VertexID >> 1) & 1));
    gl_Position = vec4(rect.xy + uv * rect.zw, 0.0, 1.0);
}";
const IMAGE: &str = "
in vec2 uv;
uniform sampler2D tex;
uniform float opacity;
void main() { outc = clamp(cubic(tex, uv), 0.0, 1.0) * opacity; }";

// ---------------------------------------------------------------- scaling

/// How much each source pixel counts for every output pixel along one axis.
#[derive(Debug)]
pub struct Weights {
    /// A multiple of four.
    pub taps: usize,
    pub first: Vec<i32>,
    pub w: Vec<f32>,
}

/// `n` output pixels, the first starting at `from` in source pixels, each `step` wide.
/// `sigma` blurs by that many source pixels.
pub fn weights(s: Scaler, n: usize, from: f64, step: f64, sigma: f64) -> Weights {
    let wide = step.max(1.0);
    let kernel = |x: f64| -> f64 {
        let x = x.abs();
        if sigma > 0.0 {
            let v = sigma * sigma + 0.25 * wide * wide;
            return (-x * x * wide * wide / (2.0 * v)).exp();
        }
        match s {
            Scaler::Bilinear => (1.0 - x).max(0.0),
            Scaler::Bicubic if x < 1.0 => 1.0 + x * x * (1.5 * x - 2.5),
            Scaler::Bicubic if x < 2.0 => 2.0 + x * (-4.0 + x * (2.5 - 0.5 * x)),
            Scaler::Lanczos if x < 1e-6 => 1.0,
            Scaler::Lanczos if x < 3.0 => {
                let p = std::f64::consts::PI * x;
                3.0 * p.sin() * (p / 3.0).sin() / (p * p)
            }
            _ => 0.0,
        }
    };
    let radius = match s {
        _ if sigma > 0.0 => 3.0 * (sigma * sigma + 0.25 * wide * wide).sqrt(),
        Scaler::Bilinear => wide,
        Scaler::Bicubic => 2.0 * wide,
        Scaler::Lanczos => 3.0 * wide,
    };
    let taps = ((2.0 * radius).ceil() as usize).next_multiple_of(4).min(1024);
    let mut o = Weights { taps, first: Vec::with_capacity(n), w: Vec::with_capacity(n * taps) };
    for i in 0..n {
        let c = from + (i as f64 + 0.5) * step;
        let first = (c - radius - 0.5).ceil();
        let at = o.w.len();
        o.w.extend((0..taps).map(|k| kernel((first + k as f64 + 0.5 - c) / wide) as f32));
        let sum: f32 = o.w[at..].iter().sum();
        o.w[at..].iter_mut().for_each(|w| *w /= sum);
        o.first.push(first as i32);
    }
    o
}

// ---------------------------------------------------------------- objects

struct Program {
    id: glow::Program,
    at: HashMap<&'static str, Option<glow::UniformLocation>>,
}

struct Target {
    tex: glow::Texture,
    fbo: glow::Framebuffer,
    size: (i32, i32),
    fmt: u32,
}

#[derive(Default)]
struct Planes {
    tex: Vec<glow::Texture>,
    shape: Vec<(i32, i32, u32)>,
}

#[derive(Clone)]
struct Meta {
    w: i32,
    h: i32,
    plan: Plan,
    color: Color,
}

#[derive(Clone, PartialEq)]
struct Key {
    picture: u64,
    place: Placement,
    q: Quality,
    area: (i32, i32),
}

pub struct Renderer {
    gl: Arc<glow::Context>,
    version: &'static str,
    /// Sixteen-bit textures; without them each value is split into two bytes.
    wide_textures: bool,
    float_targets: bool,
    max_size: i32,
    vao: glow::VertexArray,
    programs: HashMap<(bool, String), Program>,
    targets: [Option<Target>; 3],
    lut: [glow::Texture; 2],
    planes: [Planes; 2],
    cur: usize,
    meta: Option<Meta>,
    picture: u64,
    /// What the kept intermediate pictures show.
    done: Option<Key>,
    images: HashMap<u64, (glow::Texture, u64)>,
    tick: u64,
    scaler: ff::Scaler,
}

fn hue_matrix(deg: f32) -> Mat {
    let (s, c) = deg.to_radians().sin_cos();
    let l = [0.2126, 0.7152, 0.0722];
    let mut m = [0.0; 9];
    // The rotation of feColorMatrix, which keeps the brightness.
    let t = [[-0.2126, -0.7152, 0.9278], [0.143, 0.140, -0.283], [-0.7874, 0.7152, 0.0722]];
    for r in 0..3 {
        for k in 0..3 {
            let id = (r == k) as i32 as f32;
            m[r * 3 + k] = l[k] + c * (id - l[k]) + s * t[r][k];
        }
    }
    m
}

/// Brightness, contrast, saturation, hue and warmth as one matrix and offset.
fn adjust(f: &VideoFx) -> (Mat, [f32; 3]) {
    let l = [0.2126, 0.7152, 0.0722];
    let h = hue_matrix(f.hue);
    let warm = [1.0 + 0.18 * f.temperature, 1.0 + 0.02 * f.temperature, 1.0 - 0.22 * f.temperature];
    let mut m = [0.0; 9];
    for r in 0..3 {
        for c in 0..3 {
            let sat = (0..3).map(|k| (l[k] * (1.0 - f.saturation) + if k == r { f.saturation } else { 0.0 }) * h[k * 3 + c]).sum::<f32>();
            m[r * 3 + c] = sat * f.contrast * warm[r];
        }
    }
    (m, warm.map(|w| (0.5 - 0.5 * f.contrast) * w + f.brightness))
}

/// Notices that pictures take longer to draw than there is time for each.
#[derive(Default)]
pub struct Strain {
    fence: Option<Fence>,
    /// Near 20 if none of the last pictures was ready in time.
    late: f32,
}

/// Goes off when everything before it has been drawn.
struct Fence(glow::Fence);
// A name that only the thread with the context makes use of.
unsafe impl Send for Fence {}

impl Strain {
    /// Call it after every new picture. True once most of them were not finished before the next.
    pub fn too_much(&mut self, gl: &glow::Context) -> bool {
        let v = gl.version();
        if !(if v.is_embedded { v.major >= 3 } else { (v.major, v.minor) >= (3, 2) || gl.supported_extensions().contains("GL_ARB_sync") }) {
            return false;
        }
        if let Some(Fence(f)) = self.fence.take() {
            let r = unsafe { gl.client_wait_sync(f, 0, 0) };
            unsafe { gl.delete_sync(f) };
            let done = matches!(r, glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED);
            self.late = self.late * 0.95 + if done { 0.0 } else { 1.0 };
            if self.late > 12.0 {
                self.late = 0.0;
                return true;
            }
        }
        self.fence = unsafe { gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) }.ok().map(Fence);
        false
    }
}

impl Renderer {
    pub fn new(gl: Arc<glow::Context>) -> Result<Renderer, String> {
        let v = gl.version().clone();
        let ext = gl.supported_extensions();
        let has = |n: &str| ext.contains(n);
        if v.major < 3 {
            return Err(format!("the graphics driver only offers OpenGL {}.{}", v.major, v.minor));
        }
        let version = match (v.is_embedded, v.major, v.minor) {
            (true, ..) => "#version 300 es\nprecision highp float;\nprecision highp int;\nprecision highp sampler2D;\n",
            (_, 3, 0 | 1) => "#version 130\n",
            _ => "#version 150\n",
        };
        unsafe {
            let vao = gl.create_vertex_array()?;
            let lut = [gl.create_texture()?, gl.create_texture()?];
            Ok(Renderer {
                version,
                wide_textures: !v.is_embedded || has("GL_EXT_texture_norm16"),
                float_targets: !v.is_embedded || (v.major, v.minor) >= (3, 2) || has("GL_EXT_color_buffer_float") || has("GL_EXT_color_buffer_half_float"),
                max_size: gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE).max(2048),
                vao,
                programs: HashMap::new(),
                targets: [None, None, None],
                lut,
                planes: Default::default(),
                cur: 0,
                meta: None,
                picture: 0,
                done: None,
                images: HashMap::new(),
                tick: 0,
                scaler: ff::Scaler::default(),
                gl,
            })
        }
    }

    /// The graphics card and driver, for the information page.
    pub fn driver(&self) -> String {
        unsafe { format!("{}, OpenGL {}", self.gl.get_parameter_string(glow::RENDERER), self.gl.get_parameter_string(glow::VERSION)) }
    }

    pub fn has_picture(&self) -> bool {
        self.meta.is_some()
    }
    /// Size of the picture as stored.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.meta.as_ref().map(|m| (m.w as u32, m.h as u32))
    }
    pub fn is_hdr(&self) -> bool {
        self.meta.as_ref().is_some_and(|m| m.color.hdr())
    }
    pub fn forget(&mut self) {
        self.meta = None;
        self.done = None;
    }

    // ------------------------------------------------------------ upload

    fn setup_texture(&self, t: glow::Texture, smooth: bool) {
        let f = if smooth { glow::LINEAR } else { glow::NEAREST } as i32;
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(t));
            for (k, v) in [(glow::TEXTURE_MIN_FILTER, f), (glow::TEXTURE_MAG_FILTER, f), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32)] {
                self.gl.tex_parameter_i32(glow::TEXTURE_2D, k, v);
            }
        }
    }

    /// Texture format, pixel format and type for a plane.
    fn format(&self, channels: u8, bytes: u8) -> (u32, u32, u32) {
        let (channels, bytes) = if bytes == 2 && !self.wide_textures { (channels * 2, 1) } else { (channels, bytes) };
        let i = channels as usize - 1;
        let fmt = [glow::RED, glow::RG, glow::RGB, glow::RGBA][i];
        if bytes == 1 { ([glow::R8, glow::RG8, glow::RGB8, glow::RGBA8][i], fmt, glow::UNSIGNED_BYTE) } else { ([glow::R16, glow::RG16, glow::RGB16, glow::RGBA16][i], fmt, glow::UNSIGNED_SHORT) }
    }

    /// Takes over a new picture.
    pub fn upload(&mut self, f: &Frame) -> Result<(), String> {
        let (w, h) = (f.width(), f.height());
        let mut plan = pixfmt::plan(f.pix_fmt());
        // Too large for this card, or a layout it cannot take.
        let k = (self.max_size as f64 / w.max(h) as f64).min(1.0);
        let split = !self.wide_textures && plan.is_some_and(|p| p.planes[..p.count].iter().any(|p| p.bytes == 2 && p.channels > 2));
        let upside_down = (0..4).any(|i| f.raw().linesize[i] < 0);
        let converted;
        let mut f = f;
        if k < 1.0 || split || upside_down || plan.is_none() {
            let to = if split { sys::AVPixelFormat::AV_PIX_FMT_RGBA } else { pixfmt::substitute(f.pix_fmt()) };
            converted = self.scaler.convert(f, to, ((w as f64 * k) as i32).max(1), ((h as f64 * k) as i32).max(1), ff::SWS_BICUBIC).map_err(|e| e.to_string())?;
            f = &converted;
            plan = pixfmt::plan(to);
        }
        let plan = plan.ok_or("this kind of picture cannot be shown")?;
        let (w, h) = (f.width(), f.height());
        let gl = self.gl.clone();
        // Two sets of textures, so that the card can still read the last picture.
        self.cur ^= 1;
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            for i in 0..plan.count {
                let p = plan.planes[i];
                if p.channels == 0 {
                    continue;
                }
                let (pw, ph) = (pixfmt::subsampled(w, p.sx), pixfmt::subsampled(h, p.sy));
                let (internal, fmt, ty) = self.format(p.channels, p.bytes);
                if self.planes[self.cur].tex.len() <= i {
                    let t = gl.create_texture()?;
                    self.setup_texture(t, true);
                    self.planes[self.cur].tex.push(t);
                    self.planes[self.cur].shape.push((0, 0, 0));
                }
                let set = &mut self.planes[self.cur];
                gl.bind_texture(glow::TEXTURE_2D, Some(set.tex[i]));
                if set.shape[i] != (pw, ph, internal) {
                    gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, pw, ph, 0, fmt, ty, PixelUnpackData::Slice(None));
                    set.shape[i] = (pw, ph, internal);
                }
                let Some((data, stride)) = f.plane(i, ph as usize) else { return Err("the picture is incomplete".into()) };
                let px = p.channels as usize * p.bytes as usize;
                let row = stride / px;
                // The stride has to be a whole number of pixels, or be made up by the alignment.
                match [8, 4, 2, 1].into_iter().find(|a| (row * px).next_multiple_of(*a) == stride) {
                    Some(a) => {
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, a as i32);
                        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, row as i32);
                        gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, pw, ph, fmt, ty, PixelUnpackData::Slice(Some(data)));
                    }
                    None => {
                        let n = pw as usize * px;
                        let tight: Vec<u8> = (0..ph as usize).flat_map(|y| data[y * stride..][..n].iter().copied()).collect();
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
                        gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, pw, ph, fmt, ty, PixelUnpackData::Slice(Some(&tight)));
                    }
                }
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }
        self.picture += 1;
        self.meta = Some(Meta { w, h, plan, color: Color::of(f, &plan) });
        Ok(())
    }

    // ------------------------------------------------------------ programs

    fn program(&mut self, fragment: String, image: bool) -> Option<glow::Program> {
        let key = (image, fragment);
        if let Some(p) = self.programs.get(&key) {
            unsafe { self.gl.use_program(Some(p.id)) };
            return Some(p.id);
        }
        let gl = &self.gl;
        let begun = std::time::Instant::now();
        let build = || unsafe {
            let id = gl.create_program()?;
            for (kind, src) in [(glow::VERTEX_SHADER, if image { IMAGE_VERTEX } else { VERTEX }), (glow::FRAGMENT_SHADER, key.1.as_str())] {
                let s = gl.create_shader(kind)?;
                // Definitions have to follow the version line.
                gl.shader_source(s, &format!("{}{src}", self.version));
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    return Err(gl.get_shader_info_log(s));
                }
                gl.attach_shader(id, s);
                gl.delete_shader(s);
            }
            gl.link_program(id);
            if gl.get_program_link_status(id) { Ok(id) } else { Err(gl.get_program_info_log(id)) }
        };
        match build() {
            Ok(id) => {
                unsafe { gl.use_program(Some(id)) };
                log::debug!("built a program for drawing in {:.1} ms", begun.elapsed().as_secs_f64() * 1000.0);
                self.programs.insert(key, Program { id, at: HashMap::new() });
                Some(id)
            }
            Err(e) => {
                log::error!("shader: {e}");
                None
            }
        }
    }

    /// Sets a value of the program in use.
    fn set(&mut self, p: glow::Program, name: &'static str, v: Value) {
        let gl = self.gl.clone();
        let Some(p) = self.programs.values_mut().find(|x| x.id == p) else { return };
        let id = p.id;
        let l = p.at.entry(name).or_insert_with(|| unsafe { gl.get_uniform_location(id, name) }).clone();
        let l = l.as_ref();
        unsafe {
            match v {
                Value::I(v) => gl.uniform_1_i32(l, v),
                Value::F(v) => gl.uniform_1_f32(l, v),
                Value::V2(v) => gl.uniform_2_f32(l, v[0], v[1]),
                Value::V3(v) => gl.uniform_3_f32(l, v[0], v[1], v[2]),
                Value::V4(v) => gl.uniform_4_f32(l, v[0], v[1], v[2], v[3]),
                // Rows first here, columns first there.
                Value::M(m) => gl.uniform_matrix_3_f32_slice(l, false, &[m[0], m[3], m[6], m[1], m[4], m[7], m[2], m[5], m[8]]),
            }
        }
    }

    fn bind(&self, unit: u32, t: glow::Texture) {
        unsafe {
            self.gl.active_texture(glow::TEXTURE0 + unit);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(t));
        }
    }

    /// Makes intermediate picture `i` the target.
    fn target(&mut self, i: usize, w: i32, h: i32, fmt: u32) -> Result<(), String> {
        let gl = self.gl.clone();
        unsafe {
            if self.targets[i].is_none() {
                let (tex, fbo) = (gl.create_texture()?, gl.create_framebuffer()?);
                self.targets[i] = Some(Target { tex, fbo, size: (0, 0), fmt: 0 });
            }
            let t = self.targets[i].as_mut().unwrap();
            if t.size != (w, h) || t.fmt != fmt {
                (t.size, t.fmt) = ((w, h), fmt);
                let (tex, fbo) = (t.tex, t.fbo);
                gl.active_texture(glow::TEXTURE0);
                self.setup_texture(tex, true);
                let ty = match fmt {
                    glow::RGBA16F => glow::HALF_FLOAT,
                    glow::RGB10_A2 => glow::UNSIGNED_INT_2_10_10_10_REV,
                    _ => glow::UNSIGNED_BYTE,
                };
                gl.tex_image_2d(glow::TEXTURE_2D, 0, fmt as i32, w, h, 0, glow::RGBA, ty, PixelUnpackData::Slice(None));
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
                let st = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                if st != glow::FRAMEBUFFER_COMPLETE {
                    self.targets[i].as_mut().unwrap().size = (0, 0);
                    return Err(format!("the graphics card refused a picture of {w}×{h} ({st:#x})"));
                }
            } else {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(t.fbo));
            }
        }
        Ok(())
    }

    fn triangle(&mut self, p: glow::Program, view: [i32; 4], up: bool) {
        self.set(p, "view", Value::V4(view.map(|v| v as f32)));
        self.set(p, "up", Value::F(up as i32 as f32));
        unsafe {
            self.gl.viewport(view[0], view[1], view[2], view[3]);
            self.gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    /// The conversion shader. `exact` reads pixels one to one; `last` draws to the screen.
    fn convert_source(&self, m: &Meta, q: &Quality, exact: bool, linear: bool, last: bool) -> String {
        let (p, c) = (&m.plan, &m.color);
        let mut s = String::from(HEAD);
        s += &format!("#define TONE {}\n", match q.tone_map {
            ToneMap::Bt2390 => 0,
            ToneMap::Hable => 1,
            ToneMap::Reinhard => 2,
            ToneMap::Clip => 3,
        });
        s += CUBIC;
        if c.hdr() {
            s += HDR;
        }
        if c.gamut.is_some() || c.hdr() {
            s += FIT;
        }
        if q.deband {
            s += DEBAND;
        }
        s += "uniform sampler2D p0, p1, p2, p3;\nuniform vec4 turn, grid, chroma;\nuniform vec2 shift, full;\nuniform mat3 m, gamut, adjust;\nuniform vec3 b, adjust_by;\nuniform float gamma;\n";
        s += "vec4 source(vec2 s) {\n    vec2 y = s / full, c = (s + chroma.zw) * chroma.xy;\n";
        // Fine colour detail is only worth the effort while pictures are small.
        let smooth = !q.fast && q.scaler != Scaler::Bilinear && m.w as i64 * m.h as i64 <= 1920 * 1200;
        for i in 0..p.count {
            let pl = p.planes[i];
            let sub = pl.sx > 0 || pl.sy > 0;
            let read = match (sub, exact) {
                (false, true) => format!("texelFetch(p{i}, ivec2(s), 0)"),
                (false, false) => format!("texture(p{i}, y)"),
                (true, _) if smooth => format!("cubic(p{i}, c)"),
                (true, _) => format!("texture(p{i}, c)"),
            };
            s += &format!("    vec4 t{i} = {read};\n");
            if q.deband {
                s += &format!("    t{i} = even(p{i}, {}, t{i});\n", if sub { "c" } else { "y" });
            }
        }
        let part = |k: usize| {
            let (pl, ch) = p.map[k];
            if pl < 0 {
                return None;
            }
            Some(if p.planes[pl as usize].bytes == 2 && !self.wide_textures {
                format!("dot(t{pl}.{}, vec2(0.0038910506, 0.9961089494))", ["xy", "zw"][ch as usize])
            } else {
                format!("t{pl}.{}", ["x", "y", "z", "w"][ch as usize])
            })
        };
        let k = p.scale;
        let y = part(0).unwrap();
        let v = match (part(1), part(2)) {
            (Some(u), Some(v)) => format!("vec3({y}, {u}, {v}) * {k:.9}"),
            // Grey: neutral colour differences.
            _ => format!("vec3({y} * {k:.9}, vec2({:.9}))", (128u32 << (p.depth - 8)) as f32 / ((1u32 << p.depth) - 1) as f32),
        };
        let a = part(3).filter(|_| p.alpha).map_or("1.0".into(), |a| format!("{a} * {k:.9}"));
        s += &format!("    vec3 v = m * ({v}) + b;\n    return vec4(v, {a});\n}}\n");
        // From stored values to what the screen should show.
        s += "vec3 finish(vec3 c) {\n";
        let mut is_linear = false;
        if c.hdr() {
            s += if c.transfer == Transfer::Pq { "    c = pq_nits(c);\n" } else { "    c = hlg_nits(c);\n" };
            s += "    float n = max(c.r, max(c.g, c.b));\n    if (n > 1e-4) c *= tone(n) / n / white;\n";
            is_linear = true;
        } else if c.gamut.is_some() {
            s += "    c = pow(clamp(c, 0.0, 1.0), vec3(2.2));\n";
            is_linear = true;
        }
        if c.gamut.is_some() {
            s += "    c = gamut * c;\n";
        }
        if is_linear {
            s += "    c = fit(c);\n";
        }
        if q.adjusted() {
            if std::mem::take(&mut is_linear) {
                s += "    c = pow(c, vec3(1.0 / 2.2));\n";
            }
            s += "    c = pow(clamp(adjust * clamp(c, 0.0, 1.0) + adjust_by, 0.0, 1.0), vec3(gamma));\n";
        }
        match (is_linear, linear) {
            (true, false) => s += "    c = pow(c, vec3(1.0 / 2.2));\n",
            (false, true) => s += "    c = pow(clamp(c, 0.0, 1.0), vec3(2.2));\n",
            _ => {}
        }
        s += "    return c;\n}\nvoid main() {\n    vec2 q = grid.xy + pos() * grid.zw;\n    vec2 s = vec2(dot(turn.xy, q), dot(turn.zw, q)) + shift;\n    vec4 v = source(s);\n    vec3 c = finish(v.rgb);\n";
        let eye = match q.fx.stereo3d {
            Stereo3d::SbsAnaglyph => Some("vec2(full.x * 0.5, 0.0)"),
            Stereo3d::TabAnaglyph => Some("vec2(0.0, full.y * 0.5)"),
            _ => None,
        };
        if let Some(e) = eye {
            // Dubois' matrices, made for red and cyan glasses.
            s += &format!(
                "    vec3 r = finish(source(s + {e}).rgb);\n    c = clamp(vec3(dot(c, vec3(0.456, 0.500, 0.176)) + dot(r, vec3(-0.043, -0.088, -0.002)), dot(c, vec3(-0.040, -0.038, -0.016)) + dot(r, vec3(0.378, 0.734, -0.018)), dot(c, vec3(-0.015, -0.021, -0.005)) + dot(r, vec3(-0.072, -0.113, 1.226))), 0.0, 1.0);\n"
            );
        }
        s += if last { "    outc = vec4(dithered(c * clamp(v.a, 0.0, 1.0)), 1.0);\n}" } else { "    outc = vec4(c * clamp(v.a, 0.0, 1.0), 1.0);\n}" };
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn convert(&mut self, m: &Meta, place: &Placement, q: &Quality, from: [f64; 2], step: [f64; 2], exact: bool, linear: bool, last: bool, view: [i32; 4], up: bool) {
        let src = self.convert_source(m, q, exact, linear, last);
        let Some(p) = self.program(src, false) else { return };
        let (w, h) = (m.w as f32, m.h as f32);
        // From the picture as shown to the picture as stored.
        let (mut turn, mut shift) = match place.turns % 4 {
            0 => ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0]),
            1 => ([0.0, 1.0, -1.0, 0.0], [0.0, h]),
            2 => ([-1.0, 0.0, 0.0, -1.0], [w, h]),
            _ => ([0.0, -1.0, 1.0, 0.0], [w, 0.0]),
        };
        let (ow, oh) = if place.turns % 2 == 1 { (h, w) } else { (w, h) };
        if place.flip_h {
            shift = [shift[0] + turn[0] * ow, shift[1] + turn[2] * ow];
            (turn[0], turn[2]) = (-turn[0], -turn[2]);
        }
        if place.flip_v {
            shift = [shift[0] + turn[1] * oh, shift[1] + turn[3] * oh];
            (turn[1], turn[3]) = (-turn[1], -turn[3]);
        }
        let set = &self.planes[self.cur];
        let tex: Vec<_> = set.tex.iter().take(m.plan.count).copied().collect();
        let c = m.plan.planes[m.plan.map[1].0.max(0) as usize];
        let (kx, ky) = ((1u32 << c.sx) as f32, (1u32 << c.sy) as f32);
        let (cw, ch) = (pixfmt::subsampled(m.w, c.sx) as f32, pixfmt::subsampled(m.h, c.sy) as f32);
        for (i, t) in tex.iter().enumerate() {
            self.bind(i as u32, *t);
            self.set(p, ["p0", "p1", "p2", "p3"][i], Value::I(i as i32));
        }
        self.set(p, "turn", Value::V4(turn));
        self.set(p, "shift", Value::V2(shift));
        self.set(p, "full", Value::V2([w, h]));
        self.set(p, "grid", Value::V4([from[0] as f32, from[1] as f32, step[0] as f32, step[1] as f32]));
        self.set(p, "chroma", Value::V4([1.0 / (kx * cw), 1.0 / (ky * ch), m.color.chroma[0], m.color.chroma[1]]));
        self.set(p, "m", Value::M(m.color.m));
        self.set(p, "b", Value::V3(m.color.b));
        if let Some(g) = m.color.gamut {
            self.set(p, "gamut", Value::M(g));
        }
        if m.color.hdr() {
            self.set(p, "peak", Value::F(m.color.peak));
            self.set(p, "white", Value::F(q.sdr_white.clamp(50.0, 1000.0)));
        }
        if q.adjusted() {
            let (a, by) = adjust(&q.fx);
            self.set(p, "adjust", Value::M(a));
            self.set(p, "adjust_by", Value::V3(by));
            self.set(p, "gamma", Value::F(1.0 / q.fx.gamma.clamp(0.1, 10.0)));
        }
        if q.deband {
            self.set(p, "seed", Value::F((self.picture % 251) as f32 * 3.1));
            self.set(p, "band", Value::F(0.004 / m.plan.scale));
        }
        self.triangle(p, view, up);
    }

    /// Scales intermediate picture `from` along one axis.
    fn scale(&mut self, from: usize, across: bool, w: &Weights, origin: i32, linear: bool, last: bool, view: [i32; 4], up: bool) {
        let src = format!("{HEAD}#define LAST {}\n#define LINEAR {}\n{SCALE}", last as i32, linear as i32);
        let Some(p) = self.program(src, false) else { return };
        let t = self.targets[from].as_ref().unwrap();
        let (tex, size) = (t.tex, t.size);
        let n = w.first.len();
        let rows = 1 + w.taps / 4;
        let mut data = vec![0f32; n * rows * 4];
        for i in 0..n {
            data[i * 4] = (w.first[i] - origin) as f32;
            for k in 0..w.taps {
                data[((1 + k / 4) * n + i) * 4 + k % 4] = w.w[i * w.taps + k];
            }
        }
        let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 4) };
        let lut = self.lut[across as usize];
        unsafe {
            self.gl.active_texture(glow::TEXTURE1);
            self.setup_texture(lut, false);
            self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            self.gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA32F as i32, n as i32, rows as i32, 0, glow::RGBA, glow::FLOAT, PixelUnpackData::Slice(Some(bytes)));
        }
        self.bind(0, tex);
        self.set(p, "tex", Value::I(0));
        self.set(p, "lut", Value::I(1));
        self.set(p, "taps", Value::I(w.taps as i32));
        self.set(p, "last", Value::I(if across { size.0 } else { size.1 } - 1));
        self.set(p, "across", Value::I(across as i32));
        self.triangle(p, view, up);
    }

    // ------------------------------------------------------------ drawing

    /// Draws the picture into the framebuffer in use. `area` is the part of it that `place`
    /// refers to: left, bottom, width and height in pixels.
    pub fn draw(&mut self, area: [i32; 4], place: &Placement, q: &Quality, time: f32) {
        self.draw_to(area, place, q, time, true);
    }

    fn draw_to(&mut self, area: [i32; 4], place: &Placement, q: &Quality, time: f32, up: bool) {
        let Some(m) = self.meta.clone() else { return };
        let gl = self.gl.clone();
        let screen = unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.vao));
            gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING)
        };
        if let Err(e) = self.passes(&m, area, place, q, time, up, screen) {
            log::error!("cannot draw the picture: {e}");
        }
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_vertex_array(None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn passes(&mut self, m: &Meta, area: [i32; 4], place: &Placement, q: &Quality, time: f32, up: bool, screen: Option<glow::Framebuffer>) -> Result<(), String> {
        let r = place.rect;
        let (x0, y0) = (r[0].round() as i32, r[1].round() as i32);
        let (x1, y1) = (((r[0] + r[2]).round() as i32).max(x0 + 1), ((r[1] + r[3]).round() as i32).max(y0 + 1));
        // The part that can be seen.
        let (vx0, vy0, vx1, vy1) = (x0.max(0), y0.max(0), x1.min(area[2]), y1.min(area[3]));
        if vx1 <= vx0 || vy1 <= vy0 {
            return Ok(());
        }
        let (vw, vh) = (vx1 - vx0, vy1 - vy0);
        let view = [area[0] + vx0, if up { area[1] + area[3] - vy1 } else { area[1] + vy0 }, vw, vh];
        let part = [(vx0 - x0) as f32 / (x1 - x0) as f32, (vy0 - y0) as f32 / (y1 - y0) as f32, vw as f32 / (x1 - x0) as f32, vh as f32 / (y1 - y0) as f32];
        let effects = q.effects();
        let key = Key { picture: self.picture, place: *place, q: q.clone(), area: (area[2], area[3]) };
        let kept = self.done.as_ref() == Some(&key);
        let deep = if self.float_targets { glow::RGBA16F } else { glow::RGB10_A2 };
        let to_screen = |s: &Self| unsafe { s.gl.bind_framebuffer(glow::FRAMEBUFFER, screen) };
        let (ow, oh) = if place.turns % 2 == 1 { (m.h, m.w) } else { (m.w, m.h) };

        if let Some(look) = place.sphere {
            if !kept {
                self.target(0, ow, oh, glow::RGB10_A2)?;
                self.convert(m, &Placement { crop: [0.0, 0.0, 1.0, 1.0], ..*place }, q, [0.0; 2], [1.0; 2], true, false, false, [0, 0, ow, oh], false);
                // The left and right edges meet behind the viewer.
                unsafe { self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32) };
                self.done = Some(key);
            }
            if effects {
                self.target(2, vw, vh, deep)?;
            } else {
                to_screen(self);
            }
            let src = format!("{HEAD}{CUBIC}#define FILTERED {}\n{SPHERE}", effects as i32);
            let Some(p) = self.program(src, false) else { return Ok(()) };
            let tex = self.targets[0].as_ref().unwrap().tex;
            self.bind(0, tex);
            unsafe { self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32) };
            let [yaw, pitch, roll, fov] = look.map(f32::to_radians);
            let t = (fov.clamp(0.1, 3.0) / 2.0).tan();
            let wide = (x1 - x0) as f32 / (y1 - y0) as f32;
            let ((sy, cy), (sp, cp), (sr, cr)) = (yaw.sin_cos(), (-pitch).sin_cos(), roll.sin_cos());
            // Roll, then pitch, then yaw.
            let look = [cy * cr + sy * sp * sr, -cy * sr + sy * sp * cr, sy * cp, cp * sr, cp * cr, -sp, -sy * cr + cy * sp * sr, sy * sr + cy * sp * cr, cy * cp];
            self.set(p, "tex", Value::I(0));
            self.set(p, "look", Value::M(look));
            self.set(p, "tan_half", Value::V2([t, t / wide]));
            self.set(p, "part", Value::V4([part[0], part[1], 1.0 / (x1 - x0) as f32, 1.0 / (y1 - y0) as f32]));
            self.triangle(p, if effects { [0, 0, vw, vh] } else { view }, up && !effects);
            if effects {
                to_screen(self);
                self.effects(q, time, part, wide, view, up);
            }
            return Ok(());
        }

        let c = [place.crop[0] as f64 * ow as f64, place.crop[1] as f64 * oh as f64, place.crop[2] as f64 * ow as f64, place.crop[3] as f64 * oh as f64];
        let step = [(c[2] - c[0]) / (x1 - x0) as f64, (c[3] - c[1]) / (y1 - y0) as f64];
        let from = [c[0] + (vx0 - x0) as f64 * step[0], c[1] + (vy0 - y0) as f64 * step[1]];
        let whole = step.iter().all(|s| (s - 1.0).abs() < 1e-9) && from.iter().all(|f| (f - f.round()).abs() < 1e-6);
        let quick = q.fast || q.scaler == Scaler::Bilinear && step.iter().all(|s| *s <= 2.001);
        let blur = q.fx.blur > 0.0;
        if (whole || quick) && !blur {
            // One pass is enough.
            if !effects {
                to_screen(self);
                self.convert(m, place, q, from, step, whole, false, true, view, up);
                return Ok(());
            }
            if !kept {
                self.target(2, vw, vh, deep)?;
                self.convert(m, place, q, from, step, whole, false, false, [0, 0, vw, vh], false);
                self.done = Some(key);
            }
        } else {
            // Shrinking is only right on linear light; enlarging looks better without.
            let linear = step[0].max(step[1]) > 1.05 && self.float_targets && !blur;
            let sigma = q.fx.blur as f64 * 0.012 * oh as f64;
            let wx = weights(q.scaler, vw as usize, from[0], step[0], sigma);
            let wy = weights(q.scaler, vh as usize, from[1], step[1], sigma);
            // The source pixels these need, but none outside the crop.
            let span = |w: &Weights, a: f64, b: f64| {
                let (a, b) = (a.floor() as i32, b.ceil() as i32);
                let lo = w.first[0].clamp(a, b - 1);
                (lo, (w.first[w.first.len() - 1] + w.taps as i32).clamp(lo + 1, b))
            };
            let (sx0, sx1) = span(&wx, c[0], c[2].min(ow as f64));
            let (sy0, sy1) = span(&wy, c[1], c[3].min(oh as f64));
            let (rw, rh) = (sx1 - sx0, sy1 - sy0);
            if !kept {
                let fmt = if linear || (m.plan.depth > 8 && self.float_targets) { deep } else { glow::RGB10_A2 };
                self.target(0, rw, rh, fmt)?;
                self.convert(m, place, q, [sx0 as f64, sy0 as f64], [1.0; 2], true, linear, false, [0, 0, rw, rh], false);
                self.target(1, vw, rh, deep)?;
                self.scale(0, true, &wx, sx0, linear, false, [0, 0, vw, rh], false);
            }
            if effects {
                if !kept {
                    self.target(2, vw, vh, deep)?;
                    self.scale(1, false, &wy, sy0, linear, true, [0, 0, vw, vh], false);
                }
            } else {
                to_screen(self);
                self.scale(1, false, &wy, sy0, linear, true, view, up);
            }
            self.done = Some(key);
        }
        if effects {
            to_screen(self);
            self.effects(q, time, part, (x1 - x0) as f32 / (y1 - y0) as f32, view, up);
        }
        Ok(())
    }

    fn effects(&mut self, q: &Quality, time: f32, part: [f32; 4], wide: f32, view: [i32; 4], up: bool) {
        let look = Look::ALL.iter().position(|l| *l == q.fx.look).unwrap_or(0);
        let distort = Distort::ALL.iter().position(|d| *d == q.fx.distort).unwrap_or(0);
        let src = format!("{HEAD}#define LOOK {look}\n#define DISTORT {distort}\n{EFFECTS}");
        let Some(p) = self.program(src, false) else { return };
        let tex = self.targets[2].as_ref().unwrap().tex;
        self.bind(0, tex);
        self.set(p, "tex", Value::I(0));
        self.set(p, "part", Value::V4(part));
        self.set(p, "time", Value::F(time));
        self.set(p, "sharpen", Value::F(q.fx.sharpen));
        self.set(p, "grain", Value::F(q.fx.grain));
        self.set(p, "vignette", Value::F(q.fx.vignette));
        self.set(p, "wide", Value::F(wide));
        self.triangle(p, view, up);
    }

    /// Lays subtitles and logos over the picture. `lift` moves dialogue up by that many pixels.
    pub fn draw_images(&mut self, area: [i32; 4], images: &[Image], lift: f32) {
        self.images_to(area, images, lift, true);
    }

    fn images_to(&mut self, area: [i32; 4], images: &[Image], lift: f32, up: bool) {
        self.tick += 1;
        if !images.is_empty() {
            let gl = self.gl.clone();
            unsafe {
                gl.disable(glow::SCISSOR_TEST);
                gl.enable(glow::BLEND);
                gl.blend_equation(glow::FUNC_ADD);
                gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
                gl.bind_vertex_array(Some(self.vao));
                gl.viewport(area[0], area[1], area[2], area[3]);
            }
            let Some(p) = self.program(format!("{HEAD}{CUBIC}{IMAGE}"), true) else { return };
            self.set(p, "tex", Value::I(0));
            for i in images {
                let (w, h) = (i.size.0 as i32, i.size.1 as i32);
                if w == 0 || h == 0 || w > self.max_size || h > self.max_size || i.rgba.len() < (w * h * 4) as usize {
                    continue;
                }
                let tex = match self.images.get_mut(&i.key) {
                    Some(t) => {
                        t.1 = self.tick;
                        t.0
                    }
                    None => unsafe {
                        let Ok(t) = gl.create_texture() else { continue };
                        gl.active_texture(glow::TEXTURE0);
                        self.setup_texture(t, true);
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, PixelUnpackData::Slice(Some(&i.rgba)));
                        self.images.insert(i.key, (t, self.tick));
                        t
                    },
                };
                self.bind(0, tex);
                let [x, mut y, w, h] = i.rect;
                if i.floor.is_some() {
                    y -= lift.round();
                }
                let (aw, ah) = (area[2] as f32, area[3] as f32);
                let mut r = [x / aw * 2.0 - 1.0, 1.0 - y / ah * 2.0, w / aw * 2.0, -h / ah * 2.0];
                if !up {
                    (r[1], r[3]) = (-r[1], -r[3]);
                }
                self.set(p, "rect", Value::V4(r));
                self.set(p, "opacity", Value::F(i.opacity));
                unsafe { gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4) };
            }
            unsafe {
                gl.disable(glow::BLEND);
                gl.bind_vertex_array(None);
            }
        }
        let tick = self.tick;
        let gl = &self.gl;
        self.images.retain(|_, (t, used)| {
            let keep = *used + 4 > tick;
            if !keep {
                unsafe { gl.delete_texture(*t) };
            }
            keep
        });
    }

    /// The picture as it would look at `w`×`h` pixels, in RGBA from the top left. `over` was laid
    /// out for a picture shown at `seen`.
    pub fn capture(&mut self, w: u32, h: u32, place: &Placement, q: &Quality, time: f32, over: &[Image], seen: [f32; 4]) -> Option<Vec<u8>> {
        let (w, h) = (w.min(self.max_size as u32).max(1) as i32, h.min(self.max_size as u32).max(1) as i32);
        self.meta.as_ref()?;
        let gl = self.gl.clone();
        let mut out = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let screen = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let (tex, fbo) = (gl.create_texture().ok()?, gl.create_framebuffer().ok()?);
            gl.active_texture(glow::TEXTURE0);
            self.setup_texture(tex, true);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, PixelUnpackData::Slice(None));
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.disable(glow::SCISSOR_TEST);
            gl.clear(glow::COLOR_BUFFER_BIT);
            let p = Placement { rect: [0.0, 0.0, w as f32, h as f32], ..*place };
            self.draw_to([0, 0, w, h], &p, q, time, false);
            let (kx, ky) = (w as f32 / seen[2].max(1.0), h as f32 / seen[3].max(1.0));
            let over: Vec<Image> = over.iter().map(|i| Image { rect: [(i.rect[0] - seen[0]) * kx, (i.rect[1] - seen[1]) * ky, i.rect[2] * kx, i.rect[3] * ky], ..i.clone() }).collect();
            self.images_to([0, 0, w, h], &over, 0.0, false);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut out)));
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
            gl.delete_framebuffer(fbo);
            gl.delete_texture(tex);
        }
        self.done = None;
        out.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        Some(out)
    }

    /// Frees everything; the context has to be current.
    pub fn destroy(&mut self) {
        let gl = self.gl.clone();
        unsafe {
            for (_, p) in self.programs.drain() {
                gl.delete_program(p.id);
            }
            for t in self.targets.iter_mut().filter_map(Option::take) {
                gl.delete_framebuffer(t.fbo);
                gl.delete_texture(t.tex);
            }
            for t in self.planes.iter_mut().flat_map(|p| std::mem::take(p).tex) {
                gl.delete_texture(t);
            }
            for (_, (t, _)) in self.images.drain() {
                gl.delete_texture(t);
            }
            for t in self.lut {
                gl.delete_texture(t);
            }
            gl.delete_vertex_array(self.vao);
        }
        self.meta = None;
        self.done = None;
    }
}

enum Value {
    I(i32),
    F(f32),
    V2([f32; 2]),
    V3([f32; 3]),
    V4([f32; 4]),
    M(Mat),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_reproduce_a_ramp() {
        // Any decent filter leaves a straight line straight.
        for s in [Scaler::Bilinear, Scaler::Bicubic, Scaler::Lanczos] {
            for (n, src) in [(300usize, 100.0), (100, 100.0), (37, 100.0), (1000, 333.0)] {
                let step = src / n as f64;
                let w = weights(s, n, 0.0, step, 0.0);
                for i in 0..n {
                    let c = (i as f64 + 0.5) * step - 0.5;
                    let sum: f64 = w.w[i * w.taps..][..w.taps].iter().map(|w| *w as f64).sum();
                    let v: f64 = (0..w.taps).map(|k| w.w[i * w.taps + k] as f64 * (w.first[i] + k as i32) as f64).sum();
                    assert!((sum - 1.0).abs() < 1e-5);
                    let tolerance = if s == Scaler::Lanczos || step > 1.0 { 0.02 } else { 0.004 } * step.max(1.0) + 1e-4;
                    assert!((v - c).abs() < tolerance, "{s:?} {n} at {i}: {v} instead of {c}");
                }
            }
        }
    }

    #[test]
    fn unscaled_pixels_are_untouched() {
        for s in [Scaler::Bilinear, Scaler::Bicubic, Scaler::Lanczos] {
            let w = weights(s, 10, 5.0, 1.0, 0.0);
            for i in 0..10 {
                for k in 0..w.taps {
                    let want = (w.first[i] + k as i32 == 5 + i as i32) as i32 as f32;
                    assert!((w.w[i * w.taps + k] - want).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn neutral_adjustment_changes_nothing() {
        let (m, b) = adjust(&VideoFx::default());
        for (i, v) in m.iter().enumerate() {
            assert!((v - (i % 4 == 0) as i32 as f32).abs() < 1e-3, "{m:?}");
        }
        assert!(b.iter().all(|v| v.abs() < 1e-6));
    }
}
