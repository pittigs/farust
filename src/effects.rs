//! Phase 40 — Forged Alliance effect blueprints (`effects.scd`), `EffectTemplates.lua`
//! data-driven weapon/event mapping, curve evaluator, and VFX texture array loader.
//!
//! Purely render-side: never alters simulation state or determinism.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::blueprint::{self, Value};
use crate::dds_decode::{RgbaImage, decode_dds_rgba8, resize_rgba_bilinear};
use crate::jobs::{default_thread_count, par_map_ordered};
use crate::scd;

pub mod sprites;

/// Maximum sprite layers packed into the GPU `texture_2d_array` (wgpu default limit = 256).
pub const MAX_VFX_TEX_LAYERS: usize = 256;
/// Uniform tile edge size for each layer in the GPU VFX texture array.
pub const VFX_TEX_SIZE: u32 = 128;
/// Moho engine simulation rate used by emitter blueprint tick units (`Lifetime`, `LifetimeCurve`, etc.).
pub const MOHO_TICK_HZ: f32 = 10.0;

/// Sanitize a parsed float so NaN / Inf never propagate into curves or particles.
#[inline]
fn finite_or(v: f64, fallback: f32) -> f32 {
    if v.is_finite() { v as f32 } else { fallback }
}

/// Normalize an FA virtual asset path to lowercase forward-slash without a leading `/`.
pub fn norm_asset_path(p: &str) -> String {
    p.trim().replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

// ---------------------------------------------------------------------------
// Effect blueprint data model & curves
// ---------------------------------------------------------------------------

/// One keyframe `{ x = time, y = mean, z = spread }` in an FA emitter curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveKey {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// Piecewise-linear FA emitter curve (`XRange`, `Keys = { {x, y, z}, ... }`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Curve {
    pub x_range: f32,
    pub keys: Vec<CurveKey>,
}

impl Curve {
    /// Evaluates `(mean_y, spread_z)` at `x` (clamped at endpoints, linear between keys).
    pub fn eval(&self, x: f32) -> (f32, f32) {
        if self.keys.is_empty() {
            return (0.0, 0.0);
        }
        let x = if x.is_finite() { x } else { 0.0 };
        if self.keys.len() == 1 || x <= self.keys[0].x {
            let k = self.keys[0];
            return (k.y, k.z);
        }
        let last = self.keys[self.keys.len() - 1];
        if x >= last.x {
            return (last.y, last.z);
        }
        for pair in self.keys.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if x <= b.x {
                let dx = b.x - a.x;
                let t = if dx.abs() > 1e-6 { ((x - a.x) / dx).clamp(0.0, 1.0) } else { 0.0 };
                return (a.y + (b.y - a.y) * t, a.z + (b.z - a.z) * t);
            }
        }
        (last.y, last.z)
    }

    /// Samples a random value at `x` using `rand_signed ∈ [-1.0, 1.0]`: `y + 0.5 * rand_signed * z`.
    #[inline]
    pub fn sample(&self, x: f32, rand_signed: f32) -> f32 {
        let (y, z) = self.eval(x);
        let v = y + 0.5 * rand_signed.clamp(-1.0, 1.0) * z;
        if v.is_finite() { v } else { 0.0 }
    }

    /// Mean value at the midpoint of `x_range` (or first key).
    pub fn mid_y(&self) -> f32 {
        let x = if self.x_range > 0.0 { self.x_range * 0.5 } else { 0.0 };
        self.eval(x).0
    }

    /// Maximum `|y|` across all keys.
    pub fn max_abs_y(&self) -> f32 {
        self.keys.iter().fold(0.0f32, |m, k| m.max(k.y.abs()))
    }
}

/// Moho particle blend mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendMode {
    /// Blendmode 0 / 1: standard alpha blending (smoke, clouds, debris).
    Alpha,
    /// Blendmode 2 / 3: additive glow (muzzle flashes, fire, lasers, plasma).
    Additive,
    /// Blendmode 4: pre-modulated alpha.
    PreMod,
    /// Blendmode 5: distortion/refraction ring (rendered as soft additive shimmer).
    Refract,
}

impl BlendMode {
    pub fn from_code(code: f32) -> Self {
        match code.round() as i32 {
            2 | 3 => BlendMode::Additive,
            4 => BlendMode::PreMod,
            5 => BlendMode::Refract,
            _ => BlendMode::Alpha,
        }
    }

    #[inline]
    pub fn is_additive(self) -> bool {
        matches!(self, BlendMode::Additive | BlendMode::Refract)
    }
}

/// Compact 4-stop RGBA color ramp sampled from an FA `RampTexture` `.dds`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorRamp {
    pub stops: [[f32; 4]; 4],
}

impl Default for ColorRamp {
    fn default() -> Self {
        Self {
            stops: [
                [1.0, 0.96, 0.85, 0.95],
                [1.0, 0.82, 0.50, 0.90],
                [0.95, 0.48, 0.18, 0.48],
                [0.60, 0.20, 0.08, 0.0],
            ],
        }
    }
}

impl ColorRamp {
    /// Builds a 4-stop ramp from a decoded `RampTexture` at vertical strip `row_frac ∈ [0, 1)`.
    pub fn from_rgba_image(img: &RgbaImage, row_frac: f32) -> Self {
        if img.width == 0 || img.height == 0 || img.pixels.len() < 4 {
            return Self::default();
        }
        let w = img.width as usize;
        let h = img.height as usize;
        let y = ((row_frac.clamp(0.0, 0.999) * h as f32) as usize).min(h - 1);
        // Sample at u = 0.08, 0.30, 0.62, 0.94 so fast ramp fade-ins at pixel 0 don't hide short flashes.
        let sample_at = |u: f32| -> [f32; 4] {
            let x = ((u.clamp(0.0, 1.0) * (w.saturating_sub(1)) as f32).round() as usize).min(w - 1);
            let i = (y * w + x) * 4;
            if i + 3 < img.pixels.len() {
                [
                    img.pixels[i] as f32 / 255.0,
                    img.pixels[i + 1] as f32 / 255.0,
                    img.pixels[i + 2] as f32 / 255.0,
                    img.pixels[i + 3] as f32 / 255.0,
                ]
            } else {
                [1.0, 1.0, 1.0, 1.0]
            }
        };
        let mut stops = [sample_at(0.08), sample_at(0.30), sample_at(0.62), sample_at(0.95)];
        // Some FA additive ramps store intensity in RGB with A = 0 or 255 across the strip.
        let max_a = stops.iter().fold(0.0f32, |m, c| m.max(c[3]));
        let max_rgb = stops.iter().fold(0.0f32, |m, c| m.max(c[0]).max(c[1]).max(c[2]));
        if max_a < 0.05 && max_rgb > 0.05 {
            for c in &mut stops {
                c[3] = c[0].max(c[1]).max(c[2]);
            }
        }
        // Ensure smooth fade-out at end of life.
        stops[3][3] = stops[3][3].min(0.05);
        Self { stops }
    }

    /// Phase 181: builds a 4-stop ramp for a `TrailEmitterBlueprint` (`0` = hot head at the
    /// projectile, `1` = tail behind it). Samples past the `u = 0` lead-in pixel so head glow
    /// is never dark, and fades the tail cleanly to zero alpha (no hard square cutoff).
    pub fn from_rgba_image_for_trail(img: &RgbaImage) -> Self {
        if img.width == 0 || img.height == 0 || img.pixels.len() < 4 {
            return Self::default();
        }
        let w = img.width as usize;
        let sample_at = |u: f32| -> [f32; 4] {
            let x = ((u.clamp(0.0, 1.0) * (w.saturating_sub(1)) as f32).round() as usize).min(w - 1);
            let i = x * 4;
            if i + 3 < img.pixels.len() {
                [
                    img.pixels[i] as f32 / 255.0,
                    img.pixels[i + 1] as f32 / 255.0,
                    img.pixels[i + 2] as f32 / 255.0,
                    img.pixels[i + 3] as f32 / 255.0,
                ]
            } else {
                [1.0, 1.0, 1.0, 1.0]
            }
        };
        let mut stops = [sample_at(0.12), sample_at(0.34), sample_at(0.64), sample_at(0.96)];
        let max_a = stops.iter().fold(0.0f32, |m, c| m.max(c[3]));
        let max_rgb = stops.iter().fold(0.0f32, |m, c| m.max(c[0]).max(c[1]).max(c[2]));
        if max_a < 0.05 && max_rgb > 0.05 {
            for c in &mut stops {
                c[3] = c[0].max(c[1]).max(c[2]);
            }
        }
        // If pixel at 0.12 is still inside a dark lead-in, take the peak around 0.25 for the head.
        let head_luma = stops[0][0].max(stops[0][1]).max(stops[0][2]) * stops[0][3].max(0.01);
        let peak_luma = stops[1][0].max(stops[1][1]).max(stops[1][2]) * stops[1][3].max(0.01);
        if head_luma < peak_luma * 0.35 {
            stops[0] = sample_at(0.22);
            if max_a < 0.05 && max_rgb > 0.05 {
                stops[0][3] = stops[0][0].max(stops[0][1]).max(stops[0][2]);
            }
        }
        stops[3][3] = 0.0;
        Self { stops }
    }

    /// Evaluates RGBA at normalized age `t ∈ [0.0, 1.0]`.
    #[inline]
    pub fn sample(&self, t: f32) -> [f32; 4] {
        if t <= 0.0 {
            return self.stops[0];
        }
        if t >= 1.0 {
            return self.stops[3];
        }
        let s = t * 3.0;
        let idx = (s.floor() as usize).min(2);
        let frac = s - idx as f32;
        let a = self.stops[idx];
        let b = self.stops[idx + 1];
        [
            a[0] + (b[0] - a[0]) * frac,
            a[1] + (b[1] - a[1]) * frac,
            a[2] + (b[2] - a[2]) * frac,
            a[3] + (b[3] - a[3]) * frac,
        ]
    }
}

/// Parsed `EmitterBlueprint { ... }` from `effects.scd`.
#[derive(Debug, Clone, PartialEq)]
pub struct EmitterBp {
    pub id: String,
    pub lifetime: f32,
    pub repeat_time: f32,
    pub blend_mode: BlendMode,
    pub flat: bool,
    pub local_velocity: bool,
    pub gravity: bool,
    pub align_rotation: bool,
    pub lod_cutoff: f32,
    pub texture_frame_count: u32,
    pub texture_strip_count: u32,
    pub texture: String,
    pub ramp_texture: String,
    pub x_dir: Curve,
    pub y_dir: Curve,
    pub z_dir: Curve,
    pub emit_rate: Curve,
    pub lifetime_curve: Curve,
    pub velocity: Curve,
    pub x_accel: Curve,
    pub y_accel: Curve,
    pub z_accel: Curve,
    pub resistance: Curve,
    pub size: Curve,
    pub start_size: Curve,
    pub end_size: Curve,
    pub x_pos: Curve,
    pub y_pos: Curve,
    pub z_pos: Curve,
    pub init_rot: Curve,
    pub rot_rate: Curve,
    pub frame_rate: Curve,
    pub tex_select: Curve,
    pub ramp_select: Curve,
}

/// Parsed `BeamBlueprint { ... }` from `effects.scd`.
#[derive(Debug, Clone, PartialEq)]
pub struct BeamBp {
    pub id: String,
    pub lifetime: f32,
    pub texture: String,
    pub thickness: f32,
    pub start_color: [f32; 4],
    pub end_color: [f32; 4],
    pub blend_mode: BlendMode,
    pub repeat_rate: f32,
    pub length: f32,
    /// Phase 181: true when FA authored a negative `Length` (e.g. missile thruster exhaust beams
    /// extending behind the projectile tail).
    pub extends_backward: bool,
    pub u_shift: f32,
    pub v_shift: f32,
    pub lod_cutoff: f32,
}

/// Parsed `TrailEmitterBlueprint { ... }` from `effects.scd`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrailBp {
    pub id: String,
    pub lifetime: f32,
    pub trail_length: f32,
    pub size: f32,
    pub blend_mode: BlendMode,
    pub texture_repeat_rate: f32,
    pub lod_cutoff: f32,
    pub repeat_texture: String,
    pub ramp_texture: String,
    pub u_shift: f32,
    pub v_shift: f32,
}

/// Any blueprint found in `effects.scd`.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectBp {
    Emitter(Box<EmitterBp>),
    Beam(BeamBp),
    Trail(TrailBp),
    Other { constructor: String },
}

fn parse_curve(root: &Value, key: &str) -> Curve {
    let Some(tbl) = root.get(key) else {
        return Curve::default();
    };
    let x_range = tbl.get_f64("XRange").map(|v| finite_or(v, 1.0)).unwrap_or(1.0);
    let mut keys = Vec::new();
    if let Some(ks) = tbl.get("Keys") {
        for kt in ks.table_list() {
            let x = kt.get_f64("x").map(|v| finite_or(v, 0.0)).unwrap_or(0.0);
            let y = kt.get_f64("y").map(|v| finite_or(v, 0.0)).unwrap_or(0.0);
            let z = kt.get_f64("z").map(|v| finite_or(v, 0.0)).unwrap_or(0.0);
            keys.push(CurveKey { x, y, z });
        }
    }
    keys.sort_by(|a, b| a.x.total_cmp(&b.x));
    Curve { x_range, keys }
}

fn parse_color4(root: &Value, key: &str, default: [f32; 4]) -> [f32; 4] {
    let Some(tbl) = root.get(key) else {
        return default;
    };
    if let (Some(x), Some(y), Some(z)) = (tbl.get_f64("x"), tbl.get_f64("y"), tbl.get_f64("z")) {
        let w = tbl.get_f64("w").unwrap_or(1.0);
        return [
            finite_or(x, default[0]).clamp(0.0, 2.0),
            finite_or(y, default[1]).clamp(0.0, 2.0),
            finite_or(z, default[2]).clamp(0.0, 2.0),
            finite_or(w, default[3]).clamp(0.0, 2.0),
        ];
    }
    // Positional fallback `{r, g, b, a}`.
    if let Value::Table { entries, .. } = tbl {
        let nums: Vec<f32> = entries
            .iter()
            .filter_map(|e| match e.value {
                Value::Number(n) => Some(finite_or(n, 1.0).clamp(0.0, 2.0)),
                _ => None,
            })
            .collect();
        if nums.len() >= 3 {
            return [nums[0], nums[1], nums[2], nums.get(3).copied().unwrap_or(1.0)];
        }
    }
    default
}

/// Parses an FA effect blueprint (`EmitterBlueprint`, `BeamBlueprint`, `TrailEmitterBlueprint`,
/// or `ProjectileBlueprint`/`MeshBlueprint` found in `effects.scd`). Never panics.
pub fn parse_effect_blueprint(text: &str) -> Result<EffectBp, String> {
    let (ctor, root) = blueprint::parse_any_blueprint(text)?;
    let ctor_name = ctor.ok_or_else(|| "missing blueprint root constructor".to_string())?;
    let f = |k: &str, d: f32| root.get_f64(k).map(|v| finite_or(v, d)).unwrap_or(d);
    let b = |k: &str, d: bool| root.get_bool(k).unwrap_or(d);
    let s = |k: &str| root.get_str(k).map(norm_asset_path).unwrap_or_default();

    match ctor_name.as_str() {
        "EmitterBlueprint" => Ok(EffectBp::Emitter(Box::new(EmitterBp {
            id: root.get_str("BlueprintId").unwrap_or_default().to_string(),
            lifetime: f("Lifetime", 1.0),
            repeat_time: f("Repeattime", 1.0).max(0.0),
            blend_mode: BlendMode::from_code(
                root.get_f64("Blendmode")
                    .or_else(|| root.get_f64("BlendMode"))
                    .map(|v| finite_or(v, 3.0))
                    .unwrap_or(3.0),
            ),
            flat: b("Flat", false),
            local_velocity: b("LocalVelocity", false),
            gravity: b("Gravity", false),
            align_rotation: b("AlignRotation", false),
            lod_cutoff: f("LODCutoff", 150.0),
            texture_frame_count: (f("TextureFramecount", 1.0).round() as i32).clamp(1, 64) as u32,
            texture_strip_count: (f("TextureStripcount", 1.0).round() as i32).clamp(1, 64) as u32,
            texture: s("Texture"),
            ramp_texture: s("RampTexture"),
            x_dir: parse_curve(&root, "XDirectionCurve"),
            y_dir: parse_curve(&root, "YDirectionCurve"),
            z_dir: parse_curve(&root, "ZDirectionCurve"),
            emit_rate: parse_curve(&root, "EmitRateCurve"),
            lifetime_curve: parse_curve(&root, "LifetimeCurve"),
            velocity: parse_curve(&root, "VelocityCurve"),
            x_accel: parse_curve(&root, "XAccelCurve"),
            y_accel: parse_curve(&root, "YAccelCurve"),
            z_accel: parse_curve(&root, "ZAccelCurve"),
            resistance: parse_curve(&root, "ResistanceCurve"),
            size: parse_curve(&root, "SizeCurve"),
            start_size: parse_curve(&root, "StartSizeCurve"),
            end_size: parse_curve(&root, "EndSizeCurve"),
            x_pos: parse_curve(&root, "XPosCurve"),
            y_pos: parse_curve(&root, "YPosCurve"),
            z_pos: parse_curve(&root, "ZPosCurve"),
            init_rot: parse_curve(&root, "InitialRotationCurve"),
            rot_rate: parse_curve(&root, "RotationRateCurve"),
            frame_rate: parse_curve(&root, "FrameRateCurve"),
            tex_select: parse_curve(&root, "TextureSelectionCurve"),
            ramp_select: parse_curve(&root, "RampSelectionCurve"),
        }))),
        "BeamBlueprint" => {
            let raw_len = f("Length", 8.0);
            Ok(EffectBp::Beam(BeamBp {
                id: root.get_str("BlueprintId").unwrap_or_default().to_string(),
                lifetime: f("Lifetime", 1.0),
                texture: s("TextureName"),
                thickness: f("Thickness", 0.1).abs().clamp(0.01, 20.0),
                start_color: parse_color4(&root, "StartColor", [1.0, 1.0, 1.0, 1.0]),
                end_color: parse_color4(&root, "EndColor", [1.0, 1.0, 1.0, 1.0]),
                blend_mode: BlendMode::from_code(
                    root.get_f64("Blendmode")
                        .or_else(|| root.get_f64("BlendMode"))
                        .map(|v| finite_or(v, 3.0))
                        .unwrap_or(3.0),
                ),
                repeat_rate: f("RepeatRate", 1.0).abs().clamp(0.05, 64.0),
                length: raw_len.abs().clamp(0.1, 1000.0),
                extends_backward: raw_len < 0.0,
                u_shift: f("UShift", 0.0),
                v_shift: f("VShift", 0.0),
                lod_cutoff: f("LODCutoff", 200.0),
            }))
        }
        "TrailEmitterBlueprint" => Ok(EffectBp::Trail(TrailBp {
            id: root.get_str("BlueprintId").unwrap_or_default().to_string(),
            lifetime: f("Lifetime", -1.0),
            trail_length: f("TrailLength", 5.0).abs().clamp(0.1, 100.0),
            size: f("Size", 0.2).abs().clamp(0.01, 20.0),
            blend_mode: BlendMode::from_code(
                root.get_f64("BlendMode")
                    .or_else(|| root.get_f64("Blendmode"))
                    .map(|v| finite_or(v, 0.0))
                    .unwrap_or(0.0),
            ),
            texture_repeat_rate: f("TextureRepeatRate", 1.0).abs().clamp(0.05, 64.0),
            lod_cutoff: f("LODCutoff", 160.0),
            repeat_texture: s("RepeatTexture"),
            ramp_texture: s("RampTexture"),
            u_shift: f("UShift", 0.0),
            v_shift: f("VShift", 0.0),
        })),
        "ProjectileBlueprint" | "MeshBlueprint" => Ok(EffectBp::Other { constructor: ctor_name }),
        other => Err(format!("unsupported effect blueprint constructor '{other}'")),
    }
}

// ---------------------------------------------------------------------------
// Data-driven Lua parsers for EffectTemplates.lua & weapon/projectile links
// ---------------------------------------------------------------------------

/// Strips `#` and `--` comments from Moho Lua source while preserving quoted strings.
pub(crate) fn strip_lua_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\'' || c == b'"' {
            let q = c;
            out.push(c as char);
            i += 1;
            while i < bytes.len() {
                let b = bytes[i];
                out.push(b as char);
                i += 1;
                if b == b'\\' && i < bytes.len() {
                    out.push(bytes[i] as char);
                    i += 1;
                } else if b == q {
                    break;
                }
            }
        } else if bytes[i..].starts_with(b"--[[") {
            i += 4;
            while i + 1 < bytes.len() && !(bytes[i] == b']' && bytes[i + 1] == b']') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else if bytes[i..].starts_with(b"--") || c == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else {
            out.push(c as char);
            i += 1;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum LuaTok {
    Ident(String),
    Str(String),
    Eq,
    LBrace,
    RBrace,
    LParen,
    RParen,
    Comma,
    Concat,
    Other(char),
}

fn tokenize_lua(src: &str) -> Vec<LuaTok> {
    let clean = strip_lua_comments(src);
    let b = clean.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'\'' || c == b'"' {
            let q = c;
            i += 1;
            let mut s = String::new();
            while i < b.len() {
                let ch = b[i];
                i += 1;
                if ch == q {
                    break;
                }
                if ch == b'\\' && i < b.len() {
                    s.push(b[i] as char);
                    i += 1;
                } else {
                    s.push(ch as char);
                }
            }
            toks.push(LuaTok::Str(s));
        } else if c == b'[' && b.get(i + 1) == Some(&b'[') {
            i += 2;
            let start = i;
            while i + 1 < b.len() && !(b[i] == b']' && b[i + 1] == b']') {
                i += 1;
            }
            toks.push(LuaTok::Str(clean[start..i].to_string()));
            i = (i + 2).min(b.len());
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            toks.push(LuaTok::Ident(clean[start..i].to_string()));
        } else if c == b'.' && b.get(i + 1) == Some(&b'.') {
            toks.push(LuaTok::Concat);
            i += 2;
        } else {
            toks.push(match c {
                b'=' => LuaTok::Eq,
                b'{' => LuaTok::LBrace,
                b'}' => LuaTok::RBrace,
                b'(' => LuaTok::LParen,
                b')' => LuaTok::RParen,
                b',' => LuaTok::Comma,
                other => LuaTok::Other(other as char),
            });
            i += 1;
        }
    }
    toks
}

/// Evaluates a string expression such as `EmtBpPath .. 'flash_01_emit.bp'` or a literal.
fn eval_lua_string_expr(toks: &[LuaTok], pos: &mut usize, vars: &HashMap<String, String>) -> Option<String> {
    let mut acc = match toks.get(*pos)? {
        LuaTok::Str(s) => {
            *pos += 1;
            s.clone()
        }
        LuaTok::Ident(id) => {
            let v = vars.get(id)?.clone();
            *pos += 1;
            v
        }
        _ => return None,
    };
    while toks.get(*pos) == Some(&LuaTok::Concat) {
        *pos += 1;
        match toks.get(*pos) {
            Some(LuaTok::Str(s)) => {
                acc.push_str(s);
                *pos += 1;
            }
            Some(LuaTok::Ident(id)) => {
                if let Some(v) = vars.get(id) {
                    acc.push_str(v);
                }
                *pos += 1;
            }
            _ => break,
        }
    }
    Some(acc)
}

fn parse_lua_string_list(
    toks: &[LuaTok],
    pos: &mut usize,
    vars: &HashMap<String, String>,
    templates: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let mut out = Vec::new();
    if toks.get(*pos) != Some(&LuaTok::LBrace) {
        return out;
    }
    *pos += 1;
    let mut depth = 1usize;
    while *pos < toks.len() && depth > 0 {
        match &toks[*pos] {
            LuaTok::RBrace => {
                depth -= 1;
                *pos += 1;
            }
            LuaTok::LBrace => {
                depth += 1;
                *pos += 1;
            }
            LuaTok::Comma => {
                *pos += 1;
            }
            LuaTok::Str(_) => {
                if let Some(s) = eval_lua_string_expr(toks, pos, vars) {
                    let n = norm_asset_path(&s);
                    if !n.is_empty() {
                        out.push(n);
                    }
                } else {
                    *pos += 1;
                }
            }
            LuaTok::Ident(id) => {
                if vars.contains_key(id) {
                    if let Some(s) = eval_lua_string_expr(toks, pos, vars) {
                        let n = norm_asset_path(&s);
                        if !n.is_empty() {
                            out.push(n);
                        }
                    } else {
                        *pos += 1;
                    }
                } else if let Some(prev) = templates.get(id) {
                    out.extend(prev.iter().cloned());
                    *pos += 1;
                } else {
                    *pos += 1;
                }
            }
            _ => {
                *pos += 1;
            }
        }
    }
    out
}

/// Parses `lua/EffectTemplates.lua` into `TemplateName -> Vec<normalized_emitter_bp_path>`.
/// Supports string prefix variables (`EmtBpPath .. '...'`), table literals, single strings,
/// template aliases, and `TableCat(A, B, { ... })`.
pub fn parse_effect_templates(lua_text: &str) -> BTreeMap<String, Vec<String>> {
    let toks = tokenize_lua(lua_text);
    let mut vars: HashMap<String, String> = HashMap::new();
    let mut templates: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let mut i = 0usize;
    while i < toks.len() {
        // Look for `Ident = ...` at top level (skip `local`).
        if let LuaTok::Ident(ref kw) = toks[i]
            && kw == "local"
        {
            i += 1;
            continue;
        }
        let LuaTok::Ident(name) = toks[i].clone() else {
            i += 1;
            continue;
        };
        if toks.get(i + 1) != Some(&LuaTok::Eq) {
            i += 1;
            continue;
        }
        i += 2;
        match toks.get(i) {
            Some(LuaTok::LBrace) => {
                let list = parse_lua_string_list(&toks, &mut i, &vars, &templates);
                templates.insert(name, list);
            }
            Some(LuaTok::Ident(callee)) if callee == "TableCat" && toks.get(i + 1) == Some(&LuaTok::LParen) => {
                i += 2;
                let mut combined = Vec::new();
                let mut depth = 1usize;
                while i < toks.len() && depth > 0 {
                    match &toks[i] {
                        LuaTok::LParen => {
                            depth += 1;
                            i += 1;
                        }
                        LuaTok::RParen => {
                            depth -= 1;
                            i += 1;
                        }
                        LuaTok::LBrace => {
                            combined.extend(parse_lua_string_list(&toks, &mut i, &vars, &templates));
                        }
                        LuaTok::Ident(arg) => {
                            if let Some(prev) = templates.get(arg) {
                                combined.extend(prev.iter().cloned());
                            } else if vars.contains_key(arg)
                                && let Some(s) = eval_lua_string_expr(&toks, &mut i, &vars)
                            {
                                let n = norm_asset_path(&s);
                                if !n.is_empty() {
                                    combined.push(n);
                                }
                                continue;
                            }
                            i += 1;
                        }
                        LuaTok::Str(_) => {
                            if let Some(s) = eval_lua_string_expr(&toks, &mut i, &vars) {
                                let n = norm_asset_path(&s);
                                if !n.is_empty() {
                                    combined.push(n);
                                }
                            } else {
                                i += 1;
                            }
                        }
                        _ => i += 1,
                    }
                }
                templates.insert(name, combined);
            }
            Some(LuaTok::Str(_)) => {
                if let Some(s) = eval_lua_string_expr(&toks, &mut i, &vars) {
                    if s.ends_with('/') {
                        vars.insert(name, s);
                    } else {
                        let n = norm_asset_path(&s);
                        if n.ends_with(".bp") {
                            templates.insert(name, vec![n]);
                        } else {
                            vars.insert(name, s);
                        }
                    }
                }
            }
            Some(LuaTok::Ident(rhs)) => {
                if vars.contains_key(rhs) {
                    if let Some(s) = eval_lua_string_expr(&toks, &mut i, &vars) {
                        let n = norm_asset_path(&s);
                        if n.ends_with(".bp") {
                            templates.insert(name, vec![n]);
                        } else {
                            vars.insert(name, s);
                        }
                    }
                } else if let Some(prev) = templates.get(rhs).cloned() {
                    templates.insert(name, prev);
                    i += 1;
                } else {
                    i += 1;
                }
            }
            _ => {}
        }
    }
    templates
}

/// Extracted effect template names from a Lua projectile or weapon class definition.
#[derive(Debug, Clone, Default)]
struct LuaClassFx {
    parent: Option<String>,
    muzzle: Vec<String>,
    impact: Vec<String>,
    trails: Vec<String>,
    poly_trail: Vec<String>,
    beam_type: Option<String>,
    fx_beam: Vec<String>,
    /// Phase 214: `FxBeam = EffectTemplate.X` (a template name, e.g. the UEF Battlecruiser's
    /// `TDFHiroGeneratorBeam`), resolved for [`per_weapon_fx`] units only.
    fx_beam_et: Vec<String>,
    /// Phase 181: `BeamName = '/effects/emitters/...'` attached to a projectile (laser bolt or
    /// missile thruster exhaust beam).
    proj_beam: Vec<String>,
    /// Phase 181: `FxTrailScale = <f32>` multiplier (`0.0` = unset / inherit).
    trail_scale: f32,
    direct_bp_muzzle: Vec<String>,
    direct_bp_impact: Vec<String>,
    direct_bp_trails: Vec<String>,
    direct_bp_poly_trails: Vec<String>,
    /// Phase 215: `FxMuzzleFlash` alone (template names / quoted paths) and whether the class
    /// assigns it (an empty `{}` still overrides the parent's, as in FA's class tables).
    flash: Vec<String>,
    direct_bp_flash: Vec<String>,
    flash_set: bool,
    /// Phase 215: `FxChargeMuzzleFlash` alone; FA plays it `MuzzleChargeDelay` before the shell
    /// (`DefaultProjectileWeapon.PlayFxMuzzleChargeSequence`). `muzzle` above keeps both merged
    /// (the Phase 181 / 208 / 214 look).
    charge: Vec<String>,
    direct_bp_charge: Vec<String>,
    charge_set: bool,
}

/// Active multi-line Lua table field while scanning inside a class block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveFxField {
    None,
    Muzzle,
    /// Phase 215: `FxChargeMuzzleFlash` (also merged into the muzzle list, as before).
    Charge,
    Impact,
    FxTrails,
    PolyTrails,
    FxBeam,
    FxBeamStart,
    FxBeamEnd,
}

/// Parses `ClassName = Class(Parent) { ... }` blocks from FA weapon / projectile / beam Lua files.
fn parse_lua_class_fx(lua_text: &str, out: &mut HashMap<String, LuaClassFx>) {
    let clean = strip_lua_comments(lua_text);
    let lines: Vec<&str> = clean.lines().collect();
    let mut cur_name: Option<String> = None;
    let mut cur_fx = LuaClassFx::default();
    let mut brace_depth: i32 = 0;
    let mut field_ctx = ActiveFxField::None;
    let mut field_depth: i32 = 0;

    let flush = |name: &mut Option<String>, fx: &mut LuaClassFx, out: &mut HashMap<String, LuaClassFx>| {
        if let Some(n) = name.take() {
            out.insert(n, std::mem::take(fx));
        }
    };

    for raw_line in &lines {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // Detect top-level `ClassName = Class(Parent) {`
        if brace_depth <= 0
            && let Some((lhs, rhs)) = line.split_once('=')
        {
            let lhs_t = lhs.trim().trim_start_matches("local ").trim();
            let rhs_t = rhs.trim();
            if is_ident(lhs_t) && rhs_t.starts_with("Class") && rhs_t.contains('(') {
                flush(&mut cur_name, &mut cur_fx, out);
                let parent = extract_class_parent(rhs_t);
                cur_name = Some(lhs_t.to_string());
                cur_fx = LuaClassFx { parent, ..LuaClassFx::default() };
                brace_depth = count_braces(rhs_t);
                field_ctx = ActiveFxField::None;
                field_depth = 0;
                extract_fx_fields_from_line(rhs_t, &mut cur_fx, &mut field_ctx, &mut field_depth, brace_depth);
                continue;
            }
        }
        if cur_name.is_some() {
            let next_depth = brace_depth + count_braces(line);
            extract_fx_fields_from_line(line, &mut cur_fx, &mut field_ctx, &mut field_depth, next_depth);
            brace_depth = next_depth;
            if brace_depth <= field_depth {
                field_ctx = ActiveFxField::None;
            }
            if brace_depth <= 0 {
                flush(&mut cur_name, &mut cur_fx, out);
                brace_depth = 0;
                field_ctx = ActiveFxField::None;
                field_depth = 0;
            }
        }
    }
    flush(&mut cur_name, &mut cur_fx, out);
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn count_braces(s: &str) -> i32 {
    let mut d = 0i32;
    for b in s.bytes() {
        if b == b'{' {
            d += 1;
        } else if b == b'}' {
            d -= 1;
        }
    }
    d
}

fn extract_class_parent(s: &str) -> Option<String> {
    let lp = s.find('(')?;
    // Phase 181: match balanced parentheses so `Class(import('/lua/seraphimprojectiles.lua').SOhCannon)`
    // extracts `SOhCannon` instead of stopping at `import(...)`'s closing `)`.
    let mut depth = 0i32;
    let mut rp = None;
    for (idx, b) in s[lp..].bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    rp = Some(lp + idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = s[lp + 1..rp?].trim();
    // Handle `import('/lua/aeonprojectiles.lua').AProjectile` or bare `Parent`.
    let tail = inner.rsplit('.').next()?.trim();
    is_ident(tail).then(|| tail.to_string())
}

fn extract_quoted_bps(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\'' || b[i] == b'"' {
            let q = b[i];
            i += 1;
            let start = i;
            while i < b.len() && b[i] != q {
                i += 1;
            }
            let val = &s[start..i];
            if val.to_ascii_lowercase().ends_with(".bp") {
                out.push(norm_asset_path(val));
            }
            if i < b.len() {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

fn extract_et_name(rhs: &str) -> Option<String> {
    let idx = rhs.find("EffectTemplate.")?;
    let rest = &rhs[idx + "EffectTemplate.".len()..];
    let end = rest.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
    (end > 0).then(|| rest[..end].to_string())
}

fn extract_fx_fields_from_line(
    line: &str,
    fx: &mut LuaClassFx,
    field_ctx: &mut ActiveFxField,
    field_depth: &mut i32,
    depth_after: i32,
) {
    let push_to = |ctx: ActiveFxField, fx: &mut LuaClassFx, bps: Vec<String>, et: Option<String>| match ctx {
        ActiveFxField::Muzzle => {
            if let Some(et) = et {
                fx.flash.push(et.clone());
                fx.muzzle.push(et);
            }
            fx.direct_bp_flash.extend(bps.iter().cloned());
            fx.direct_bp_muzzle.extend(bps);
        }
        ActiveFxField::Charge => {
            if let Some(et) = et {
                fx.charge.push(et.clone());
                fx.muzzle.push(et);
            }
            fx.direct_bp_charge.extend(bps.iter().cloned());
            fx.direct_bp_muzzle.extend(bps);
        }
        ActiveFxField::Impact => {
            if let Some(et) = et
                && !fx.impact.contains(&et)
            {
                fx.impact.push(et);
            }
            fx.direct_bp_impact.extend(bps);
        }
        ActiveFxField::FxTrails => {
            if let Some(et) = et {
                fx.trails.push(et);
            }
            fx.direct_bp_trails.extend(bps);
        }
        ActiveFxField::PolyTrails => {
            if let Some(et) = et {
                fx.poly_trail.push(et);
            }
            fx.direct_bp_poly_trails.extend(bps);
        }
        ActiveFxField::FxBeam => {
            if let Some(et) = et
                && !fx.fx_beam_et.contains(&et)
            {
                fx.fx_beam_et.push(et);
            }
            fx.fx_beam.extend(bps);
        }
        ActiveFxField::FxBeamStart => {
            if let Some(et) = et {
                fx.muzzle.push(et);
            }
            fx.direct_bp_muzzle.extend(bps);
        }
        ActiveFxField::FxBeamEnd => {
            if let Some(et) = et
                && !fx.impact.contains(&et)
            {
                fx.impact.push(et);
            }
            fx.direct_bp_impact.extend(bps);
        }
        ActiveFxField::None => {
            for bp in bps {
                if bp.contains("beam") {
                    fx.fx_beam.push(bp);
                } else if bp.contains("polytrail") {
                    fx.direct_bp_poly_trails.push(bp);
                } else if bp.contains("trail") {
                    fx.direct_bp_trails.push(bp);
                } else if bp.contains("muzzle") || bp.contains("flash") {
                    fx.direct_bp_muzzle.push(bp);
                } else {
                    fx.direct_bp_impact.push(bp);
                }
            }
        }
    };

    let Some((lhs, rhs)) = line.split_once('=') else {
        // Multi-line table continuation for PolyTrails / FxTrails / FxBeam / FxImpact / etc.
        let bps = extract_quoted_bps(line);
        let et = extract_et_name(line);
        if !bps.is_empty() || et.is_some() {
            push_to(*field_ctx, fx, bps, et);
        }
        return;
    };
    let key = lhs.trim();
    let rhs = rhs.trim();
    let open_delta = count_braces(rhs);
    let set_ctx = |ctx: ActiveFxField, field_ctx: &mut ActiveFxField, field_depth: &mut i32| {
        if open_delta > 0 {
            *field_ctx = ctx;
            *field_depth = depth_after - open_delta;
        }
    };
    match key {
        "FxMuzzleFlash" => {
            fx.flash_set = true;
            push_to(ActiveFxField::Muzzle, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::Muzzle, field_ctx, field_depth);
        }
        "FxChargeMuzzleFlash" => {
            fx.charge_set = true;
            push_to(ActiveFxField::Charge, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::Charge, field_ctx, field_depth);
        }
        "FxImpactUnit" | "FxImpactLand" | "FxImpactAirUnit" | "FxImpactWater" | "FxImpactProp" | "FxImpactNone" => {
            push_to(ActiveFxField::Impact, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::Impact, field_ctx, field_depth);
        }
        "FxTrails" => {
            push_to(ActiveFxField::FxTrails, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::FxTrails, field_ctx, field_depth);
        }
        "PolyTrail" | "PolyTrails" => {
            push_to(ActiveFxField::PolyTrails, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::PolyTrails, field_ctx, field_depth);
        }
        "BeamName" => {
            fx.proj_beam.extend(extract_quoted_bps(rhs));
        }
        "FxTrailScale" => {
            let num = rhs.trim_end_matches(',').trim();
            if let Ok(v) = num.parse::<f32>()
                && v.is_finite()
                && v > 0.0
            {
                fx.trail_scale = v.clamp(0.2, 4.0);
            }
        }
        "BeamType" => {
            if let Some(tail) = rhs.split('.').next_back() {
                let name: String =
                    tail.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').map(|c| c as char).collect();
                if !name.is_empty() {
                    fx.beam_type = Some(name);
                }
            }
        }
        "FxBeam" => {
            push_to(ActiveFxField::FxBeam, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::FxBeam, field_ctx, field_depth);
        }
        "FxBeamStartPoint" => {
            push_to(ActiveFxField::FxBeamStart, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::FxBeamStart, field_ctx, field_depth);
        }
        "FxBeamEndPoint" => {
            push_to(ActiveFxField::FxBeamEnd, fx, extract_quoted_bps(rhs), extract_et_name(rhs));
            set_ctx(ActiveFxField::FxBeamEnd, field_ctx, field_depth);
        }
        _ => {}
    }
}

/// Parses a `projectiles/*/*_script.lua` to extract its base projectile class and any direct FX.
fn parse_projectile_script(lua_text: &str) -> LuaClassFx {
    let clean = strip_lua_comments(lua_text);
    let mut fx = LuaClassFx::default();
    let mut brace_depth = 0i32;
    let mut field_ctx = ActiveFxField::None;
    let mut field_depth = 0i32;
    for line in clean.lines() {
        let t = line.trim();
        if fx.parent.is_none() && t.contains("Class(") {
            fx.parent = extract_class_parent(t);
        }
        brace_depth += count_braces(t);
        extract_fx_fields_from_line(t, &mut fx, &mut field_ctx, &mut field_depth, brace_depth);
        if brace_depth <= field_depth {
            field_ctx = ActiveFxField::None;
        }
    }
    fx
}

/// Parses a `units/*/*_script.lua` to map `weapon_label_lowercase -> WeaponClassName`.
fn parse_unit_script_weapons(lua_text: &str) -> HashMap<String, String> {
    let clean = strip_lua_comments(lua_text);
    let mut out = HashMap::new();
    for line in clean.lines() {
        let t = line.trim();
        if let Some((lhs, rhs)) = t.split_once('=') {
            let label = lhs.trim();
            let rhs_t = rhs.trim();
            if is_ident(label)
                && rhs_t.starts_with("Class")
                && rhs_t.contains('(')
                && let Some(parent) = extract_class_parent(rhs_t)
            {
                out.insert(label.to_ascii_lowercase(), parent);
            }
        }
    }
    out
}

/// Resolves inherited `LuaClassFx` fields up the class hierarchy (bounded depth 16).
fn resolve_class_fx(start: &str, classes: &HashMap<String, LuaClassFx>) -> LuaClassFx {
    let mut acc = LuaClassFx::default();
    let mut cur = Some(start);
    let mut depth = 0usize;
    while let Some(name) = cur {
        if depth >= 16 {
            break;
        }
        depth += 1;
        let Some(c) = classes.get(name) else {
            break;
        };
        if acc.muzzle.is_empty() {
            acc.muzzle = c.muzzle.clone();
        }
        if acc.impact.is_empty() {
            acc.impact = c.impact.clone();
        }
        if acc.trails.is_empty() {
            acc.trails = c.trails.clone();
        }
        if acc.poly_trail.is_empty() {
            acc.poly_trail = c.poly_trail.clone();
        }
        if acc.beam_type.is_none() {
            acc.beam_type = c.beam_type.clone();
        }
        // Phase 214: a template-named `FxBeam` counts only when no closer class set quoted
        // beam paths (the quoted inheritance below stays as it was for the per-unit look).
        if acc.fx_beam.is_empty() && acc.fx_beam_et.is_empty() {
            acc.fx_beam_et = c.fx_beam_et.clone();
        }
        if acc.fx_beam.is_empty() {
            acc.fx_beam = c.fx_beam.clone();
        }
        if acc.proj_beam.is_empty() {
            acc.proj_beam = c.proj_beam.clone();
        }
        if acc.trail_scale <= 0.0 && c.trail_scale > 0.0 {
            acc.trail_scale = c.trail_scale;
        }
        if acc.direct_bp_muzzle.is_empty() {
            acc.direct_bp_muzzle = c.direct_bp_muzzle.clone();
        }
        // Phase 215: FA inheritance per field: the nearest class that assigns it wins.
        if !acc.flash_set && c.flash_set {
            acc.flash_set = true;
            acc.flash = c.flash.clone();
            acc.direct_bp_flash = c.direct_bp_flash.clone();
        }
        if !acc.charge_set && c.charge_set {
            acc.charge_set = true;
            acc.charge = c.charge.clone();
            acc.direct_bp_charge = c.direct_bp_charge.clone();
        }
        if acc.direct_bp_impact.is_empty() {
            acc.direct_bp_impact = c.direct_bp_impact.clone();
        }
        if acc.direct_bp_trails.is_empty() {
            acc.direct_bp_trails = c.direct_bp_trails.clone();
        }
        if acc.direct_bp_poly_trails.is_empty() {
            acc.direct_bp_poly_trails = c.direct_bp_poly_trails.clone();
        }
        cur = c.parent.as_deref();
    }
    acc
}

// ---------------------------------------------------------------------------
// Weapon -> FA effect mapping & coverage reporting
// ---------------------------------------------------------------------------

/// Faction index (`0 = UEF`, `1 = Aeon`, `2 = Cybran`, `3 = Seraphim`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Faction {
    Uef = 0,
    Aeon = 1,
    Cybran = 2,
    Seraphim = 3,
}

impl Faction {
    pub fn from_unit_id(unit_id: &str) -> Self {
        // Follow-up to Phase 214: no upper-case copy (this runs per firing unit and per shell
        // in every frame through [`per_weapon_fx`]); same answer as before.
        let b = unit_id.as_bytes();
        let (first, second) = match b {
            [f, s, ..] => (f.to_ascii_uppercase(), s.to_ascii_uppercase()),
            _ => return Faction::Uef,
        };
        match (first, second) {
            (b'U' | b'X' | b'D', b'A') => Faction::Aeon,
            (b'U' | b'X' | b'D', b'R') => Faction::Cybran,
            (b'X' | b'U' | b'D', b'S') => Faction::Seraphim,
            _ => Faction::Uef,
        }
    }

    pub fn prefix_char(self) -> char {
        match self {
            Faction::Uef => 'T',
            Faction::Aeon => 'A',
            Faction::Cybran => 'C',
            Faction::Seraphim => 'S',
        }
    }
}

/// How a weapon was mapped to FA effect blueprints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingSource {
    /// Mapped directly via unit/projectile Lua scripts -> `EffectTemplates.lua`.
    ExactLua,
    /// Mapped by matching weapon label / projectile name tokens to `EffectTemplates.lua`.
    NameMatch,
    /// Mapped via faction + `WeaponCategory` / `Label` generic FA template.
    FactionCategoryFallback,
    /// No valid FA effect blueprint found.
    Unmapped,
}

/// Resolved FA blueprint paths for one weapon.
#[derive(Debug, Clone)]
pub struct WeaponEffectPaths {
    pub is_death: bool,
    pub muzzle: Vec<String>,
    pub impact: Vec<String>,
    pub trails: Vec<String>,
    /// Phase 181: `PolyTrail` / `PolyTrails` blueprints kept separate so emitter trails never crowd them out.
    pub poly_trails: Vec<String>,
    pub beams: Vec<String>,
    /// Phase 181: projectile-attached `BeamName` blueprints (laser bolts / missile thruster flames).
    pub proj_beams: Vec<String>,
    /// Phase 181: `FxTrailScale` multiplier (`1.0` default).
    pub trail_scale: f32,
    pub source: MappingSource,
    /// Phase 215: what FA plays when the shell leaves: `FxMuzzleFlash` (plus a beam's
    /// `FxBeamStartPoint`). Equal to `muzzle` for a weapon without a charge flash.
    pub flash: Vec<String>,
    /// Phase 215: `FxChargeMuzzleFlash`, which FA plays `MuzzleChargeDelay` before the shell
    /// (and never when that delay is 0). `muzzle` holds `flash` and `charge` merged.
    pub charge: Vec<String>,
    /// Phase 215: `MuzzleChargeDelay` (s; `0` when absent).
    pub charge_delay: f32,
    /// Follow-up to Phase 214: the FA weapon class the unit script's label was mapped to (the
    /// base class of a script body, see [`SCRIPT_BODY_FACTIONS`]); `None` = no script entry.
    pub script_class: Option<String>,
    /// The unit script's own weapon body set effect fields over `script_class`.
    pub script_body: bool,
}

impl WeaponEffectPaths {
    pub fn has_any_fa_effect(&self) -> bool {
        !self.muzzle.is_empty()
            || !self.impact.is_empty()
            || !self.trails.is_empty()
            || !self.poly_trails.is_empty()
            || !self.beams.is_empty()
            || !self.proj_beams.is_empty()
    }
}

/// Weapon mapping coverage summary returned by `farust effects --coverage`.
#[derive(Debug, Clone, Default)]
pub struct CoverageReport {
    pub total_weapons: usize,
    pub mapped_weapons: usize,
    pub exact_lua: usize,
    pub name_match: usize,
    pub faction_fallback: usize,
    pub unmapped: usize,
    pub combat_total: usize,
    pub combat_mapped: usize,
    pub templates_loaded: usize,
    pub valid_effect_bps: usize,
}

impl CoverageReport {
    pub fn pct(&self) -> f64 {
        if self.total_weapons == 0 { 0.0 } else { self.mapped_weapons as f64 * 100.0 / self.total_weapons as f64 }
    }

    pub fn combat_pct(&self) -> f64 {
        if self.combat_total == 0 { 0.0 } else { self.combat_mapped as f64 * 100.0 / self.combat_total as f64 }
    }
}

/// Phase 214: the FA factions whose units draw per-weapon fire ([`per_weapon_fx`]) by default.
/// Phase 208 checked Cybran, Phase 214 UEF, Phase 215 Aeon and Phase 216 Seraphim against FA
/// (`farust weapon-fire parity`): every FA faction. The per-unit (Phase 181) look is left only
/// for `FARUST_PER_WEAPON_FX=0` / a faction list. The draw path is the same for every faction.
pub const PER_WEAPON_FX_FACTIONS: &[Faction] = &[Faction::Cybran, Faction::Uef, Faction::Aeon, Faction::Seraphim];

/// Phase 214: bit of `f` in the [`PER_WEAPON_FX`] faction mask.
const fn faction_bit(f: Faction) -> u8 {
    1 << (f as u8)
}

/// Phase 214: the default faction mask ([`PER_WEAPON_FX_FACTIONS`]).
fn default_per_weapon_mask() -> u8 {
    PER_WEAPON_FX_FACTIONS.iter().fold(0, |m, &f| m | faction_bit(f))
}

/// Phase 214: reads `FARUST_PER_WEAPON_FX`: unset, empty or `1` = [`PER_WEAPON_FX_FACTIONS`];
/// `0` = no faction (the Phase 181 look for all); otherwise a comma list of FA faction names
/// (`cybran` = the look before Phase 214; `cybran,uef,aeon` = a preview of Phase 215), or `all`.
pub fn parse_per_weapon_fx(v: Option<&str>) -> u8 {
    let Some(v) = v.map(str::trim) else {
        return default_per_weapon_mask();
    };
    match v {
        "" | "1" => default_per_weapon_mask(),
        "0" => 0,
        _ => v.split(',').fold(0, |m, t| {
            m | match t.trim().to_ascii_lowercase().as_str() {
                "uef" => faction_bit(Faction::Uef),
                "aeon" => faction_bit(Faction::Aeon),
                "cybran" => faction_bit(Faction::Cybran),
                "seraphim" => faction_bit(Faction::Seraphim),
                "all" => 0x0f,
                _ => 0,
            }
        }),
    }
}

/// Phase 208 / 214: units whose shots draw the FA effects of the weapon that fired (instead of
/// one "primary" weapon's for every shot): FA unit ids of a faction in the per-weapon mask
/// ([`PER_WEAPON_FX_FACTIONS`] unless `FARUST_PER_WEAPON_FX` or [`set_per_weapon_fx_factions`]
/// says otherwise).
pub fn per_weapon_fx(unit_id: &str) -> bool {
    let mask = per_weapon_fx_mask();
    if mask == 0 {
        return false;
    }
    // FA unit ids only (`URL0402`, `XRB2308`, `DRA0202`): content units keep their own looks.
    let b = unit_id.as_bytes();
    b.len() == 7
        && matches!(b[0].to_ascii_uppercase(), b'U' | b'X' | b'D')
        && b[2].is_ascii_alphabetic()
        && b[3..].iter().all(u8::is_ascii_digit)
        && mask & faction_bit(Faction::from_unit_id(unit_id)) != 0
}

/// Phase 215: FA factions whose per-weapon units draw FA's charge flash
/// (`FxChargeMuzzleFlash`) on its own, `MuzzleChargeDelay` before the shot, instead of merged
/// into the shot's muzzle flash, and whose unit scripts' class aliases are resolved
/// (`unit_script_weapons_fa`). Follow-up to Phase 214 (2026-12-14): Cybran and UEF too.
pub const CHARGE_TIMED_FACTIONS: &[Faction] = &[Faction::Uef, Faction::Aeon, Faction::Cybran, Faction::Seraphim];

/// Follow-up to Phase 214 (2026-12-14): factions whose unit-script weapon bodies are read. A
/// unit script that writes `MainGun = Class(Base) { FxMuzzleFlash = ... }` overrides the base
/// class's effects for that weapon only; the loader used to read `Base` alone. Aeon and
/// Seraphim scripts do this too (UAB2301, UAS0103, UAL0304, UAL0103, UAA0102, XSA0202), but
/// their pixels must not change in this follow-up: the parity table names those rows
/// ([`crate::weapon_fire::script_waiver`]).
pub const SCRIPT_BODY_FACTIONS: &[Faction] = &[Faction::Uef, Faction::Cybran];

/// Phase 215: [`per_weapon_fx`] units of a [`CHARGE_TIMED_FACTIONS`] faction.
pub fn charge_timed_fx(unit_id: &str) -> bool {
    per_weapon_fx(unit_id) && CHARGE_TIMED_FACTIONS.contains(&Faction::from_unit_id(unit_id))
}

/// Phase 208 / 214: per-weapon effects switch: bit 7 = read, bits 0..3 = factions (by
/// [`Faction`] index).
static PER_WEAPON_FX: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Phase 214: the factions [`per_weapon_fx`] is on for, as a mask of `1 << Faction`.
pub fn per_weapon_fx_mask() -> u8 {
    use std::sync::atomic::Ordering;
    let v = PER_WEAPON_FX.load(Ordering::Relaxed);
    if v & 0x80 != 0 {
        return v & 0x0f;
    }
    let m = parse_per_weapon_fx(std::env::var("FARUST_PER_WEAPON_FX").ok().as_deref());
    PER_WEAPON_FX.store(0x80 | m, Ordering::Relaxed);
    m
}

/// Phase 208: [`per_weapon_fx`] is on for at least one faction (`FARUST_PER_WEAPON_FX=0` turns
/// it off for all, the before look for evidence frames, like `FARUST_AEON_POOL=0`).
pub fn per_weapon_fx_enabled() -> bool {
    per_weapon_fx_mask() != 0
}

/// Phase 214: sets the per-weapon faction mask (`1 << Faction` bits) for this process.
pub fn set_per_weapon_fx_factions(mask: u8) {
    PER_WEAPON_FX.store(0x80 | (mask & 0x0f), std::sync::atomic::Ordering::Relaxed);
}

/// Phase 214: the mask bit of `f` (for [`set_per_weapon_fx_factions`]).
pub fn per_weapon_fx_bit(f: Faction) -> u8 {
    faction_bit(f)
}

/// Metadata extracted from a unit blueprint's `Weapon = { ... }` for effect mapping.
#[derive(Debug, Clone)]
pub struct WeaponSpec {
    pub unit_id: String,
    pub faction: Faction,
    pub label: String,
    pub category: String,
    pub projectile_id: Option<String>,
    pub dummy: bool,
    pub damage: f32,
    /// Phase 208: `BeamLifetime` in seconds (`0` when absent).
    pub beam_lifetime: f32,
    /// Phase 215: `MuzzleChargeDelay` in seconds (`0` when absent).
    pub charge_delay: f32,
}

pub fn extract_weapon_specs(unit_id: &str, bp: &Value) -> Vec<WeaponSpec> {
    let faction = Faction::from_unit_id(unit_id);
    let Some(wlist) = bp.get("Weapon") else {
        return Vec::new();
    };
    wlist
        .table_list()
        .into_iter()
        .map(|w| {
            let label = w.get_str("Label").unwrap_or("Weapon").to_string();
            let category = w.get_str("WeaponCategory").unwrap_or("").to_string();
            let projectile_id = w.get_str("ProjectileId").map(norm_asset_path).filter(|s| !s.is_empty());
            let dummy = w.get_bool("DummyWeapon").unwrap_or(false);
            let damage = w.get_f64("Damage").map(|v| finite_or(v, 0.0)).unwrap_or(0.0);
            let beam_lifetime = w.get_f64("BeamLifetime").map(|v| finite_or(v, 0.0).max(0.0)).unwrap_or(0.0);
            let charge_delay = w.get_f64("MuzzleChargeDelay").map(|v| finite_or(v, 0.0).max(0.0)).unwrap_or(0.0);
            WeaponSpec {
                unit_id: unit_id.to_string(),
                faction,
                label,
                category,
                projectile_id,
                dummy,
                damage,
                beam_lifetime,
                charge_delay,
            }
        })
        .collect()
}

/// Resolves a list of template names & direct `.bp` paths against `templates` and `valid_bps`.
fn resolve_bp_list(
    template_names: &[String],
    direct_bps: &[String],
    templates: &BTreeMap<String, Vec<String>>,
    valid_bps: &BTreeSet<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_valid = |p: &str| {
        let n = norm_asset_path(p);
        if valid_bps.contains(&n) && !out.contains(&n) {
            out.push(n);
        }
    };
    for name in template_names {
        if let Some(list) = templates.get(name) {
            for p in list {
                push_valid(p);
            }
        }
    }
    for p in direct_bps {
        push_valid(p);
    }
    out
}

/// Faction + category fallback template candidates (all real `EffectTemplates.lua` names).
fn fallback_templates(
    faction: Faction,
    category: &str,
    label: &str,
) -> (&'static [&'static str], &'static [&'static str]) {
    let cat = category.to_ascii_lowercase();
    let lbl = label.to_ascii_lowercase();
    if cat.contains("death") || lbl.contains("death") {
        if lbl.contains("nuke") || lbl.contains("commander") {
            return (&["TNukeBaseEffects01"], &["TNukeHeadEffects01", "TNukeRings01", "ExplosionEffectsLrg01"]);
        }
        return (&["FlashSml01"], &["ExplosionEffectsMed01", "DefaultHitExplosion01"]);
    }
    if cat.contains("missile") || lbl.contains("missile") || lbl.contains("nuke") {
        return match faction {
            Faction::Uef => {
                (&["TPlasmaCannonLightMuzzleFlash", "FlashSml01"], &["TMissileHit01", "DefaultMissileHit01"])
            }
            Faction::Aeon => (
                &["AMissileMuzzleFlash", "ADisruptorCannonMuzzle01", "FlashSml01"],
                &["AMissileHit01", "DefaultMissileHit01"],
            ),
            Faction::Cybran => (&["CLaserMuzzleFlash01", "FlashSml01"], &["CMissileHit01", "DefaultMissileHit01"]),
            Faction::Seraphim => (
                &["SIFInainoLaunch01", "SDFAireauWeaponMuzzleFlash", "FlashSml01"],
                &["SMissileHit01", "DefaultMissileHit01"],
            ),
        };
    }
    if cat.contains("artillery")
        || cat.contains("bomb")
        || lbl.contains("artillery")
        || lbl.contains("mortar")
        || lbl.contains("bomb")
    {
        return match faction {
            Faction::Uef => {
                (&["TPlasmaCannonHeavyMuzzleFlash", "FlashSml01"], &["TAntiMatterShellHit01", "DefaultHitExplosion01"])
            }
            Faction::Aeon => (
                &["AIFBallisticMortarFlash02", "AQuantumCannonMuzzle01", "FlashSml01"],
                &["AQuarkBombHitUnit01", "DefaultHitExplosion01"],
            ),
            Faction::Cybran => (
                &["CHvyProtonCannonMuzzleflash", "CLaserMuzzleFlash01", "FlashSml01"],
                &["CArtilleryHit01", "DefaultHitExplosion01"],
            ),
            Faction::Seraphim => (
                &["SDFAireauWeaponMuzzleFlash", "FlashSml01"],
                &["SThunthoArtilleryShellHit01", "DefaultHitExplosion01"],
            ),
        };
    }
    if cat.contains("anti air") || lbl.contains("aa") || lbl.contains("flak") {
        return match faction {
            Faction::Uef => (
                &["TPlasmaGatlingCannonMuzzleFlash", "TPlasmaCannonLightMuzzleFlash", "FlashSml01"],
                &["TFragmentationShell01", "DefaultHitExplosion02"],
            ),
            Faction::Aeon => (
                &["AGravitonBolterMuzzleFlash01", "ADisruptorCannonMuzzle01", "FlashSml01"],
                &["AAAZealotMissileHit01", "DefaultHitExplosion02"],
            ),
            Faction::Cybran => (
                &["CElectronBolterMuzzleFlash01", "CLaserMuzzleFlash01", "FlashSml01"],
                &["CAANanoDartHit01", "DefaultHitExplosion02"],
            ),
            Faction::Seraphim => {
                (&["SDFAireauWeaponMuzzleFlash", "FlashSml01"], &["SAALosaareAutoCannonHit", "DefaultHitExplosion02"])
            }
        };
    }
    if cat.contains("anti navy") || lbl.contains("torpedo") || lbl.contains("depth") {
        return match faction {
            Faction::Uef => {
                (&["TPlasmaCannonLightMuzzleFlash", "FlashSml01"], &["TTorpedoHitUnit01", "DefaultHitExplosion02"])
            }
            Faction::Aeon => (&["ADisruptorCannonMuzzle01", "FlashSml01"], &["ATorpedoHit01", "DefaultHitExplosion02"]),
            Faction::Cybran => {
                (&["CElectronBolterMuzzleFlash01", "FlashSml01"], &["CTorpedoHit01", "DefaultHitExplosion02"])
            }
            Faction::Seraphim => {
                (&["SAnaitTorpedoMuzzleFlash", "FlashSml01"], &["STorpedoHit01", "DefaultHitExplosion02"])
            }
        };
    }
    // Direct Fire / Defense / Experimental / default
    match faction {
        Faction::Uef => (
            &["TPlasmaCannonLightMuzzleFlash", "TPlasmaCannonHeavyMuzzleFlash", "FlashSml01"],
            &["TGaussCannonHitUnit01", "DefaultHitExplosion01"],
        ),
        Faction::Aeon => (
            &["ADisruptorCannonMuzzle01", "AQuantumCannonMuzzle01", "FlashSml01"],
            &["ALaserHit01", "DefaultHitExplosion01"],
        ),
        Faction::Cybran => (
            &["CLaserMuzzleFlash01", "CElectronBolterMuzzleFlash01", "FlashSml01"],
            &["CLaserHit01", "DefaultHitExplosion01"],
        ),
        Faction::Seraphim => (
            &["SDFAireauWeaponMuzzleFlash", "SDFSinnutheWeaponMuzzleFlash", "FlashSml01"],
            &["SPhasonLaserHit01", "DefaultHitExplosion01"],
        ),
    }
}

/// Attempts a token match between a projectile stem or weapon label and `EffectTemplates` keys.
fn match_template_by_name(
    faction: Faction,
    proj_id: Option<&str>,
    label: &str,
    templates: &BTreeMap<String, Vec<String>>,
    valid_bps: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let mut tokens: Vec<String> = Vec::new();
    if let Some(pid) = proj_id
        && let Some(file) = pid.rsplit('/').next()
    {
        let stem = file.trim_end_matches("_proj.bp").trim_end_matches(".bp");
        if stem.len() >= 4 {
            tokens.push(stem.to_ascii_lowercase());
            // Strip leading 3-letter FA prefix (e.g. `tdf`, `adf`, `cdf`, `sdf`, `taa`)
            if stem.len() >= 7 {
                tokens.push(stem[3..].to_ascii_lowercase());
            }
        }
    }
    let l = label.to_ascii_lowercase();
    if l.len() >= 5 {
        tokens.push(l);
    }
    if tokens.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let fprefix = faction.prefix_char().to_ascii_lowercase();
    let mut muzzle = Vec::new();
    let mut impact = Vec::new();
    for (tname, bps) in templates {
        let tl = tname.to_ascii_lowercase();
        if !tl.starts_with(fprefix) {
            continue;
        }
        let matched = tokens.iter().any(|tok| tok.len() >= 5 && tl.contains(tok.as_str()));
        if !matched {
            continue;
        }
        let valid: Vec<String> = bps.iter().filter(|p| valid_bps.contains(p.as_str())).cloned().collect();
        if valid.is_empty() {
            continue;
        }
        if tl.contains("muzzle") || tl.contains("flash") {
            if muzzle.is_empty() {
                muzzle = valid;
            }
        } else if (tl.contains("hit") || tl.contains("impact") || tl.contains("explosion")) && impact.is_empty() {
            impact = valid;
        }
        if !muzzle.is_empty() && !impact.is_empty() {
            break;
        }
    }
    (muzzle, impact)
}

/// Maps a single weapon spec using Lua class links, name matching, and faction/category fallback.
#[allow(clippy::too_many_arguments)]
fn map_weapon(
    spec: &WeaponSpec,
    unit_script_weapons: &HashMap<(String, String), String>,
    weapon_classes: &HashMap<String, LuaClassFx>,
    beam_classes: &HashMap<String, LuaClassFx>,
    proj_scripts: &HashMap<String, LuaClassFx>,
    proj_classes: &HashMap<String, LuaClassFx>,
    templates: &BTreeMap<String, Vec<String>>,
    valid_bps: &BTreeSet<String>,
    template_beams: bool,
) -> WeaponEffectPaths {
    let uid_l = spec.unit_id.to_ascii_lowercase();
    let lbl_l = spec.label.to_ascii_lowercase();
    let is_death = spec.category.eq_ignore_ascii_case("Death") || lbl_l.contains("death");

    let mut muzzle = Vec::new();
    let mut impact = Vec::new();
    let mut trails = Vec::new();
    let mut poly_trails = Vec::new();
    let mut beams = Vec::new();
    let mut proj_beams = Vec::new();
    let mut trail_scale = 1.0f32;
    let mut exact_hit = false;
    let mut flash = Vec::new();
    let mut charge = Vec::new();

    let mut script_class = None;
    let mut script_body = false;
    // 1a. Unit script -> WeaponClass -> FxMuzzleFlash / BeamType
    if let Some(wclass) = unit_script_weapons.get(&(uid_l, lbl_l)) {
        let wfx = resolve_class_fx(wclass, weapon_classes);
        // A script body is the synthetic class `<uid>.<label>` (see `load_lua_effect_index`).
        script_body = wclass.contains('.');
        script_class =
            if script_body { weapon_classes.get(wclass).and_then(|c| c.parent.clone()) } else { Some(wclass.clone()) };
        muzzle.extend(resolve_bp_list(&wfx.muzzle, &wfx.direct_bp_muzzle, templates, valid_bps));
        flash = resolve_bp_list(&wfx.flash, &wfx.direct_bp_flash, templates, valid_bps);
        charge = resolve_bp_list(&wfx.charge, &wfx.direct_bp_charge, templates, valid_bps);
        if let Some(ref bt) = wfx.beam_type {
            let bfx = resolve_class_fx(bt, beam_classes);
            // Phase 214: per-weapon units also read `FxBeam = EffectTemplate.X` (the UEF
            // Battlecruiser's Hiro cannon); other units keep the Phase 181 mapping, which
            // reads only quoted paths.
            let from_template =
                if template_beams { resolve_bp_list(&bfx.fx_beam_et, &[], templates, valid_bps) } else { Vec::new() };
            let quoted: &[String] = if from_template.is_empty() { &bfx.fx_beam } else { &from_template };
            for bp in quoted {
                let n = norm_asset_path(bp);
                if valid_bps.contains(&n) && !beams.contains(&n) {
                    beams.push(n);
                }
            }
            impact.extend(resolve_bp_list(&bfx.impact, &bfx.direct_bp_impact, templates, valid_bps));
            let start = resolve_bp_list(&bfx.muzzle, &bfx.direct_bp_muzzle, templates, valid_bps);
            flash.extend(start.iter().filter(|p| !flash.contains(p)).cloned().collect::<Vec<_>>());
            muzzle.extend(start);
        }
        if !muzzle.is_empty() || !beams.is_empty() || !impact.is_empty() {
            exact_hit = true;
        }
    }

    // 1b. ProjectileId -> projectiles/*_script.lua -> ProjectileClass -> FxImpact* / FxTrails / PolyTrail / BeamName
    if let Some(ref pid) = spec.projectile_id
        && let Some(pscript) = proj_scripts.get(pid)
    {
        impact.extend(resolve_bp_list(&pscript.impact, &pscript.direct_bp_impact, templates, valid_bps));
        trails.extend(resolve_bp_list(&pscript.trails, &pscript.direct_bp_trails, templates, valid_bps));
        poly_trails.extend(resolve_bp_list(&pscript.poly_trail, &pscript.direct_bp_poly_trails, templates, valid_bps));
        proj_beams.extend(resolve_bp_list(&[], &pscript.proj_beam, templates, valid_bps));
        if pscript.trail_scale > 0.0 {
            trail_scale = pscript.trail_scale;
        }
        if let Some(ref parent) = pscript.parent {
            let pfx = resolve_class_fx(parent, proj_classes);
            if impact.is_empty() {
                impact.extend(resolve_bp_list(&pfx.impact, &pfx.direct_bp_impact, templates, valid_bps));
            }
            if trails.is_empty() {
                trails.extend(resolve_bp_list(&pfx.trails, &pfx.direct_bp_trails, templates, valid_bps));
            }
            if poly_trails.is_empty() {
                poly_trails.extend(resolve_bp_list(&pfx.poly_trail, &pfx.direct_bp_poly_trails, templates, valid_bps));
            }
            if proj_beams.is_empty() {
                proj_beams.extend(resolve_bp_list(&[], &pfx.proj_beam, templates, valid_bps));
            }
            if pscript.trail_scale <= 0.0 && pfx.trail_scale > 0.0 {
                trail_scale = pfx.trail_scale;
            }
        }
        if !impact.is_empty() || !trails.is_empty() || !poly_trails.is_empty() || !proj_beams.is_empty() {
            exact_hit = true;
        }
    }

    let mut source = if exact_hit { MappingSource::ExactLua } else { MappingSource::Unmapped };

    // 2. Token/stem match against EffectTemplates keys when exact Lua missed muzzle or impact
    if muzzle.is_empty() || impact.is_empty() {
        let (nm, ni) =
            match_template_by_name(spec.faction, spec.projectile_id.as_deref(), &spec.label, templates, valid_bps);
        if muzzle.is_empty() && !nm.is_empty() {
            muzzle = nm;
            if source == MappingSource::Unmapped {
                source = MappingSource::NameMatch;
            }
        }
        if impact.is_empty() && !ni.is_empty() {
            impact = ni;
            if source == MappingSource::Unmapped {
                source = MappingSource::NameMatch;
            }
        }
    }

    // 3. Faction + WeaponCategory authentic FA template fallback
    let (fb_muzzle, fb_impact) = fallback_templates(spec.faction, &spec.category, &spec.label);
    if muzzle.is_empty() {
        for cand in fb_muzzle {
            let resolved = resolve_bp_list(&[(*cand).to_string()], &[], templates, valid_bps);
            if !resolved.is_empty() {
                muzzle = resolved;
                if source == MappingSource::Unmapped {
                    source = MappingSource::FactionCategoryFallback;
                }
                break;
            }
        }
    }
    if impact.is_empty() {
        for cand in fb_impact {
            let resolved = resolve_bp_list(&[(*cand).to_string()], &[], templates, valid_bps);
            if !resolved.is_empty() {
                impact = resolved;
                if source == MappingSource::Unmapped {
                    source = MappingSource::FactionCategoryFallback;
                }
                break;
            }
        }
    }

    // Phase 215: no class flash / charge lists (name match or faction fallback): the shot
    // plays the muzzle list.
    if flash.is_empty() && charge.is_empty() {
        flash = muzzle.clone();
    }
    WeaponEffectPaths {
        is_death,
        muzzle,
        impact,
        trails,
        poly_trails,
        beams,
        proj_beams,
        trail_scale,
        source,
        flash,
        charge,
        charge_delay: spec.charge_delay,
        script_class,
        script_body,
    }
}

// ---------------------------------------------------------------------------
// Compiled runtime effect library + GPU VFX texture array
// ---------------------------------------------------------------------------

/// Ready-to-spawn compiled emitter backed by an FA `EmitterBlueprint` and GPU texture array layer.
#[derive(Debug, Clone)]
pub struct CompiledEmitter {
    pub bp: EmitterBp,
    pub tex_layer: u32,
    pub has_texture: bool,
    pub ramp: ColorRamp,
    /// Precomputed burst particle count per single trigger (clamped for particle budget).
    pub burst_count: usize,
}

/// Ready-to-draw compiled FA `BeamBlueprint`.
#[derive(Debug, Clone)]
pub struct CompiledBeam {
    pub bp: BeamBp,
    pub tex_layer: u32,
    pub has_texture: bool,
}

/// Ready-to-draw compiled FA `TrailEmitterBlueprint`.
#[derive(Debug, Clone)]
pub struct CompiledTrail {
    pub bp: TrailBp,
    pub tex_layer: u32,
    pub has_texture: bool,
    pub ramp: ColorRamp,
}

/// All compiled weapon effects for a unit type (primary combat weapon).
#[derive(Debug, Clone)]
pub struct UnitWeaponFx {
    pub muzzle: Vec<CompiledEmitter>,
    pub impact: Vec<CompiledEmitter>,
    pub trail_emitters: Vec<CompiledEmitter>,
    /// Phase 181: all layered FA `PolyTrail` / `PolyTrails` ribbons (up to 3 — e.g. bright core + outer glow).
    pub poly_trails: Vec<std::sync::Arc<CompiledTrail>>,
    /// Phase 181: projectile-attached finite-length `BeamName` (laser bolt or missile thruster flame).
    pub proj_beam: Option<std::sync::Arc<CompiledBeam>>,
    /// Primary continuous weapon beam (`BeamBlueprint`).
    pub beam: Option<CompiledBeam>,
    /// Phase 181: secondary weapon beam layers (e.g. outer plasma sheath).
    pub extra_beams: Vec<CompiledBeam>,
    /// Phase 181: `FxTrailScale` multiplier (`1.0` default).
    pub trail_scale: f32,
    /// Phase 208: the weapon blueprint's `BeamLifetime` in seconds (`0` = the beam stays on
    /// while the weapon keeps firing, FA `DefaultBeamWeapon` without a lifetime thread).
    pub beam_lifetime: f32,
    /// Phase 215: a [`charge_timed_fx`] weapon with a charge flash: FA's `FxMuzzleFlash` (plus
    /// beam start), drawn at a shot that a timed charge came before. `muzzle` is then what a
    /// shot without one draws (an engagement's first shot: the sim fires at the start of FA's
    /// charge): flash and charge together, at most 3. Empty for every other weapon.
    pub flash: Vec<CompiledEmitter>,
    /// Phase 215: FA's `FxChargeMuzzleFlash` (at most 3), drawn [`Self::charge_lead`] ticks
    /// before the weapon's next shot.
    pub charge: Vec<CompiledEmitter>,
    /// Phase 215: `MuzzleChargeDelay` in whole ticks (`0` = no timed charge).
    pub charge_lead: u32,
}

impl UnitWeaponFx {
    /// Phase 208: sim ticks a beam of this weapon shows after a shot: FA `BeamLifetime`
    /// (rounded up to whole ticks, at least one), or the whole fire cycle `reset_ticks` for a
    /// beam with no lifetime (it stays on between shots while the weapon keeps firing).
    pub fn beam_window_ticks(&self, reset_ticks: u32) -> u32 {
        if self.beam_lifetime > 0.0 {
            ((self.beam_lifetime * MOHO_TICK_HZ - 1e-3).ceil() as u32).max(1)
        } else {
            reset_ticks.max(1)
        }
    }
}

impl Default for UnitWeaponFx {
    fn default() -> Self {
        Self {
            muzzle: Vec::new(),
            impact: Vec::new(),
            trail_emitters: Vec::new(),
            poly_trails: Vec::new(),
            proj_beam: None,
            beam: None,
            extra_beams: Vec::new(),
            trail_scale: 1.0,
            beam_lifetime: 0.0,
            flash: Vec::new(),
            charge: Vec::new(),
            charge_lead: 0,
        }
    }
}

/// Phase 208: one weapon's compiled effects of a [`per_weapon_fx`] unit.
#[derive(Debug, Clone)]
pub struct SlotFx {
    /// Index in the blueprint's `Weapon` list (`WeaponType::bp_slot` in the sim).
    pub slot: u8,
    pub label: String,
    pub fx: UnitWeaponFx,
    /// Phase 214: FA's own emitter counts for this weapon before the Phase 181 budget caps
    /// (`[muzzle, impact, beam layers]`; the compiled `fx` keeps at most 3 / 4 / 2).
    pub fa_counts: [usize; 3],
    /// Phase 215: FA's shot (`FxMuzzleFlash` + beam start) and charge (`FxChargeMuzzleFlash`)
    /// emitter ids, each as the library keeps them (at most 3), for every per-weapon unit
    /// (also where the render still draws them merged, [`charge_timed_fx`] false).
    pub fa_flash: Vec<String>,
    pub fa_charge: Vec<String>,
    /// Phase 215: FA's uncapped `[flash, charge]` counts.
    pub fa_flash_charge_counts: [usize; 2],
    /// Phase 215: `MuzzleChargeDelay` in whole ticks (`0` = FA plays no charge flash).
    pub fa_charge_lead: u32,
    /// Follow-up to Phase 214: the FA weapon class the loader read for this weapon (the unit
    /// script's, aliases resolved; `None` = no script entry) and whether the script's own weapon
    /// body overrides effect fields of it. The parity harness checks both against its own
    /// reading of the raw script ([`crate::weapon_fire::script_weapons`]).
    pub fa_class: Option<String>,
    pub fa_script_body: bool,
}

/// Phase 215: `MuzzleChargeDelay` (s) in whole sim ticks, at least one for a delay above 0
/// (`0` = none: FA then never plays `FxChargeMuzzleFlash`).
pub fn charge_lead_ticks(delay_s: f32) -> u32 {
    if delay_s > 0.0 { ((delay_s * MOHO_TICK_HZ).round() as u32).max(1) } else { 0 }
}

/// Packed uniform-size RGBA8 layers for the GPU `texture_2d_array`.
#[derive(Debug, Clone)]
pub struct VfxTextureArray {
    pub width: u32,
    pub height: u32,
    pub layers: Vec<RgbaImage>,
}

/// Complete render-only FA effect library attached to `LivingBattlefield`.
#[derive(Debug, Clone, Default)]
pub struct EffectLibrary {
    pub by_unit: HashMap<String, UnitWeaponFx>,
    /// Phase 208: every weapon's effects of a [`per_weapon_fx`] unit, by blueprint `Weapon`
    /// slot (death and dummy weapons left out).
    pub by_slot: HashMap<String, Vec<SlotFx>>,
    pub shield_hit: [Vec<CompiledEmitter>; 4],
    /// Build beams of mobile builders (all of a faction's FA template, e.g. Aeon's glow beam
    /// plus its two material strands from `AeonBuildBeams01`).
    pub build_beams: [Vec<CompiledBeam>; 4],
    /// Phase 159: factory build beams (Aeon: `AeonBuildBeams02`; the others share `build_beams`).
    pub factory_build_beams: [Vec<CompiledBeam>; 4],
    pub build_sparks: [Vec<CompiledEmitter>; 4],
    pub explosion_small: Vec<CompiledEmitter>,
    pub explosion_med: Vec<CompiledEmitter>,
    pub explosion_large: Vec<CompiledEmitter>,
    pub nuke: Vec<CompiledEmitter>,
    /// Phase 179: structure idle / ambient emitters by normalized path (`effects/emitters/…`).
    pub idle: HashMap<String, CompiledEmitter>,
    /// Phase 207: the FA emitters of the staged strategic-nuke sequences
    /// ([`crate::nuke_fx::FA_EMITTERS`]), by bare emitter name (`nuke_concussion_ring_01`).
    pub nuke_fa: HashMap<String, CompiledEmitter>,
    /// Phase 207: FA ramps of the nuke controllers' `CreateLightParticle` calls, by bare name.
    pub nuke_ramps: HashMap<String, ColorRamp>,
    /// Phase 207: per texture layer, how its edge looks ([`sprite_edge`]): the nuke emitters
    /// pick a draw mode that keeps the quad's outline invisible, as FA's blend does.
    pub sprite_edges: Vec<SpriteEdge>,
    pub texture_array: Option<VfxTextureArray>,
    /// Follow-up to Phase 217: which sprite textures the effects draw and which found a layer.
    pub sprite_budget: sprites::SpriteBudget,
}

/// Phase 207: what a sprite's border holds (see [`sprite_edge`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpriteEdge {
    /// Clear alpha at the border and the shape in alpha (`ring_white_04`: white RGB, the ring
    /// in alpha; `cloud_smoke_alpha_12`: white RGB, alpha ≤ 18 / 255). FA's additive blend
    /// (`SrcAlpha, One`) masks by alpha.
    AlphaShape,
    /// Opaque black border (`bubble_02`, `ring_03`): the shape is in RGB.
    BlackOpaque,
    #[default]
    Other,
}

/// Phase 207: classifies `img`'s border (mean over the outermost texels).
pub fn sprite_edge(img: &RgbaImage) -> SpriteEdge {
    let (w, h) = (img.width as usize, img.height as usize);
    if w < 2 || h < 2 || img.pixels.len() < w * h * 4 {
        return SpriteEdge::Other;
    }
    let px = |x: usize, y: usize| &img.pixels[(y * w + x) * 4..(y * w + x) * 4 + 4];
    let (mut a, mut rgb, mut n) = (0u64, 0u64, 0u64);
    let mut add = |p: &[u8]| {
        a += u64::from(p[3]);
        rgb += u64::from(p[0].max(p[1]).max(p[2]));
        n += 1;
    };
    for x in 0..w {
        add(px(x, 0));
        add(px(x, h - 1));
    }
    for y in 0..h {
        add(px(0, y));
        add(px(w - 1, y));
    }
    let (a, rgb) = (a / n.max(1), rgb / n.max(1));
    let max_a = img.pixels.as_chunks::<4>().0.iter().map(|p| p[3]).max().unwrap_or(0);
    if a < 12 && (max_a >= 32 || (rgb > 32 && max_a > 0)) {
        SpriteEdge::AlphaShape
    } else if a > 200 && rgb < 12 {
        SpriteEdge::BlackOpaque
    } else {
        SpriteEdge::Other
    }
}

impl EffectLibrary {
    /// Phase 207: see [`Self::sprite_edges`].
    pub fn sprite_edge(&self, layer: u32) -> SpriteEdge {
        self.sprite_edges.get(layer as usize).copied().unwrap_or_default()
    }
}

impl EffectLibrary {
    pub fn is_loaded(&self) -> bool {
        self.texture_array.is_some() && !self.by_unit.is_empty()
    }

    pub fn unit_weapon_fx(&self, unit_id: &str) -> Option<&UnitWeaponFx> {
        self.by_unit.get(unit_id)
    }

    /// Phase 208: the effects of the weapon in blueprint slot `slot` of a [`per_weapon_fx`]
    /// unit (`None` for other units, unknown slots and death / dummy weapons).
    pub fn weapon_slot_fx(&self, unit_id: &str, slot: u8) -> Option<&UnitWeaponFx> {
        self.by_slot.get(unit_id)?.iter().find(|s| s.slot == slot).map(|s| &s.fx)
    }

    /// Phase 214: FA's uncapped `[muzzle, impact, beam layer]` counts of weapon `slot`
    /// ([`SlotFx::fa_counts`]).
    pub fn weapon_slot_fa_counts(&self, unit_id: &str, slot: u8) -> Option<[usize; 3]> {
        self.by_slot.get(unit_id)?.iter().find(|s| s.slot == slot).map(|s| s.fa_counts)
    }

    /// Phase 215: weapon `slot`'s record ([`SlotFx`]: FA's flash / charge lists and counts).
    pub fn weapon_slot(&self, unit_id: &str, slot: u8) -> Option<&SlotFx> {
        self.by_slot.get(unit_id)?.iter().find(|s| s.slot == slot)
    }

    /// Phase 208: the effects of the weapon labelled `label` of a [`per_weapon_fx`] unit.
    pub fn weapon_label_fx(&self, unit_id: &str, label: &str) -> Option<&UnitWeaponFx> {
        self.by_slot.get(unit_id)?.iter().find(|s| s.label.eq_ignore_ascii_case(label)).map(|s| &s.fx)
    }

    /// Phase 179: a compiled structure idle emitter (`path` as a unit script names it).
    /// Phase 207: a compiled nuke-sequence emitter by bare name.
    pub fn nuke_emitter(&self, name: &str) -> Option<&CompiledEmitter> {
        self.nuke_fa.get(name)
    }

    pub fn idle_emitter(&self, path: &str) -> Option<&CompiledEmitter> {
        self.idle.get(&norm_asset_path(path))
    }

    pub fn shield_hit_fx(&self, faction: Faction) -> &[CompiledEmitter] {
        &self.shield_hit[faction as usize]
    }

    /// Build beams of a builder of `faction` (`factory`: a factory building, not an engineer).
    pub fn build_beam_fx(&self, faction: Faction, factory: bool) -> &[CompiledBeam] {
        let i = faction as usize;
        if factory && !self.factory_build_beams[i].is_empty() {
            &self.factory_build_beams[i]
        } else {
            &self.build_beams[i]
        }
    }

    pub fn build_sparks_fx(&self, faction: Faction) -> &[CompiledEmitter] {
        &self.build_sparks[faction as usize]
    }

    pub fn explosion_fx(&self, radius: f32) -> &[CompiledEmitter] {
        if radius >= 4.5 && !self.explosion_large.is_empty() {
            &self.explosion_large
        } else if radius >= 2.0 && !self.explosion_med.is_empty() {
            &self.explosion_med
        } else if !self.explosion_small.is_empty() {
            &self.explosion_small
        } else {
            &self.explosion_med
        }
    }
}

/// Computes a bounded burst count from an emitter's `EmitRateCurve` and `Lifetime`.
pub fn emitter_burst_count(bp: &EmitterBp) -> usize {
    let rate = bp.emit_rate.mid_y().max(bp.emit_rate.max_abs_y() * 0.5).max(0.0);
    let ticks = if bp.lifetime > 0.0 { bp.lifetime.min(2.0) } else { 1.0 };
    let raw = (rate * ticks).round() as usize;
    // Phase 144: keep more of FA's authored rate (sparks 30/s, gate bursts 65/s); the
    // per-class spawn clamp in `vfx::spawn_emitter` applies the budget.
    raw.clamp(1, 16)
}

/// Soft radial white fallback image for texture array layer 0.
fn make_fallback_sprite(size: u32) -> RgbaImage {
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5 - half) / half;
            let dy = (y as f32 + 0.5 - half) / half;
            let d = (dx * dx + dy * dy).sqrt();
            let a = (1.0 - d).clamp(0.0, 1.0).powf(1.6);
            let u = (a * 255.0).round() as u8;
            let i = ((y * size + x) * 4) as usize;
            pixels[i] = 255;
            pixels[i + 1] = 255;
            pixels[i + 2] = 255;
            pixels[i + 3] = u;
        }
    }
    RgbaImage { width: size, height: size, pixels }
}

/// Loads Lua templates & class links from `lua.scd`, `projectiles.scd`, and `units.scd`.
struct LuaEffectIndex {
    templates: BTreeMap<String, Vec<String>>,
    weapon_classes: HashMap<String, LuaClassFx>,
    beam_classes: HashMap<String, LuaClassFx>,
    proj_classes: HashMap<String, LuaClassFx>,
    proj_scripts: HashMap<String, LuaClassFx>,
    unit_script_weapons: HashMap<(String, String), String>,
    /// Phase 215: the same with the script's `local Alias = module.Class` lines resolved (the
    /// Tempest's `ADFCannonOblivionWeapon` is `ADFCannonOblivionWeapon02`), for
    /// [`charge_timed_fx`] units; the other units keep the unresolved map and their look.
    unit_script_weapons_fa: HashMap<(String, String), String>,
}

/// Phase 215: a unit script's `local Alias = <module>.Class` lines (`Alias != Class`), e.g.
/// `local CDFLaserDisintegratorWeapon = cWeapons.CDFLaserDisintegratorWeapon01`.
fn parse_unit_script_aliases(lua_text: &str) -> HashMap<String, String> {
    let clean = strip_lua_comments(lua_text);
    let mut out = HashMap::new();
    for line in clean.lines() {
        let Some(rest) = line.trim().strip_prefix("local ") else {
            continue;
        };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let (alias, rhs) = (lhs.trim(), rhs.trim().trim_end_matches(';').trim());
        if !is_ident(alias) || rhs.starts_with("Class") || !rhs.contains('.') {
            continue;
        }
        let class = rhs.rsplit('.').next().unwrap_or("").trim();
        if is_ident(class) && class != alias {
            out.insert(alias.to_string(), class.to_string());
        }
    }
    out
}

impl LuaClassFx {
    /// Follow-up to Phase 214: the class body assigns at least one effect field.
    fn sets_any(&self) -> bool {
        self.flash_set
            || self.charge_set
            || self.beam_type.is_some()
            || !self.muzzle.is_empty()
            || !self.impact.is_empty()
            || !self.trails.is_empty()
            || !self.poly_trail.is_empty()
            || !self.fx_beam.is_empty()
            || !self.fx_beam_et.is_empty()
            || !self.direct_bp_muzzle.is_empty()
            || !self.direct_bp_impact.is_empty()
            || !self.direct_bp_trails.is_empty()
            || !self.direct_bp_poly_trails.is_empty()
    }
}

/// Follow-up to Phase 214: the effect fields a unit script's weapon bodies assign, by label
/// (lower case): `RightRiotgun = Class(TDFRiotWeapon) { FxMuzzleFlash = EffectTemplate.X },`
/// overrides `TDFRiotWeapon`'s flash for that weapon (FA builds a subclass). Only fields at the
/// body's top level count (not those of a nested `IdleState = State(..) { .. }`); the header may
/// put its `{` on the next line. `parent` is the class named in `Class(..)`, before aliases.
/// Labels whose body sets no effect field are left out.
fn parse_unit_script_weapon_bodies(lua_text: &str) -> HashMap<String, LuaClassFx> {
    struct Frame {
        label: String,
        fx: LuaClassFx,
        /// Brace depth before the body's `{`.
        base: i32,
        open: bool,
        ctx: ActiveFxField,
        ctx_depth: i32,
    }
    let clean = strip_lua_comments(lua_text);
    let mut out = HashMap::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut depth = 0i32;
    let close = |f: Frame, out: &mut HashMap<String, LuaClassFx>| {
        if f.fx.sets_any() {
            out.insert(f.label, f.fx);
        }
    };
    for line in clean.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        // A header whose `{` did not follow on the next line was no class body.
        if stack.last().is_some_and(|f| !f.open) && !t.starts_with('{') {
            stack.pop();
        }
        let before = depth;
        depth += count_braces(t);
        let header = t.split_once('=').and_then(|(lhs, rhs)| {
            let (label, rhs) = (lhs.trim(), rhs.trim());
            (is_ident(label) && rhs.starts_with("Class") && rhs.contains('('))
                .then(|| extract_class_parent(rhs).map(|p| (label.to_ascii_lowercase(), p)))
                .flatten()
        });
        if let Some((label, parent)) = header {
            let open = t.contains('{');
            let f = Frame {
                label,
                fx: LuaClassFx { parent: Some(parent), ..LuaClassFx::default() },
                base: before,
                open,
                ctx: ActiveFxField::None,
                ctx_depth: 0,
            };
            if open && depth <= before {
                close(f, &mut out); // `Class(Base) {}`
            } else {
                stack.push(f);
            }
            continue;
        }
        let Some(f) = stack.last_mut() else {
            continue;
        };
        if !f.open {
            f.open = true; // the `{` line of a header
        } else {
            let (rel_before, rel_after) = (before - f.base, depth - f.base);
            if rel_before == 1 || f.ctx != ActiveFxField::None {
                extract_fx_fields_from_line(t, &mut f.fx, &mut f.ctx, &mut f.ctx_depth, rel_after);
                if rel_after <= f.ctx_depth {
                    f.ctx = ActiveFxField::None;
                }
            }
        }
        while stack.last().is_some_and(|f| f.open && depth <= f.base) {
            if let Some(f) = stack.pop() {
                close(f, &mut out);
            }
        }
    }
    out
}

fn load_lua_effect_index(game_dir: &Path) -> LuaEffectIndex {
    let gamedata = scd::gamedata_dir(game_dir);
    let lua_scd = gamedata.join("lua.scd");
    let proj_scd = gamedata.join("projectiles.scd");
    let units_scd = gamedata.join("units.scd");

    let (lua_files, proj_files, unit_scripts) = std::thread::scope(|s| {
        let j1 = s.spawn(|| {
            scd::read_scd_matching(&lua_scd, |n| {
                let l = norm_asset_path(n);
                matches!(
                    l.as_str(),
                    "lua/effecttemplates.lua"
                        | "lua/terranweapons.lua"
                        | "lua/aeonweapons.lua"
                        | "lua/cybranweapons.lua"
                        | "lua/seraphimweapons.lua"
                        | "lua/sim/defaultweapons.lua"
                        | "lua/defaultcollisionbeams.lua"
                        | "lua/terranprojectiles.lua"
                        | "lua/aeonprojectiles.lua"
                        | "lua/cybranprojectiles.lua"
                        | "lua/seraphimprojectiles.lua"
                        | "lua/sim/defaultprojectiles.lua"
                )
            })
            .unwrap_or_default()
        });
        let j2 = s.spawn(|| {
            scd::read_scd_matching(&proj_scd, |n| n.to_ascii_lowercase().ends_with("_script.lua")).unwrap_or_default()
        });
        let j3 = s.spawn(|| {
            scd::read_scd_matching(&units_scd, |n| n.to_ascii_lowercase().ends_with("_script.lua")).unwrap_or_default()
        });
        (j1.join().unwrap_or_default(), j2.join().unwrap_or_default(), j3.join().unwrap_or_default())
    });

    let mut templates = BTreeMap::new();
    let mut weapon_classes = HashMap::new();
    let mut beam_classes = HashMap::new();
    let mut proj_classes = HashMap::new();

    for (name, bytes) in lua_files {
        let l = norm_asset_path(&name);
        let text = String::from_utf8_lossy(&bytes);
        if l == "lua/effecttemplates.lua" {
            templates = parse_effect_templates(&text);
        } else if l == "lua/defaultcollisionbeams.lua" {
            parse_lua_class_fx(&text, &mut beam_classes);
        } else if l.contains("weapon") {
            parse_lua_class_fx(&text, &mut weapon_classes);
        } else if l.contains("projectile") {
            parse_lua_class_fx(&text, &mut proj_classes);
        }
    }

    let mut proj_scripts = HashMap::new();
    for (name, bytes) in proj_files {
        let n = norm_asset_path(&name);
        if let Some(stem) = n.strip_suffix("_script.lua") {
            let proj_bp = format!("{stem}_proj.bp");
            let text = String::from_utf8_lossy(&bytes);
            proj_scripts.insert(proj_bp, parse_projectile_script(&text));
        }
    }

    let mut unit_script_weapons = HashMap::new();
    let mut unit_script_weapons_fa = HashMap::new();
    let mut body_classes: Vec<(String, LuaClassFx)> = Vec::new();
    for (name, bytes) in unit_scripts {
        let file = norm_asset_path(&name);
        let fname = file.rsplit('/').next().unwrap_or(&file);
        if let Some(uid) = fname.strip_suffix("_script.lua") {
            let text = String::from_utf8_lossy(&bytes);
            let aliases = parse_unit_script_aliases(&text);
            // Follow-up to Phase 214: a Cybran / UEF weapon body with its own effect fields is
            // the synthetic class `<uid>.<label>` (a name no Lua class can have) over the
            // alias-resolved base class.
            let mut bodies = if SCRIPT_BODY_FACTIONS.contains(&Faction::from_unit_id(uid)) {
                parse_unit_script_weapon_bodies(&text)
            } else {
                HashMap::new()
            };
            for (lbl, cls) in parse_unit_script_weapons(&text) {
                let real = aliases.get(&cls).filter(|c| weapon_classes.contains_key(*c)).unwrap_or(&cls).clone();
                let fa = match bodies.remove(&lbl) {
                    Some(mut body) => {
                        let name = format!("{uid}.{lbl}");
                        body.parent = Some(real);
                        body_classes.push((name.clone(), body));
                        name
                    }
                    None => real,
                };
                unit_script_weapons_fa.insert((uid.to_string(), lbl.clone()), fa);
                unit_script_weapons.insert((uid.to_string(), lbl), cls);
            }
        }
    }
    weapon_classes.extend(body_classes);

    LuaEffectIndex {
        templates,
        weapon_classes,
        beam_classes,
        proj_classes,
        proj_scripts,
        unit_script_weapons,
        unit_script_weapons_fa,
    }
}

/// Loads and compiles the FA `EffectLibrary` for every unit in `unit_ids` (plus global
/// shield/build/explosion/nuke effects) in parallel.
pub fn load_effect_library(game_dir: &Path, unit_ids: &[String]) -> EffectLibrary {
    load_effect_library_with(game_dir, unit_ids, &[])
}

/// [`load_effect_library`] plus (Phase 179) the structure idle emitters `idle_paths` (compiled
/// into [`EffectLibrary::idle`]; their sprites rank after every weapon / burst sprite).
pub fn load_effect_library_with(game_dir: &Path, unit_ids: &[String], idle_paths: &[String]) -> EffectLibrary {
    let gamedata = scd::gamedata_dir(game_dir);
    let effects_scd = gamedata.join("effects.scd");
    let units_scd = gamedata.join("units.scd");
    let textures_scd = gamedata.join("textures.scd");
    if !effects_scd.is_file() {
        return EffectLibrary::default();
    }

    let wanted_units: BTreeSet<String> = unit_ids
        .iter()
        .map(|id| {
            let l = id.to_ascii_lowercase();
            format!("units/{l}/{l}_unit.bp")
        })
        .collect();

    // Sweep archives in parallel: Lua index + unit blueprints + effects.scd blueprint list.
    let (lua_idx, unit_bps_raw, effect_bps_raw) = std::thread::scope(|s| {
        let j_lua = s.spawn(|| load_lua_effect_index(game_dir));
        let j_units = s.spawn(|| {
            scd::read_scd_matching(&units_scd, |n| wanted_units.contains(&norm_asset_path(n))).unwrap_or_default()
        });
        let j_eff = s.spawn(|| {
            scd::read_scd_matching(&effects_scd, |n| n.to_ascii_lowercase().ends_with(".bp")).unwrap_or_default()
        });
        (
            j_lua.join().unwrap_or_else(|_| LuaEffectIndex {
                templates: BTreeMap::new(),
                weapon_classes: HashMap::new(),
                beam_classes: HashMap::new(),
                proj_classes: HashMap::new(),
                proj_scripts: HashMap::new(),
                unit_script_weapons: HashMap::new(),
                unit_script_weapons_fa: HashMap::new(),
            }),
            j_units.join().unwrap_or_default(),
            j_eff.join().unwrap_or_default(),
        )
    });

    let effect_raw_map: HashMap<String, Vec<u8>> =
        effect_bps_raw.into_iter().map(|(k, v)| (norm_asset_path(&k), v)).collect();
    let valid_bps: BTreeSet<String> = effect_raw_map.keys().cloned().collect();

    // Map primary combat weapon for each catalog unit (Phase 208: plus every weapon of a
    // [`per_weapon_fx`] unit, by blueprint slot).
    let threads = default_thread_count();
    struct SlotPaths {
        slot: u8,
        label: String,
        life: f32,
        m: WeaponEffectPaths,
    }
    let all_mappings: Vec<(String, WeaponEffectPaths, Vec<SlotPaths>)> =
        par_map_ordered(&unit_bps_raw, threads, |_, (path, bytes)| {
            let uid = blueprint::unit_id_from_path(path);
            let bp = blueprint::parse_blueprint(&String::from_utf8_lossy(bytes)).ok()?;
            let specs = extract_weapon_specs(&uid, &bp);
            // Pick primary non-death, non-dummy combat weapon with highest damage (preferring
            // standard primary weapons over ACU Overcharge / Tactical Missile upgrades so regular
            // shots use the unit's real main gun effects).
            let regular = |w: &&WeaponSpec| {
                let l = w.label.to_ascii_lowercase();
                !w.dummy
                    && !w.category.eq_ignore_ascii_case("Death")
                    && !l.contains("death")
                    && !l.contains("overcharge")
                    && !l.contains("billy")
            };
            let primary = specs
                .iter()
                .filter(regular)
                .max_by(|a, b| a.damage.total_cmp(&b.damage))
                .or_else(|| {
                    specs
                        .iter()
                        .filter(|w| {
                            !w.dummy
                                && !w.category.eq_ignore_ascii_case("Death")
                                && !w.label.to_ascii_lowercase().contains("death")
                        })
                        .max_by(|a, b| a.damage.total_cmp(&b.damage))
                })
                .or_else(|| specs.first())?;
            let map = |w: &WeaponSpec| {
                map_weapon(
                    w,
                    if charge_timed_fx(&uid) { &lua_idx.unit_script_weapons_fa } else { &lua_idx.unit_script_weapons },
                    &lua_idx.weapon_classes,
                    &lua_idx.beam_classes,
                    &lua_idx.proj_scripts,
                    &lua_idx.proj_classes,
                    &lua_idx.templates,
                    &valid_bps,
                    per_weapon_fx(&uid),
                )
            };
            let mapped = map(primary);
            let slots: Vec<SlotPaths> = if per_weapon_fx(&uid) {
                specs
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| !w.dummy && !w.category.eq_ignore_ascii_case("Death"))
                    .filter_map(|(i, w)| {
                        Some(SlotPaths {
                            slot: u8::try_from(i).ok()?,
                            label: w.label.clone(),
                            life: w.beam_lifetime,
                            m: map(w),
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Some((uid, mapped, slots))
        })
        .into_iter()
        .flatten()
        .collect();
    let mut unit_mappings: Vec<(String, WeaponEffectPaths)> = Vec::with_capacity(all_mappings.len());
    let mut slot_mappings: Vec<(String, Vec<SlotPaths>)> = Vec::new();
    for (uid, m, slots) in all_mappings {
        if !slots.is_empty() {
            slot_mappings.push((uid.clone(), slots));
        }
        unit_mappings.push((uid, m));
    }

    // Global template paths (shields, build beams/sparks, explosions, nukes).
    let tpl_paths = |names: &[&str]| -> Vec<String> {
        let mut out = Vec::new();
        for &n in names {
            if let Some(list) = lua_idx.templates.get(n) {
                for p in list {
                    if valid_bps.contains(p) && !out.contains(p) {
                        out.push(p.clone());
                    }
                }
            }
        }
        out
    };
    let shield_paths: [Vec<String>; 4] = [
        tpl_paths(&["UEFShieldHit01"]),
        tpl_paths(&["AeonShieldHit01"]),
        tpl_paths(&["CybranShieldHit01"]),
        tpl_paths(&["SeraphimShieldHit01"]),
    ];
    // Phase 159: every beam of the faction's FA template (Aeon draws a glow beam plus two
    // material strands; farust used to keep only the first, the faint glow).
    let fallback_beam =
        |p: &str| -> Vec<String> { if valid_bps.contains(p) { vec![p.to_string()] } else { Vec::new() } };
    let or_fallback =
        |v: Vec<String>| if v.is_empty() { fallback_beam("effects/emitters/build_beam_01_emit.bp") } else { v };
    let build_beam_paths: [Vec<String>; 4] = [
        fallback_beam("effects/emitters/build_beam_01_emit.bp"),
        or_fallback(tpl_paths(&["AeonBuildBeams01"])),
        fallback_beam("effects/emitters/build_beam_02_emit.bp"),
        or_fallback(tpl_paths(&["SeraphimBuildBeams01"])),
    ];
    let factory_beam_paths: [Vec<String>; 4] = [Vec::new(), tpl_paths(&["AeonBuildBeams02"]), Vec::new(), Vec::new()];
    let build_spark_paths: [Vec<String>; 4] = [
        tpl_paths(&["DefaultBuildUnit01", "CybranBuildSparks01"]),
        tpl_paths(&["DefaultBuildUnit01"]),
        tpl_paths(&["CybranBuildSparks01", "CybranBuildFlash01"]),
        tpl_paths(&["DefaultBuildUnit01"]),
    ];
    let exp_small_paths = tpl_paths(&["ExplosionEffectsSml01", "DefaultHitExplosion02"]);
    let exp_med_paths = tpl_paths(&["ExplosionEffectsMed01", "DefaultHitExplosion01"]);
    let exp_large_paths = tpl_paths(&["ExplosionEffectsLrg01", "ConcussionRingLrg01"]);
    let nuke_paths = tpl_paths(&["TNukeRings01", "TNukeHeadEffects01", "TNukeBaseEffects01", "TNukeFlavorPlume01"]);

    // Collect every actually-referenced effect blueprint path so we only parse & decode what's used.
    let mut used_bps: BTreeSet<String> = BTreeSet::new();
    for (_, m) in &unit_mappings {
        for p in m.muzzle.iter().take(3) {
            used_bps.insert(p.clone());
        }
        for p in m.impact.iter().take(4) {
            used_bps.insert(p.clone());
        }
        for p in m.trails.iter().take(2) {
            used_bps.insert(p.clone());
        }
        for p in m.poly_trails.iter().take(3) {
            used_bps.insert(p.clone());
        }
        for p in m.beams.iter().take(2) {
            used_bps.insert(p.clone());
        }
        for p in m.proj_beams.iter().take(1) {
            used_bps.insert(p.clone());
        }
    }
    for list in shield_paths.iter().chain(build_spark_paths.iter()).chain([
        &exp_small_paths,
        &exp_med_paths,
        &exp_large_paths,
        &nuke_paths,
    ]) {
        for p in list.iter().take(5) {
            used_bps.insert(p.clone());
        }
    }
    for p in build_beam_paths.iter().chain(&factory_beam_paths).flatten() {
        used_bps.insert(p.clone());
    }
    let idle_list: BTreeSet<String> =
        idle_paths.iter().map(|p| norm_asset_path(p)).filter(|p| valid_bps.contains(p)).collect();
    let idle_only: BTreeSet<String> = idle_list.iter().filter(|p| !used_bps.contains(*p)).cloned().collect();
    used_bps.extend(idle_list.iter().cloned());
    // Phase 208: the other weapons of per-weapon units. Their sprites rank after every primary
    // weapon, burst and idle sprite, so the texture layers of everything else stay as they were.
    let mut slot_only: BTreeSet<String> = BTreeSet::new();
    for (uid, slots) in &slot_mappings {
        // Phase 215: a timed charge draws its flash and charge lists on their own.
        let timed = charge_timed_fx(uid);
        for SlotPaths { m, .. } in slots {
            let paths = m.muzzle.iter().take(3).chain(m.impact.iter().take(4)).chain(m.trails.iter().take(2));
            let paths = paths.chain(m.poly_trails.iter().take(3)).chain(m.beams.iter().take(2));
            let split = m.flash.iter().take(3).chain(m.charge.iter().take(3)).filter(|_| timed);
            for p in paths.chain(m.proj_beams.iter().take(1)).chain(split) {
                if !used_bps.contains(p) {
                    slot_only.insert(p.clone());
                }
            }
        }
    }
    used_bps.extend(slot_only.iter().cloned());
    // Phase 207: the staged nuke sequences' emitters; their sprites rank after everything else.
    let nuke_path = |n: &str| format!("effects/emitters/{n}_emit.bp");
    // Phase 217: the death emitters ride along (same lookup, sprites after everything else).
    let nuke_only: BTreeSet<String> = crate::nuke_fx::FA_EMITTERS
        .iter()
        .chain(crate::death_fx::FA_EMITTERS)
        .map(|n| nuke_path(n))
        .filter(|p| valid_bps.contains(p) && !used_bps.contains(p))
        .collect();
    used_bps.extend(nuke_only.iter().cloned());

    // Parse all used effect blueprints in parallel.
    let used_list: Vec<String> = used_bps.into_iter().collect();
    let parsed_bps: HashMap<String, EffectBp> = par_map_ordered(&used_list, threads, |_, path| {
        let bytes = effect_raw_map.get(path)?;
        let bp = parse_effect_blueprint(&String::from_utf8_lossy(bytes)).ok()?;
        Some((path.clone(), bp))
    })
    .into_iter()
    .flatten()
    .collect();

    // Tally sprite textures by frequency + collect ramp textures.
    let mut sprite_freq: HashMap<String, usize> = HashMap::new();
    let mut ramp_paths: BTreeSet<String> = BTreeSet::new();
    for (path, bp) in &parsed_bps {
        match bp {
            // Phase 179: idle-only sprites rank after every weapon / burst sprite (below);
            // Phase 208: per-weapon-only sprites after those.
            EffectBp::Emitter(e)
                if idle_only.contains(path) || slot_only.contains(path) || nuke_only.contains(path) =>
            {
                if !e.ramp_texture.is_empty() {
                    ramp_paths.insert(e.ramp_texture.clone());
                }
            }
            EffectBp::Emitter(e) => {
                if !e.texture.is_empty() {
                    *sprite_freq.entry(e.texture.clone()).or_insert(0) += 1;
                }
                if !e.ramp_texture.is_empty() {
                    ramp_paths.insert(e.ramp_texture.clone());
                }
            }
            EffectBp::Beam(_) | EffectBp::Trail(_) if slot_only.contains(path) => {
                if let EffectBp::Trail(t) = bp
                    && !t.ramp_texture.is_empty()
                {
                    ramp_paths.insert(t.ramp_texture.clone());
                }
            }
            EffectBp::Beam(b) => {
                if !b.texture.is_empty() {
                    *sprite_freq.entry(b.texture.clone()).or_insert(0) += 25; // guarantee beams in texture array
                }
            }
            EffectBp::Trail(t) => {
                if !t.repeat_texture.is_empty() {
                    *sprite_freq.entry(t.repeat_texture.clone()).or_insert(0) += 20; // guarantee poly-trails
                }
                if !t.ramp_texture.is_empty() {
                    ramp_paths.insert(t.ramp_texture.clone());
                }
            }
            EffectBp::Other { .. } => {}
        }
    }

    let mut candidates: BTreeSet<String> = sprite_freq.keys().cloned().collect();
    for p in idle_only.iter().chain(&slot_only).chain(&nuke_only) {
        match parsed_bps.get(p) {
            Some(EffectBp::Emitter(e)) if !e.texture.is_empty() => candidates.insert(e.texture.clone()),
            Some(EffectBp::Beam(b)) if !b.texture.is_empty() => candidates.insert(b.texture.clone()),
            Some(EffectBp::Trail(t)) if !t.repeat_texture.is_empty() => candidates.insert(t.repeat_texture.clone()),
            _ => false,
        };
    }

    // Select up to MAX_VFX_TEX_LAYERS - 1 most-used sprite textures (layer 0 = fallback).
    let mut sprite_ranked: Vec<(String, usize)> = sprite_freq.into_iter().collect();
    sprite_ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sprite_ranked.truncate(MAX_VFX_TEX_LAYERS.saturating_sub(1));
    let mut idle_tex: Vec<String> = idle_only
        .iter()
        .filter_map(|p| match parsed_bps.get(p) {
            Some(EffectBp::Emitter(e)) if !e.texture.is_empty() => Some(e.texture.clone()),
            _ => None,
        })
        .collect();
    idle_tex.sort();
    idle_tex.dedup();
    for tex in idle_tex {
        if sprite_ranked.len() + 1 >= MAX_VFX_TEX_LAYERS {
            break;
        }
        if !sprite_ranked.iter().any(|(p, _)| *p == tex) {
            sprite_ranked.push((tex, 0));
        }
    }
    let mut slot_tex: Vec<String> = slot_only
        .iter()
        .filter_map(|p| match parsed_bps.get(p) {
            Some(EffectBp::Emitter(e)) if !e.texture.is_empty() => Some(e.texture.clone()),
            Some(EffectBp::Beam(b)) if !b.texture.is_empty() => Some(b.texture.clone()),
            Some(EffectBp::Trail(t)) if !t.repeat_texture.is_empty() => Some(t.repeat_texture.clone()),
            _ => None,
        })
        .collect();
    slot_tex.sort();
    slot_tex.dedup();
    for tex in slot_tex {
        if sprite_ranked.len() + 1 >= MAX_VFX_TEX_LAYERS {
            break;
        }
        if !sprite_ranked.iter().any(|(p, _)| *p == tex) {
            sprite_ranked.push((tex, 0));
        }
    }
    let mut nuke_tex: Vec<String> = nuke_only
        .iter()
        .filter_map(|p| match parsed_bps.get(p) {
            Some(EffectBp::Emitter(e)) if !e.texture.is_empty() => Some(e.texture.clone()),
            _ => None,
        })
        .collect();
    nuke_tex.sort();
    nuke_tex.dedup();
    for tex in nuke_tex {
        if sprite_ranked.len() + 1 >= MAX_VFX_TEX_LAYERS {
            break;
        }
        if !sprite_ranked.iter().any(|(p, _)| *p == tex) {
            sprite_ranked.push((tex, 0));
        }
    }
    for r in crate::nuke_fx::FA_LIGHT_RAMPS {
        ramp_paths.insert(format!("textures/particles/{r}.dds"));
    }
    let wanted_tex: BTreeSet<String> =
        sprite_ranked.iter().map(|(p, _)| p.clone()).chain(ramp_paths.iter().cloned()).collect();

    // Load DDS bytes from textures.scd (and effects.scd fallback).
    let mut raw_dds: HashMap<String, Vec<u8>> = HashMap::new();
    if textures_scd.is_file()
        && let Ok(found) = scd::read_scd_matching(&textures_scd, |n| wanted_tex.contains(&norm_asset_path(n)))
    {
        for (k, v) in found {
            raw_dds.insert(norm_asset_path(&k), v);
        }
    }
    let missing_tex: BTreeSet<String> = wanted_tex.iter().filter(|p| !raw_dds.contains_key(*p)).cloned().collect();
    if !missing_tex.is_empty()
        && let Ok(found) = scd::read_scd_matching(&effects_scd, |n| missing_tex.contains(&norm_asset_path(n)))
    {
        for (k, v) in found {
            raw_dds.entry(norm_asset_path(&k)).or_insert(v);
        }
    }

    // Decode sprite layers in parallel and resize to uniform VFX_TEX_SIZE x VFX_TEX_SIZE.
    let sprite_names: Vec<String> = sprite_ranked.into_iter().map(|(p, _)| p).collect();
    let tried: BTreeSet<String> = sprite_names.iter().cloned().collect();
    let decoded_sprites: Vec<Option<(String, RgbaImage)>> = par_map_ordered(&sprite_names, threads, |_, path| {
        let bytes = raw_dds.get(path)?;
        let img = decode_dds_rgba8(bytes).ok()?;
        let resized = resize_rgba_bilinear(&img, VFX_TEX_SIZE, VFX_TEX_SIZE);
        Some((path.clone(), resized))
    });
    let mut layers: Vec<RgbaImage> = Vec::with_capacity(decoded_sprites.len() + 1);
    layers.push(make_fallback_sprite(VFX_TEX_SIZE));
    let mut tex_layer_map: HashMap<String, u32> = HashMap::new();
    for item in decoded_sprites.into_iter().flatten() {
        if layers.len() >= MAX_VFX_TEX_LAYERS {
            break;
        }
        let idx = layers.len() as u32;
        tex_layer_map.insert(item.0, idx);
        layers.push(item.1);
    }

    // Decode ramp DDS images in parallel.
    let ramp_list: Vec<String> = ramp_paths.into_iter().collect();
    let ramp_images: HashMap<String, RgbaImage> = par_map_ordered(&ramp_list, threads, |_, path| {
        let bytes = raw_dds.get(path)?;
        let img = decode_dds_rgba8(bytes).ok()?;
        Some((path.clone(), img))
    })
    .into_iter()
    .flatten()
    .collect();

    let compile_emitter = |path: &str| -> Option<CompiledEmitter> {
        let EffectBp::Emitter(bp) = parsed_bps.get(path)? else {
            return None;
        };
        let (tex_layer, has_texture) = match tex_layer_map.get(&bp.texture) {
            Some(&l) => (l, true),
            None => (0, false),
        };
        let ramp = if let Some(img) = ramp_images.get(&bp.ramp_texture) {
            let row = if img.height > 1 { (bp.ramp_select.mid_y().abs() / img.height as f32).fract() } else { 0.0 };
            ColorRamp::from_rgba_image(img, row)
        } else {
            ColorRamp::default()
        };
        let burst_count = emitter_burst_count(bp);
        Some(CompiledEmitter { bp: (**bp).clone(), tex_layer, has_texture, ramp, burst_count })
    };
    let compile_emitters = |paths: &[String], cap: usize| -> Vec<CompiledEmitter> {
        paths.iter().filter_map(|p| compile_emitter(p)).take(cap).collect()
    };
    let compile_beam = |path: &str| -> Option<CompiledBeam> {
        let EffectBp::Beam(bp) = parsed_bps.get(path)? else {
            return None;
        };
        let (tex_layer, has_texture) = match tex_layer_map.get(&bp.texture) {
            Some(&l) => (l, true),
            None => (0, false),
        };
        Some(CompiledBeam { bp: bp.clone(), tex_layer, has_texture })
    };
    let compile_trail = |path: &str| -> Option<CompiledTrail> {
        let EffectBp::Trail(bp) = parsed_bps.get(path)? else {
            return None;
        };
        let (tex_layer, has_texture) = match tex_layer_map.get(&bp.repeat_texture) {
            Some(&l) => (l, true),
            None => (0, false),
        };
        let ramp = ramp_images.get(&bp.ramp_texture).map(ColorRamp::from_rgba_image_for_trail).unwrap_or_default();
        Some(CompiledTrail { bp: bp.clone(), tex_layer, has_texture, ramp })
    };

    let compile_fx = |m: &WeaponEffectPaths| -> UnitWeaponFx {
        let muzzle = compile_emitters(&m.muzzle, 3);
        let impact = compile_emitters(&m.impact, 4);
        let trail_emitters = compile_emitters(&m.trails, 2);
        let mut poly_trails: Vec<std::sync::Arc<CompiledTrail>> =
            m.poly_trails.iter().filter_map(|p| compile_trail(p)).take(3).map(std::sync::Arc::new).collect();
        if poly_trails.is_empty() {
            poly_trails = m.trails.iter().filter_map(|p| compile_trail(p)).take(3).map(std::sync::Arc::new).collect();
        }
        let proj_beam = m.proj_beams.iter().find_map(|p| compile_beam(p)).map(std::sync::Arc::new);
        let mut compiled_beams: Vec<CompiledBeam> = m.beams.iter().filter_map(|p| compile_beam(p)).take(2).collect();
        let beam = if compiled_beams.is_empty() { None } else { Some(compiled_beams.remove(0)) };
        let extra_beams = compiled_beams;
        UnitWeaponFx {
            muzzle,
            impact,
            trail_emitters,
            poly_trails,
            proj_beam,
            beam,
            extra_beams,
            trail_scale: m.trail_scale,
            beam_lifetime: 0.0,
            flash: Vec::new(),
            charge: Vec::new(),
            charge_lead: 0,
        }
    };
    let mut by_unit = HashMap::with_capacity(unit_mappings.len());
    for (uid, m) in &unit_mappings {
        by_unit.insert(uid.clone(), compile_fx(m));
    }

    let mut by_slot: HashMap<String, Vec<SlotFx>> = HashMap::with_capacity(slot_mappings.len());
    for (uid, slots) in &slot_mappings {
        let timed = charge_timed_fx(uid);
        let fx = slots
            .iter()
            .map(|sp| {
                let flash = compile_emitters(&sp.m.flash, 3);
                let lead = charge_lead_ticks(sp.m.charge_delay);
                // FA plays `FxChargeMuzzleFlash` only when `MuzzleChargeDelay` > 0.
                let charge = if lead > 0 { compile_emitters(&sp.m.charge, 3) } else { Vec::new() };
                let ids = |v: &[CompiledEmitter]| v.iter().map(|e| e.bp.id.clone()).collect::<Vec<_>>();
                let (fa_flash, fa_charge) = (ids(&flash), ids(&charge));
                let mut fx = UnitWeaponFx { beam_lifetime: sp.life, ..compile_fx(&sp.m) };
                if timed {
                    // Phase 215: a shot without a timed charge before it plays FA's flash and
                    // charge together (at most 3, the Phase 181 muzzle budget per spawn).
                    fx.muzzle = flash.iter().chain(&charge).take(3).cloned().collect();
                    fx.charge_lead = if charge.is_empty() { 0 } else { lead };
                    fx.flash = flash;
                    fx.charge = charge;
                }
                let n_charge = if lead > 0 { sp.m.charge.len() } else { 0 };
                SlotFx {
                    slot: sp.slot,
                    label: sp.label.clone(),
                    fa_counts: [
                        if timed { sp.m.flash.len() } else { sp.m.muzzle.len() },
                        sp.m.impact.len(),
                        sp.m.beams.len(),
                    ],
                    fx,
                    fa_flash,
                    fa_charge,
                    fa_flash_charge_counts: [sp.m.flash.len(), n_charge],
                    fa_charge_lead: lead,
                    fa_class: sp.m.script_class.clone(),
                    fa_script_body: sp.m.script_body,
                }
            })
            .collect();
        by_slot.insert(uid.clone(), fx);
    }

    let shield_hit = std::array::from_fn(|i| compile_emitters(&shield_paths[i], 3));
    let build_beams = std::array::from_fn(|i| build_beam_paths[i].iter().filter_map(|p| compile_beam(p)).collect());
    let factory_build_beams =
        std::array::from_fn(|i| factory_beam_paths[i].iter().filter_map(|p| compile_beam(p)).collect());
    let build_sparks = std::array::from_fn(|i| compile_emitters(&build_spark_paths[i], 2));

    let mut lib = EffectLibrary {
        by_unit,
        by_slot,
        shield_hit,
        build_beams,
        factory_build_beams,
        build_sparks,
        explosion_small: compile_emitters(&exp_small_paths, 4),
        explosion_med: compile_emitters(&exp_med_paths, 4),
        explosion_large: compile_emitters(&exp_large_paths, 5),
        nuke: compile_emitters(&nuke_paths, 5),
        idle: idle_list.iter().filter_map(|p| Some((p.clone(), compile_emitter(p)?))).collect(),
        nuke_fa: crate::nuke_fx::FA_EMITTERS
            .iter()
            .chain(crate::death_fx::FA_EMITTERS)
            .filter_map(|n| Some((n.to_string(), compile_emitter(&nuke_path(n))?)))
            .collect(),
        nuke_ramps: crate::nuke_fx::FA_LIGHT_RAMPS
            .iter()
            .filter_map(|r| {
                let img = ramp_images.get(&format!("textures/particles/{r}.dds"))?;
                Some((r.to_string(), ColorRamp::from_rgba_image(img, 0.0)))
            })
            .collect(),
        sprite_edges: layers.iter().map(sprite_edge).collect(),
        texture_array: Some(VfxTextureArray { width: VFX_TEX_SIZE, height: VFX_TEX_SIZE, layers }),
        sprite_budget: sprites::SpriteBudget::default(),
    };
    lib.sprite_budget = sprites::audit(&mut lib, MAX_VFX_TEX_LAYERS, &candidates, &tried, 0);
    lib
}

// ---------------------------------------------------------------------------
// CLI: `farust effects [--check] [--coverage] [GAME_DIR]`
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct CheckReport {
    pub total_files: usize,
    pub emitters: usize,
    pub beams: usize,
    pub trails: usize,
    pub other: usize,
    pub failures: Vec<(String, String)>,
}

/// Parses every `.bp` file in `effects.scd` and returns counts + failures. Never panics.
pub fn check_all_effect_blueprints(game_dir: &Path) -> Result<CheckReport, String> {
    let scd_path = scd::gamedata_dir(game_dir).join("effects.scd");
    let entries = scd::read_scd_matching(&scd_path, |n| n.to_ascii_lowercase().ends_with(".bp"))
        .map_err(|e| format!("{}: {e}", scd_path.display()))?;
    let threads = default_thread_count();
    let results = par_map_ordered(&entries, threads, |_, (name, bytes)| {
        let text = String::from_utf8_lossy(bytes);
        (name.clone(), parse_effect_blueprint(&text))
    });
    let mut rep = CheckReport { total_files: results.len(), ..CheckReport::default() };
    for (name, res) in results {
        match res {
            Ok(EffectBp::Emitter(_)) => rep.emitters += 1,
            Ok(EffectBp::Beam(_)) => rep.beams += 1,
            Ok(EffectBp::Trail(_)) => rep.trails += 1,
            Ok(EffectBp::Other { .. }) => rep.other += 1,
            Err(e) => rep.failures.push((name, e)),
        }
    }
    Ok(rep)
}

/// Measures FA emitter mapping coverage across all unit weapons in `units.scd`.
pub fn compute_weapon_coverage(game_dir: &Path) -> Result<(CoverageReport, Vec<WeaponEffectPaths>), String> {
    let gamedata = scd::gamedata_dir(game_dir);
    let effects_scd = gamedata.join("effects.scd");
    let units_scd = gamedata.join("units.scd");

    let (lua_idx, eff_entries, unit_entries) = std::thread::scope(|s| {
        let j1 = s.spawn(|| load_lua_effect_index(game_dir));
        let j2 = s.spawn(|| scd::read_scd_matching(&effects_scd, |n| n.to_ascii_lowercase().ends_with(".bp")));
        let j3 = s.spawn(|| scd::read_scd_matching(&units_scd, |n| n.to_ascii_lowercase().ends_with("_unit.bp")));
        (
            j1.join().map_err(|_| "lua index thread panicked".to_string()),
            j2.join().map_err(|_| "effects.scd thread panicked".to_string()),
            j3.join().map_err(|_| "units.scd thread panicked".to_string()),
        )
    });
    let lua_idx = lua_idx?;
    let eff_entries = eff_entries?.map_err(|e| format!("{}: {e}", effects_scd.display()))?;
    let unit_entries = unit_entries?.map_err(|e| format!("{}: {e}", units_scd.display()))?;

    let threads = default_thread_count();
    let valid_bps: BTreeSet<String> = par_map_ordered(&eff_entries, threads, |_, (name, bytes)| {
        let text = String::from_utf8_lossy(bytes);
        matches!(parse_effect_blueprint(&text), Ok(EffectBp::Emitter(_) | EffectBp::Beam(_) | EffectBp::Trail(_)))
            .then(|| norm_asset_path(name))
    })
    .into_iter()
    .flatten()
    .collect();

    let all_specs: Vec<WeaponSpec> = par_map_ordered(&unit_entries, threads, |_, (path, bytes)| {
        let uid = blueprint::unit_id_from_path(path);
        let bp = blueprint::parse_blueprint(&String::from_utf8_lossy(bytes)).ok()?;
        Some(extract_weapon_specs(&uid, &bp))
    })
    .into_iter()
    .flatten()
    .flatten()
    .collect();

    let mut report = CoverageReport {
        templates_loaded: lua_idx.templates.len(),
        valid_effect_bps: valid_bps.len(),
        ..CoverageReport::default()
    };
    let mut mapped_list = Vec::with_capacity(all_specs.len());
    for spec in &all_specs {
        if spec.dummy {
            continue;
        }
        let m = map_weapon(
            spec,
            &lua_idx.unit_script_weapons,
            &lua_idx.weapon_classes,
            &lua_idx.beam_classes,
            &lua_idx.proj_scripts,
            &lua_idx.proj_classes,
            &lua_idx.templates,
            &valid_bps,
            per_weapon_fx(&spec.unit_id),
        );
        report.total_weapons += 1;
        if !m.is_death {
            report.combat_total += 1;
        }
        if m.has_any_fa_effect() {
            report.mapped_weapons += 1;
            if !m.is_death {
                report.combat_mapped += 1;
            }
        }
        match m.source {
            MappingSource::ExactLua => report.exact_lua += 1,
            MappingSource::NameMatch => report.name_match += 1,
            MappingSource::FactionCategoryFallback => report.faction_fallback += 1,
            MappingSource::Unmapped => report.unmapped += 1,
        }
        mapped_list.push(m);
    }
    Ok((report, mapped_list))
}

/// Phase 144: frames in one `effects strip` snapshot.
pub const STRIP_FRAMES: usize = 8;
/// Phase 144: pixel size of one strip frame.
pub const STRIP_FRAME_W: u32 = 256;
pub const STRIP_FRAME_H: u32 = 192;

/// Phase 144: evenly spaced capture times (seconds) over an effect's lifetime.
/// Phase 207: the owner's frame times for nuke strips (s after impact; `0` = the first tick).
pub const NUKE_STRIP_TIMES: [f32; 5] = [0.1, 1.0, 3.0, 6.0, 12.0];

pub fn strip_frame_times(duration: f32, frames: usize) -> Vec<f32> {
    let n = frames.max(2);
    let d = if duration.is_finite() && duration > 0.0 { duration } else { 1.0 };
    (0..n).map(|i| d * i as f32 / (n - 1) as f32).collect()
}

/// Phase 181: flight profile for `farust effects strip projectile:<UNIT_ID>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjStripClass {
    DirectFire,
    Artillery,
    Missile,
    AntiAir,
    Beam,
}

impl ProjStripClass {
    /// Infers the projectile class from a catalog unit (or unit-id heuristic when no catalog is loaded).
    pub fn classify(unit_id: &str, lib: &EffectLibrary, cat: Option<&crate::skirmish::Catalog>) -> Self {
        let lower = unit_id.to_ascii_lowercase();
        if let Some(u) = cat.and_then(|c| c.get(unit_id).or_else(|| c.get(&unit_id.to_ascii_uppercase()))) {
            if u.weapons.iter().any(|w| w.beam) || lib.unit_weapon_fx(&u.id).is_some_and(|w| w.beam.is_some()) {
                return Self::Beam;
            }
            if u.weapons.iter().any(|w| w.anti_air && !w.anti_surface) {
                return Self::AntiAir;
            }
            // Phase 193: any FA ballistic artillery weapon (the T3 mobile artillery fell
            // through to DirectFire).
            if u.weapons.iter().any(|w| w.fire.arty.is_some()) {
                return Self::Artillery;
            }
            if u.weapons.iter().any(|w| w.splash_radius > 0 && w.muzzle_velocity > 0)
                && (lower.contains("0103")
                    || lower.contains("2303")
                    || lower.contains("mortar")
                    || lower.contains("focus_drone")
                    || lower.contains("overwatch")
                    || lower.contains("wreck_cannon"))
            {
                return Self::Artillery;
            }
            if lower.contains("0111")
                || lower.contains("2108")
                || lower.contains("missile")
                || lower.contains("silo")
                || lower.contains("injector")
                || lower.contains("boomer_pod")
                || lower.contains("launch_rack")
            {
                return Self::Missile;
            }
        }
        if lib.unit_weapon_fx(unit_id).is_some_and(|w| w.beam.is_some())
            || matches!(
                lower.as_str(),
                "url0202"
                    | "url0402"
                    | "urb2301"
                    | "ual0401"
                    | "xsb2301"
                    | "xes0307"
                    | "lattice_conduit"
                    | "lattice_arc_drone"
                    | "lattice_prism_drone"
                    | "bloom_strangler_vine"
                    | "bloom_lancer_beetle"
                    | "rustborn_rail_tripod"
            )
        {
            return Self::Beam;
        }
        if lower.contains("0104")
            || lower.contains("2204")
            || lower.contains("2304")
            || lower.contains("puffball")
            || lower.contains("flak")
            || lower.contains("tide_node")
        {
            return Self::AntiAir;
        }
        if lower.contains("0111")
            || lower.contains("2108")
            || lower.contains("missile")
            || lower.contains("silo")
            || lower.contains("injector")
            || lower.contains("boomer_pod")
            || lower.contains("launch_rack")
        {
            return Self::Missile;
        }
        if lower.contains("0103")
            || lower.contains("l0304")
            || lower.contains("2303")
            || lower.contains("mortar")
            || lower.contains("arty")
            || lower.contains("focus_drone")
        {
            return Self::Artillery;
        }
        Self::DirectFire
    }
}

/// What an `effects strip` snapshot shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripKind {
    /// A commander's death (the nuke sequence; Phase 207: its faction's nuke look).
    AcuDeath(crate::nuke_fx::NukeLook),
    /// Any other unit's death, scaled by its world radius in metres.
    Death,
    /// A strategic-nuke impact (Phase 207: per faction look).
    NukeImpact(crate::nuke_fx::NukeLook),
    /// Phase 207: a nuke shot down by the given faction's anti-nuke.
    NukeIntercept(crate::nuke_fx::NukeLook),
    /// The named unit type's primary-weapon impact.
    Impact(String),
    /// Phase 181: full shot lifecycle (muzzle flash -> flight/beam -> impact & clean end).
    Projectile(String, ProjStripClass),
}

/// Phase 144: peak live particles and the finished strip image of one render.
pub struct StripRender {
    pub image: RgbaImage,
    pub peak_particles: usize,
    pub duration: f32,
}

fn strip_spawn(vfx: &mut crate::vfx::VfxSystem, lib: &EffectLibrary, kind: &StripKind, radius_m: f32) {
    let pos = [0.0, 0.6, 0.0];
    let up = [0.0, 1.0, 0.0];
    match kind {
        StripKind::AcuDeath(_) | StripKind::NukeImpact(_) | StripKind::NukeIntercept(_) => {
            if !lib.nuke.is_empty() {
                vfx.spawn_emitters(&lib.nuke, pos, up, 2.5, None, crate::vfx::FxClass::Burst);
            }
            vfx.spawn_acu_nuke(pos);
        }
        StripKind::Death => {
            let rad = (radius_m * 1.4).clamp(0.8, 30.0);
            let fx = lib.explosion_fx(rad);
            if !fx.is_empty() {
                vfx.spawn_emitters(fx, pos, up, (rad * 0.45).clamp(0.6, 4.0), None, crate::vfx::FxClass::Burst);
            } else {
                vfx.spawn_explosion(pos, rad);
            }
        }
        StripKind::Impact(unit_id) => {
            let imp = lib.unit_weapon_fx(unit_id).filter(|w| !w.impact.is_empty()).map(|w| w.impact.as_slice());
            if let Some(imp) = imp {
                vfx.spawn_emitters(imp, pos, up, 1.4, None, crate::vfx::FxClass::Burst);
            } else if !lib.explosion_med.is_empty() {
                vfx.spawn_emitters(&lib.explosion_med, pos, up, 1.2, None, crate::vfx::FxClass::Burst);
            } else {
                vfx.spawn_explosion(pos, 2.6);
            }
        }
        StripKind::Projectile(_, _) => {}
    }
}

/// Phase 181: software-rasterizes a soft glowing ribbon segment into the strip float RGB buffer.
#[allow(clippy::too_many_arguments)]
fn strip_draw_ribbon_seg(
    buf: &mut [f32],
    fw: usize,
    fh: usize,
    p0: [f32; 2],
    p1: [f32; 2],
    w0: f32,
    w1: f32,
    c0: [f32; 4],
    c1: [f32; 4],
    additive: bool,
) {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-4 {
        return;
    }
    let max_w = w0.max(w1).max(1.2);
    let x0 = (p0[0].min(p1[0]) - max_w - 1.0).floor().max(0.0) as usize;
    let x1 = (p0[0].max(p1[0]) + max_w + 1.0).ceil().min((fw - 1) as f32) as usize;
    let y0 = (p0[1].min(p1[1]) - max_w - 1.0).floor().max(0.0) as usize;
    let y1 = (p0[1].max(p1[1]) + max_w + 1.0).ceil().min((fh - 1) as f32) as usize;
    for py in y0..=y1 {
        for px in x0..=x1 {
            let rx = px as f32 - p0[0];
            let ry = py as f32 - p0[1];
            let t = ((rx * dx + ry * dy) / len2).clamp(0.0, 1.0);
            let cx = p0[0] + dx * t;
            let cy = p0[1] + dy * t;
            let dist = (px as f32 - cx).hypot(py as f32 - cy);
            let hw = (w0 + (w1 - w0) * t) * 0.5;
            if dist > hw {
                continue;
            }
            let u = (dist / hw.max(0.5)).clamp(0.0, 1.0);
            let c = [
                c0[0] + (c1[0] - c0[0]) * t,
                c0[1] + (c1[1] - c0[1]) * t,
                c0[2] + (c1[2] - c0[2]) * t,
                c0[3] + (c1[3] - c0[3]) * t,
            ];
            let idx = py * fw + px;
            if additive {
                let core = (-u * u * 5.0).exp();
                let halo = (-u * u * 1.8).exp() * 0.45;
                let a = (core + halo) * (1.0 - u * u) * c[3] * 1.35;
                let hot = core * 0.45;
                buf[idx * 3] += (c[0] + (1.0 - c[0]) * hot) * a;
                buf[idx * 3 + 1] += (c[1] + (1.0 - c[1]) * hot) * a;
                buf[idx * 3 + 2] += (c[2] + (1.0 - c[2]) * hot) * a;
            } else {
                let a = ((-u * u * 2.5).exp() * c[3]).clamp(0.0, 0.85);
                buf[idx * 3] = buf[idx * 3] * (1.0 - a) + c[0] * a;
                buf[idx * 3 + 1] = buf[idx * 3 + 1] * (1.0 - a) + c[1] * a;
                buf[idx * 3 + 2] = buf[idx * 3 + 2] * (1.0 - a) + c[2] * a;
            }
        }
    }
}

fn strip_draw_glow_disc(buf: &mut [f32], fw: usize, fh: usize, cx: f32, cy: f32, r: f32, col: [f32; 4]) {
    let r = r.max(1.5);
    let x0 = ((cx - r) as i32).max(0) as usize;
    let x1 = ((cx + r) as i32).min(fw as i32 - 1).max(0) as usize;
    let y0 = ((cy - r) as i32).max(0) as usize;
    let y1 = ((cy + r) as i32).min(fh as i32 - 1).max(0) as usize;
    for py in y0..=y1 {
        for px in x0..=x1 {
            let d2 = ((px as f32 - cx) / r).powi(2) + ((py as f32 - cy) / r).powi(2);
            if d2 > 1.0 {
                continue;
            }
            let fall = (1.0 - d2).powf(1.6) * col[3] * 1.2;
            let idx = py * fw + px;
            buf[idx * 3] += col[0] * fall;
            buf[idx * 3 + 1] += col[1] * fall;
            buf[idx * 3 + 2] += col[2] * fall;
        }
    }
}

fn proj_strip_pos(cls: ProjStripClass, u: f32) -> [f32; 2] {
    let u = u.clamp(0.0, 1.0);
    let x = -11.0 + 22.0 * u;
    let y = match cls {
        ProjStripClass::DirectFire => 1.5,
        ProjStripClass::Artillery => 1.3 + 9.2 * 4.0 * u * (1.0 - u),
        ProjStripClass::Missile => {
            let climb = (u * 5.0).min(1.0);
            let dive = ((1.0 - u) * 3.5).min(1.0);
            let arc = (climb * dive).powf(0.65);
            1.4 + 7.5 * arc + 0.5 * (u * 12.0).sin() * arc
        }
        ProjStripClass::AntiAir => 1.2 + 11.5 * u,
        ProjStripClass::Beam => 2.2,
    };
    [x, y]
}

fn render_projectile_strip(lib: &EffectLibrary, unit_id: &str, cls: ProjStripClass) -> StripRender {
    let duration = match cls {
        ProjStripClass::DirectFire => 0.85,
        ProjStripClass::Artillery => 2.1,
        ProjStripClass::Missile => 2.0,
        ProjStripClass::AntiAir => 0.75,
        ProjStripClass::Beam => 1.2,
    };
    let extent = 28.0f32;
    let times = strip_frame_times(duration, STRIP_FRAMES);
    let (fw, fh) = (STRIP_FRAME_W as usize, STRIP_FRAME_H as usize);
    let mut img = RgbaImage {
        width: STRIP_FRAME_W * STRIP_FRAMES as u32,
        height: STRIP_FRAME_H,
        pixels: vec![0u8; (STRIP_FRAME_W * STRIP_FRAMES as u32 * STRIP_FRAME_H * 4) as usize],
    };
    let ground = (fh as f32 * 0.80) as usize;
    for f in 0..STRIP_FRAMES {
        for y in 0..fh {
            for x in 0..fw {
                let i = (y * STRIP_FRAMES * fw + f * fw + x) * 4;
                let (r, g, b) = if y >= ground { (24u8, 20, 15) } else { (10, 14, 22) };
                img.pixels[i] = r;
                img.pixels[i + 1] = g;
                img.pixels[i + 2] = b;
                img.pixels[i + 3] = 255;
            }
        }
    }
    let wfx = lib.unit_weapon_fx(unit_id).or_else(|| lib.unit_weapon_fx(&unit_id.to_ascii_uppercase()));
    let style = crate::render_prep::projectile_style(unit_id, [0.45, 0.75, 1.0]);
    let mut vfx = crate::vfx::VfxSystem::new();
    let muzzle = proj_strip_pos(cls, 0.0);
    let target = proj_strip_pos(cls, 1.0);
    let fire_dir = [target[0] - muzzle[0], target[1] - muzzle[1], 0.0];
    // Frame 0: muzzle flash at the muzzle.
    if let Some(w) = wfx
        && !w.muzzle.is_empty()
    {
        vfx.spawn_emitters(&w.muzzle, [muzzle[0], muzzle[1], 0.0], fire_dir, 0.85, None, crate::vfx::FxClass::Weapon);
    } else {
        vfx.spawn_muzzle_flash([muzzle[0], muzzle[1], 0.0], fire_dir, 0.85);
    }

    let ground_py = fh as f32 * 0.80;
    let scale = fw as f32 / extent;
    let to_px = |p: [f32; 2]| [fw as f32 * 0.5 + p[0] * scale, ground_py - p[1] * scale];
    let mut peak = 0usize;
    let mut t_prev = 0.0f32;
    let mut impacted = false;

    for (f, &t) in times.iter().enumerate() {
        let dt = (t - t_prev).max(0.0);
        if dt > 0.0 {
            // Sub-step smoke/emitter trails during flight frames (frames 0..5).
            let sub_steps = 4usize;
            for s in 0..sub_steps {
                let ts = t_prev + dt * ((s + 1) as f32 / sub_steps as f32);
                vfx.step(dt / sub_steps as f32);
                let frac = (ts / (duration * 0.76)).clamp(0.0, 1.0);
                if cls != ProjStripClass::Beam && frac < 1.0 {
                    let p = proj_strip_pos(cls, frac);
                    if cls == ProjStripClass::Missile || cls == ProjStripClass::Artillery {
                        if let Some(w) = wfx
                            && !w.trail_emitters.is_empty()
                        {
                            vfx.spawn_emitter(
                                &w.trail_emitters[0],
                                [p[0], p[1], 0.0],
                                [-1.0, 0.0, 0.0],
                                0.65 * w.trail_scale,
                                None,
                                crate::vfx::FxClass::Trail,
                            );
                        } else {
                            vfx.spawn_missile_trail([p[0], p[1], 0.0]);
                        }
                    } else if let Some(w) = wfx
                        && !w.trail_emitters.is_empty()
                        && s % 2 == 0
                    {
                        vfx.spawn_emitter(
                            &w.trail_emitters[0],
                            [p[0], p[1], 0.0],
                            [-1.0, 0.0, 0.0],
                            0.55 * w.trail_scale,
                            None,
                            crate::vfx::FxClass::Trail,
                        );
                    }
                }
            }
            t_prev = t;
        }
        // Trigger impact on frame 6 (and for beams, active during frames 1..5, off on 6..7).
        let flight_u = f as f32 / 5.5;
        if cls == ProjStripClass::Beam && f == 1 && !impacted {
            impacted = true;
            if let Some(w) = wfx
                && !w.impact.is_empty()
            {
                vfx.spawn_emitters(
                    &w.impact,
                    [target[0], target[1], 0.0],
                    [-1.0, 0.0, 0.0],
                    0.9,
                    None,
                    crate::vfx::FxClass::Burst,
                );
            } else {
                vfx.spawn_explosion([target[0], target[1], 0.0], 1.2);
            }
        } else if cls != ProjStripClass::Beam && f == 6 && !impacted {
            impacted = true;
            if let Some(w) = wfx
                && !w.impact.is_empty()
            {
                vfx.spawn_emitters(
                    &w.impact,
                    [target[0], target[1], 0.0],
                    [0.0, 1.0, 0.0],
                    1.15,
                    None,
                    crate::vfx::FxClass::Burst,
                );
            } else {
                vfx.spawn_explosion([target[0], target[1], 0.0], 1.8);
            }
        }
        peak = peak.max(vfx.active_count());

        let mut buf = vec![0.0f32; fw * fh * 3];
        // Draw particles first (smoke, muzzle flash, impact).
        for slot in 0..vfx.slot_count() {
            let Some(p) = vfx.particle(slot) else { continue };
            let frac = if p.lifetime > 0.0 { (p.age / p.lifetime).clamp(0.0, 1.0) } else { 1.0 };
            let size = p.size_start + (p.size_end - p.size_start) * frac;
            let col = p.ramp.sample(frac);
            if col[3] <= 0.01 || size <= 0.0 {
                continue;
            }
            let cx = fw as f32 * 0.5 + p.pos[0] * scale;
            let cy = ground_py - p.pos[1] * scale;
            let rx = (size * 0.5 * scale).max(1.2);
            let ry = if p.flat { (rx * 0.25).max(1.0) } else { rx };
            let additive = p.mode == 0.0 || p.mode == 5.0 || p.mode == 2.0;
            let x0 = ((cx - rx) as i32).max(0) as usize;
            let x1 = ((cx + rx) as i32).min(fw as i32 - 1).max(0) as usize;
            let y0 = ((cy - ry) as i32).max(0) as usize;
            let y1 = ((cy + ry) as i32).min(fh as i32 - 1).max(0) as usize;
            for py in y0..=y1 {
                for px in x0..=x1 {
                    let dx = (px as f32 - cx) / rx;
                    let dy = (py as f32 - cy) / ry;
                    let d2 = dx * dx + dy * dy;
                    if d2 > 1.0 {
                        continue;
                    }
                    let fall = (1.0 - d2).powf(1.5) * col[3];
                    let idx = py * fw + px;
                    if additive {
                        buf[idx * 3] += col[0] * fall;
                        buf[idx * 3 + 1] += col[1] * fall;
                        buf[idx * 3 + 2] += col[2] * fall;
                    } else {
                        let a = fall.clamp(0.0, 0.85);
                        buf[idx * 3] = buf[idx * 3] * (1.0 - a) + col[0] * a;
                        buf[idx * 3 + 1] = buf[idx * 3 + 1] * (1.0 - a) + col[1] * a;
                        buf[idx * 3 + 2] = buf[idx * 3 + 2] * (1.0 - a) + col[2] * a;
                    }
                }
            }
        }

        // Draw active beam (frames 1..=5) OR in-flight projectile + trails (frames 0..=5).
        if cls == ProjStripClass::Beam {
            if (1..=5).contains(&f) {
                let a = to_px(muzzle);
                let b = to_px(target);
                if let Some(bm) = wfx.and_then(|w| w.beam.as_ref()) {
                    let w_px = (bm.bp.thickness * 4.8 * scale).clamp(3.0, 18.0);
                    let c0 = [
                        bm.bp.start_color[0],
                        bm.bp.start_color[1],
                        bm.bp.start_color[2],
                        bm.bp.start_color[3].max(0.75),
                    ];
                    let c1 = [bm.bp.end_color[0], bm.bp.end_color[1], bm.bp.end_color[2], bm.bp.end_color[3].max(0.75)];
                    strip_draw_ribbon_seg(&mut buf, fw, fh, a, b, w_px, w_px, c0, c1, bm.bp.blend_mode.is_additive());
                    strip_draw_glow_disc(&mut buf, fw, fh, a[0], a[1], 7.0, c0);
                    strip_draw_glow_disc(&mut buf, fw, fh, b[0], b[1], 9.0, c1);
                } else {
                    strip_draw_ribbon_seg(&mut buf, fw, fh, a, b, 5.5, 5.5, style.beam, style.beam, true);
                    strip_draw_glow_disc(&mut buf, fw, fh, a[0], a[1], 7.0, style.muzzle);
                    strip_draw_glow_disc(&mut buf, fw, fh, b[0], b[1], 9.0, style.beam);
                }
            } else if f == 0 {
                let a = to_px(muzzle);
                strip_draw_glow_disc(&mut buf, fw, fh, a[0], a[1], 9.0, style.muzzle);
            }
        } else if f <= 5 {
            let u_cur = (flight_u).clamp(0.02, 0.96);
            let head_w = proj_strip_pos(cls, u_cur);
            let head_px = to_px(head_w);
            let dist_tr = (head_w[0] - muzzle[0]).hypot(head_w[1] - muzzle[1]);
            if f == 0 {
                let mpx = to_px(muzzle);
                strip_draw_glow_disc(&mut buf, fw, fh, mpx[0], mpx[1], 8.5, style.muzzle);
            }
            let mut drew_fa = false;
            if let Some(w) = wfx {
                for poly in &w.poly_trails {
                    let tlen = poly.bp.trail_length.min(dist_tr);
                    if tlen < 0.08 {
                        continue;
                    }
                    let du = (tlen / 23.0).min(u_cur);
                    let w_px = (poly.bp.size * 3.2 * scale).clamp(2.4, 14.0);
                    let add = poly.bp.blend_mode.is_additive();
                    for k in 0..4usize {
                        let t0 = k as f32 / 4.0;
                        let t1 = (k + 1) as f32 / 4.0;
                        let p0 = to_px(proj_strip_pos(cls, (u_cur - du * t0).max(0.0)));
                        let p1 = to_px(proj_strip_pos(cls, (u_cur - du * t1).max(0.0)));
                        let mut c0 = poly.ramp.sample(t0);
                        let mut c1 = poly.ramp.sample(t1);
                        c0[3] *= 1.0 - t0;
                        c1[3] *= 1.0 - t1;
                        strip_draw_ribbon_seg(
                            &mut buf,
                            fw,
                            fh,
                            p0,
                            p1,
                            w_px * (1.0 - 0.6 * t0),
                            w_px * (1.0 - 0.6 * t1),
                            c0,
                            c1,
                            add,
                        );
                    }
                    drew_fa = true;
                }
                if let Some(pb) = w.proj_beam.as_ref().filter(|b| b.bp.length <= 30.0) {
                    let blen = pb.bp.length.min(dist_tr + 0.3);
                    let du = (blen / 23.0).min(u_cur);
                    let tail_px = to_px(proj_strip_pos(cls, (u_cur - du).max(0.0)));
                    let w_px = (pb.bp.thickness * 5.0 * scale).clamp(2.8, 12.0);
                    let c0 = [
                        pb.bp.start_color[0],
                        pb.bp.start_color[1],
                        pb.bp.start_color[2],
                        pb.bp.start_color[3].max(0.8),
                    ];
                    let c1 = [pb.bp.end_color[0], pb.bp.end_color[1], pb.bp.end_color[2], 0.0];
                    strip_draw_ribbon_seg(&mut buf, fw, fh, head_px, tail_px, w_px, w_px * 0.3, c0, c1, true);
                    drew_fa = true;
                }
            }
            if !drew_fa {
                let (max_l, w_px, hc, tc) = match cls {
                    ProjStripClass::Artillery => (3.0f32, 4.2, style.arty_head, style.arty_tail),
                    ProjStripClass::Missile => (2.0f32, 4.0, [1.0, 0.95, 0.75, 0.98], style.exhaust),
                    ProjStripClass::AntiAir => (3.4f32, 3.2, style.aa_head, style.aa_tail),
                    _ => (3.8f32, 3.8, style.head, style.tail),
                };
                let tlen = max_l.min(dist_tr + 0.25);
                let du = (tlen / 23.0).min(u_cur);
                for k in 0..4usize {
                    let t0 = k as f32 / 4.0;
                    let t1 = (k + 1) as f32 / 4.0;
                    let p0 = to_px(proj_strip_pos(cls, (u_cur - du * t0).max(0.0)));
                    let p1 = to_px(proj_strip_pos(cls, (u_cur - du * t1).max(0.0)));
                    let mix = |a: [f32; 4], b: [f32; 4], t: f32| {
                        [
                            a[0] + (b[0] - a[0]) * t,
                            a[1] + (b[1] - a[1]) * t,
                            a[2] + (b[2] - a[2]) * t,
                            (a[3] + (b[3] - a[3]) * t) * (1.0 - t),
                        ]
                    };
                    strip_draw_ribbon_seg(
                        &mut buf,
                        fw,
                        fh,
                        p0,
                        p1,
                        w_px * (1.0 - 0.65 * t0),
                        w_px * (1.0 - 0.65 * t1),
                        mix(hc, tc, t0),
                        mix(hc, tc, t1),
                        true,
                    );
                }
            }
            let core_col = match cls {
                ProjStripClass::Artillery => style.arty_head,
                ProjStripClass::Missile => style.exhaust,
                ProjStripClass::AntiAir => style.aa_head,
                _ => style.glow,
            };
            strip_draw_glow_disc(
                &mut buf,
                fw,
                fh,
                head_px[0],
                head_px[1],
                if cls == ProjStripClass::Artillery { 6.0 } else { 4.8 },
                core_col,
            );
        }

        for y in 0..fh {
            for x in 0..fw {
                let idx = y * fw + x;
                let i = (y * STRIP_FRAMES * fw + f * fw + x) * 4;
                for c in 0..3 {
                    let v = (buf[idx * 3 + c] * 255.0).clamp(0.0, 255.0) as u8;
                    img.pixels[i + c] = img.pixels[i + c].saturating_add(v);
                }
            }
        }
    }
    StripRender { image: img, peak_particles: peak, duration }
}

/// Phase 144: software-renders one effect into an 8-frame strip (side view, CPU particles;
/// no GPU, no sim). Mirrors the death / impact spawns of `render_prep` so the strip shows
/// what the game draws.
pub fn render_strip(lib: &EffectLibrary, kind: &StripKind, radius_m: f32) -> StripRender {
    if let StripKind::Projectile(unit_id, cls) = kind {
        return render_projectile_strip(lib, unit_id, *cls);
    }
    // Phase 207: nukes play FA's staged sequence, framed at the owner's 0 / 1 / 3 / 6 / 12 s.
    let spot = [0.0, 0.6, 0.0];
    let mut seq = match kind {
        StripKind::AcuDeath(l) | StripKind::NukeImpact(l) if crate::nuke_fx::enabled() => {
            Some(crate::nuke_fx::NukeSequence::impact(spot, *l))
        }
        StripKind::NukeIntercept(l) => Some(crate::nuke_fx::NukeSequence::intercept([0.0, 14.0, 0.0], *l)),
        _ => None,
    };
    let (duration, extent) = match kind {
        // The interceptor burst is a few metres wide: framed closer than the nuke.
        StripKind::NukeIntercept(_) => (12.0, 60.0),
        _ if seq.is_some() => (12.0, 240.0),
        StripKind::AcuDeath(_) | StripKind::NukeImpact(_) => (12.0, 110.0),
        StripKind::Death if radius_m >= 6.0 => (7.0, 52.0),
        StripKind::Death => (4.0, 24.0),
        StripKind::Impact(_) => (3.0, 24.0),
        StripKind::Projectile(_, _) => unreachable!(),
    };
    let times = if seq.is_some() { NUKE_STRIP_TIMES.to_vec() } else { strip_frame_times(duration, STRIP_FRAMES) };
    let frames = times.len();
    let (fw, fh) = (STRIP_FRAME_W as usize, STRIP_FRAME_H as usize);
    let mut img = RgbaImage {
        width: STRIP_FRAME_W * frames as u32,
        height: STRIP_FRAME_H,
        pixels: vec![0u8; (STRIP_FRAME_W * frames as u32 * STRIP_FRAME_H * 4) as usize],
    };
    // Dark sky / ground background per frame.
    for f in 0..frames {
        let ground = (fh as f32 * 0.78) as usize;
        for y in 0..fh {
            for x in 0..fw {
                let i = (y * frames * fw + f * fw + x) * 4;
                let (r, g, b) = if y >= ground { (26u8, 20, 13) } else { (10, 13, 20) };
                img.pixels[i] = r;
                img.pixels[i + 1] = g;
                img.pixels[i + 2] = b;
                img.pixels[i + 3] = 255;
            }
        }
    }
    let mut vfx = crate::vfx::VfxSystem::new();
    if seq.is_none() {
        strip_spawn(&mut vfx, lib, kind, radius_m);
    }
    let mut peak = 0usize;
    let mut t_prev = 0.0f32;
    for (f, &t) in times.iter().enumerate() {
        if let Some(sq) = seq.as_mut() {
            // 10 Hz, like the sim-paced live view.
            while t_prev < t - 1e-4 {
                let dt = (t - t_prev).min(0.1);
                sq.advance(dt, &mut vfx, lib);
                vfx.step(dt);
                t_prev += dt;
                peak = peak.max(vfx.active_count());
            }
        } else if t > t_prev {
            vfx.step(t - t_prev);
            t_prev = t;
        }
        peak = peak.max(vfx.active_count());
        let ground_py = fh as f32 * 0.78;
        let scale = fw as f32 / extent;
        // Accumulate additively into a float buffer, alpha-over for smoke.
        let mut buf = vec![0.0f32; fw * fh * 3];
        for slot in 0..vfx.slot_count() {
            let Some(p) = vfx.particle(slot) else { continue };
            let frac = if p.lifetime > 0.0 { (p.age / p.lifetime).clamp(0.0, 1.0) } else { 1.0 };
            let size = p.size_start + (p.size_end - p.size_start) * frac;
            let col = p.ramp.sample(frac);
            if col[3] <= 0.01 || size <= 0.0 {
                continue;
            }
            let cx = fw as f32 * 0.5 + p.pos[0] * scale;
            let cy = ground_py - p.pos[1] * scale;
            let rx = (size * 0.5 * scale).max(1.0);
            let ry = if p.flat { (rx * 0.22).max(1.0) } else { rx };
            let additive = p.mode == 0.0 || p.mode == 5.0 || p.mode == 2.0;
            let x0 = ((cx - rx) as i32).max(0) as usize;
            let x1 = ((cx + rx) as i32).min(fw as i32 - 1).max(0) as usize;
            let y0 = ((cy - ry) as i32).max(0) as usize;
            let y1 = ((cy + ry) as i32).min(fh as i32 - 1).max(0) as usize;
            for py in y0..=y1 {
                for px in x0..=x1 {
                    let dx = (px as f32 - cx) / rx;
                    let dy = (py as f32 - cy) / ry;
                    let d2 = dx * dx + dy * dy;
                    if d2 > 1.0 {
                        continue;
                    }
                    let fall = (1.0 - d2).powf(1.5) * col[3];
                    let idx = py * fw + px;
                    if additive {
                        buf[idx * 3] += col[0] * fall;
                        buf[idx * 3 + 1] += col[1] * fall;
                        buf[idx * 3 + 2] += col[2] * fall;
                    } else {
                        let a = fall.clamp(0.0, 0.85);
                        buf[idx * 3] = buf[idx * 3] * (1.0 - a) + col[0] * a;
                        buf[idx * 3 + 1] = buf[idx * 3 + 1] * (1.0 - a) + col[1] * a;
                        buf[idx * 3 + 2] = buf[idx * 3 + 2] * (1.0 - a) + col[2] * a;
                    }
                }
            }
        }
        for y in 0..fh {
            for x in 0..fw {
                let idx = y * fw + x;
                let i = (y * frames * fw + f * fw + x) * 4;
                for c in 0..3 {
                    let v = (buf[idx * 3 + c] * 255.0).clamp(0.0, 255.0) as u8;
                    img.pixels[i + c] = img.pixels[i + c].saturating_add(v);
                }
            }
        }
    }
    StripRender { image: img, peak_particles: peak, duration }
}

/// Phase 144: writes `img` as a 216-colour indexed PNG (small review strips).
pub fn write_indexed_png(img: &RgbaImage, out: &Path) -> Result<(), String> {
    let mut palette = Vec::with_capacity(216 * 3);
    for r in 0..6u8 {
        for g in 0..6u8 {
            for b in 0..6u8 {
                palette.extend_from_slice(&[r * 51, g * 51, b * 51]);
            }
        }
    }
    let q = |v: u8| -> u8 { ((v as u16 * 5 + 127) / 255) as u8 };
    let mut indices = Vec::with_capacity((img.width * img.height) as usize);
    for px in img.pixels.as_chunks::<4>().0 {
        indices.push(q(px[0]) * 36 + q(px[1]) * 6 + q(px[2]));
    }
    let file = std::fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Indexed);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_palette(palette);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&indices).map_err(|e| e.to_string())?;
    Ok(())
}

fn cmd_effects_strip(args: &[String]) -> Result<(), String> {
    let pos = args.iter().position(|a| a == "strip").expect("strip present");
    let target = args.get(pos + 1).filter(|a| !a.starts_with("--")).ok_or_else(|| {
        "usage: farust effects strip <UNIT_ID|impact:UNIT_ID|projectile:UNIT_ID|NUKE [--faction F] [--intercept]> [--mod DIR] [--out FILE.png] [GAME_DIR]".to_string()
    })?;
    let flag_val = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let out = flag_val("--out").map_or_else(|| std::path::PathBuf::from("effects-strip.png"), std::path::PathBuf::from);
    let mod_dirs: Vec<std::path::PathBuf> = args
        .iter()
        .enumerate()
        .filter_map(|(i, a)| (a == "--mod").then(|| args.get(i + 1).map(std::path::PathBuf::from)).flatten())
        .collect();
    let mut skip_next = false;
    let mut game_dir_opt = None;
    for a in args.iter().skip(pos + 2) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a == "--out" || a == "--mod" || a == "--faction" {
            skip_next = true;
            continue;
        }
        if !a.starts_with("--") {
            game_dir_opt = Some(std::path::PathBuf::from(a));
            break;
        }
    }
    let game_dir = game_dir_opt.unwrap_or_else(scd::default_game_dir);
    let has_fa = scd::gamedata_dir(&game_dir).join("units.scd").is_file();
    let catalog = if has_fa || !mod_dirs.is_empty() {
        let mut loaded_mods = Vec::with_capacity(mod_dirs.len());
        for d in &mod_dirs {
            loaded_mods.push(crate::mods::Mod::load_dir(d).map_err(|e| format!("{}: {e}", d.display()))?);
        }
        if has_fa {
            crate::skirmish::Catalog::load_with_mods(&game_dir, &loaded_mods).ok()
        } else {
            crate::skirmish::Catalog::from_roots_with_mods(&game_dir, std::collections::BTreeMap::new(), &loaded_mods)
                .ok()
        }
    } else {
        None
    };

    let (kind, unit_id, radius_m) = if let Some(id) = target.strip_prefix("projectile:") {
        let lookup_id = if catalog.as_ref().is_some_and(|c| c.get(id).is_some()) {
            id.to_string()
        } else {
            id.to_ascii_uppercase()
        };
        let lib_tmp = if has_fa {
            load_effect_library(&game_dir, std::slice::from_ref(&lookup_id))
        } else {
            EffectLibrary::default()
        };
        let cls = ProjStripClass::classify(&lookup_id, &lib_tmp, catalog.as_ref());
        let r = render_strip(&lib_tmp, &StripKind::Projectile(lookup_id.clone(), cls), 2.0);
        if let Some(parent) = out.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        write_indexed_png(&r.image, &out)?;
        println!(
            "effects strip {target}: kind=Projectile({lookup_id}, {cls:?}) frames={STRIP_FRAMES} over {:.2}s peak_particles={} -> {}",
            r.duration,
            r.peak_particles,
            out.display()
        );
        return Ok(());
    } else if let Some(id) = target.strip_prefix("impact:") {
        let id = id.to_ascii_uppercase();
        (StripKind::Impact(id.clone()), id, 2.0)
    } else if target.eq_ignore_ascii_case("NUKE") {
        // Phase 207: `--faction F` picks the nuke look (default UEF), `--intercept` the
        // defender's interceptor burst instead.
        let look = flag_val("--faction")
            .map(|f| crate::nuke_fx::NukeLook::from_key(&f).ok_or_else(|| format!("unknown nuke look {f}")))
            .transpose()?
            .unwrap_or(crate::nuke_fx::NukeLook::Uef);
        if args.iter().any(|a| a == "--intercept") {
            (StripKind::NukeIntercept(look), "NUKE".to_string(), 30.0)
        } else {
            (StripKind::NukeImpact(look), "NUKE".to_string(), 30.0)
        }
    } else {
        let id = target.to_ascii_uppercase();
        let (is_acu, radius) = catalog
            .as_ref()
            .and_then(|c| {
                c.get(&id)
                    .map(|t| (t.role == crate::skirmish::Role::Commander, t.radius as f32 / crate::sim::SCALE as f32))
            })
            .unwrap_or((id.ends_with("0001") && id.len() == 7, 2.0));
        if is_acu {
            let look = match id.get(..2) {
                Some("UA") => crate::nuke_fx::NukeLook::Aeon,
                Some("UR") => crate::nuke_fx::NukeLook::Cybran,
                Some("XS") => crate::nuke_fx::NukeLook::Seraphim,
                _ => crate::nuke_fx::NukeLook::Uef,
            };
            (StripKind::AcuDeath(look), id, radius)
        } else {
            (StripKind::Death, id, radius)
        }
    };
    let lib =
        if has_fa { load_effect_library(&game_dir, std::slice::from_ref(&unit_id)) } else { EffectLibrary::default() };
    let r = render_strip(&lib, &kind, radius_m);
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_indexed_png(&r.image, &out)?;
    println!(
        "effects strip {target}: kind={kind:?} frames={} over {:.1}s peak_particles={} -> {}",
        r.image.width / STRIP_FRAME_W,
        r.duration,
        r.peak_particles,
        out.display()
    );
    Ok(())
}

/// CLI handler for `farust effects [--check] [--coverage] [GAME_DIR]`.
pub fn cmd_effects(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "strip") {
        return cmd_effects_strip(args);
    }
    if args.get(2).is_some_and(|a| a == "sprites") {
        return sprites::cmd(args);
    }
    let do_check = args.iter().any(|a| a == "--check");
    let do_coverage = args.iter().any(|a| a == "--coverage");
    let both = !do_check && !do_coverage;
    let game_dir = args
        .iter()
        .skip(2)
        .find(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(scd::default_game_dir);

    if do_check || both {
        let rep = check_all_effect_blueprints(&game_dir)?;
        println!(
            "effects.scd: {} blueprints parsed ({} emitter, {} beam, {} trail, {} other), {} failures",
            rep.total_files,
            rep.emitters,
            rep.beams,
            rep.trails,
            rep.other,
            rep.failures.len()
        );
        for (name, err) in rep.failures.iter().take(10) {
            println!("  FAIL {name}: {err}");
        }
        if !rep.failures.is_empty() {
            return Err(format!("{} effect blueprint(s) failed to parse", rep.failures.len()));
        }
    }

    if do_coverage || both {
        let (cov, _) = compute_weapon_coverage(&game_dir)?;
        println!(
            "weapon effects coverage: {}/{} ({:.1}%) weapons mapped to FA emitters (combat: {}/{} = {:.1}%)",
            cov.mapped_weapons,
            cov.total_weapons,
            cov.pct(),
            cov.combat_mapped,
            cov.combat_total,
            cov.combat_pct(),
        );
        println!(
            "  sources: exact_lua={} name_match={} faction_category_fallback={} unmapped={} (templates={}, valid_bps={})",
            cov.exact_lua,
            cov.name_match,
            cov.faction_fallback,
            cov.unmapped,
            cov.templates_loaded,
            cov.valid_effect_bps,
        );
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Game-data-independent unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 215: a unit script's local class aliases resolve to the real weapon class, and
    /// FA's charge flash is read apart from the muzzle flash (per-field inheritance).
    #[test]
    fn unit_script_aliases_and_charge_flash_parse_apart() {
        let a = parse_unit_script_aliases(
            "local AWeapons = import('/lua/aeonweapons.lua')\n\
             local ADFCannonOblivionWeapon = AWeapons.ADFCannonOblivionWeapon02\n\
             local CDFLaserDisintegratorWeapon = import('/lua/cybranweapons.lua').CDFLaserDisintegratorWeapon01\n\
             local Same = x.Same\n\
             local U = Class(Base) {}\n",
        );
        assert_eq!(a.get("ADFCannonOblivionWeapon").map(String::as_str), Some("ADFCannonOblivionWeapon02"));
        assert_eq!(a.get("CDFLaserDisintegratorWeapon").map(String::as_str), Some("CDFLaserDisintegratorWeapon01"));
        assert!(!a.contains_key("AWeapons") && !a.contains_key("Same") && !a.contains_key("U"));
        let mut classes = HashMap::new();
        parse_lua_class_fx(
            "Base = Class(W) {\n    FxMuzzleFlash = {'/e/base_flash_emit.bp'},\n    FxChargeMuzzleFlash = EffectTemplate.BaseCharge,\n}\n\
             Kid = Class(Base) {\n    FxChargeMuzzleFlash = {},\n}\n\
             Gun = Class(Base) {\n    FxChargeMuzzleFlash = {\n        '/e/c1_emit.bp',\n        '/e/c2_emit.bp',\n    },\n}\n",
            &mut classes,
        );
        let gun = resolve_class_fx("Gun", &classes);
        assert_eq!(gun.direct_bp_charge.len(), 2);
        assert_eq!(gun.direct_bp_flash.len(), 1, "the flash is inherited from Base");
        // `{}` overrides the parent's charge flash (FA class tables), the flash stays inherited.
        let kid = resolve_class_fx("Kid", &classes);
        assert!(kid.charge_set && kid.charge.is_empty() && kid.direct_bp_charge.is_empty());
        assert_eq!(kid.direct_bp_flash.len(), 1);
        let base = resolve_class_fx("Base", &classes);
        assert_eq!(base.charge, vec!["BaseCharge".to_string()]);
    }

    /// Follow-up to Phase 214: a unit script's weapon body overrides effect fields of its base
    /// class (top-level fields only; the header's `{` may sit on the next line; `{}` sets none).
    #[test]
    fn unit_script_weapon_bodies_read_top_level_fields() {
        let b = parse_unit_script_weapon_bodies(
            "UEL0401 = Class(TMobileFactoryUnit) {\n\
             \x20   Weapons = {\n\
             \x20       RightTurret01 = Class(TDFGaussCannonWeapon) {},\n\
             \x20       RightRiotgun = Class(TDFRiotWeapon) {\n\
             \x20           FxMuzzleFlash = EffectTemplate.TRiotGunMuzzleFxTank\n\
             \x20       },\n\
             \x20       MissileWeapon = Class(TIFCruiseMissileUnpackingLauncher)\n\
             \x20       {\n\
             \x20           FxMuzzleFlash = {'/effects/emitters/terran_mobile_missile_launch_01_emit.bp'},\n\
             \x20           IdleState = State(X.IdleState) {\n\
             \x20               FxChargeMuzzleFlash = {'/effects/emitters/nested_emit.bp'},\n\
             \x20           },\n\
             \x20       },\n\
             \x20       MainGun = Class(CIFArtilleryWeapon) {\n\
             \x20           FxMuzzleFlash = {\n\
             \x20               '/effects/emitters/a_emit.bp',\n\
             \x20               '/effects/emitters/b_emit.bp',\n\
             \x20           },\n\
             \x20           FxMuzzleFlashScale = 0.5,\n\
             \x20       },\n\
             \x20   },\n\
             \x20   FxDamageScale = 2.5,\n\
             }\n",
        );
        let mut keys: Vec<&String> = b.keys().collect();
        keys.sort();
        assert_eq!(keys, ["maingun", "missileweapon", "rightriotgun"]);
        let riot = &b["rightriotgun"];
        assert!(riot.flash_set && riot.flash == ["TRiotGunMuzzleFxTank"]);
        assert_eq!(riot.parent.as_deref(), Some("TDFRiotWeapon"));
        let ml = &b["missileweapon"];
        assert_eq!(ml.direct_bp_flash, ["effects/emitters/terran_mobile_missile_launch_01_emit.bp"]);
        assert!(!ml.charge_set && ml.direct_bp_charge.is_empty(), "a nested state's field is not the weapon's");
        assert_eq!(b["maingun"].direct_bp_flash.len(), 2);
        // A body over a base class: the body's flash, the base's other fields.
        let mut classes = HashMap::new();
        parse_lua_class_fx(
            "TDFRiotWeapon = Class(W) {\n    FxMuzzleFlash = EffectTemplate.TRiotGunMuzzleFx,\n    BeamType = X.Beam,\n}\n",
            &mut classes,
        );
        let mut body = riot.clone();
        body.parent = Some("TDFRiotWeapon".into());
        classes.insert("uel0401.rightriotgun".into(), body);
        let r = resolve_class_fx("uel0401.rightriotgun", &classes);
        assert_eq!(r.flash, ["TRiotGunMuzzleFxTank"]);
        assert_eq!(r.beam_type.as_deref(), Some("Beam"));
    }

    /// Follow-up to Phase 214, measured on FA data: the effect loader's weapon class for every
    /// entry of every FA unit script against the parity harness's own reading of the raw Lua
    /// ([`crate::weapon_fire::script_weapons`]). The map the render uses now agrees for all four
    /// factions (Cybran / UEF with the script's own weapon body read); the trunk's unresolved map
    /// misread exactly the Cybran / UEF entries pinned below.
    #[test]
    fn followup_214_unit_script_classes_match_the_raw_lua_on_fa_data() {
        let g = crate::scd::default_game_dir();
        let units_scd = crate::scd::gamedata_dir(&g).join("units.scd");
        if !units_scd.is_file() {
            eprintln!("skipping: no FA install (set FA_PATH)");
            return;
        }
        let idx = load_lua_effect_index(&g);
        let scripts = crate::scd::read_scd_matching(&units_scd, |n| n.to_ascii_lowercase().ends_with("_script.lua"))
            .expect("units.scd");
        let (mut bad, mut old_wrong, mut bodies) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
        let mut checked = 0;
        for (name, bytes) in scripts {
            let file = norm_asset_path(&name);
            let Some(uid) = file.rsplit('/').next().and_then(|f| f.strip_suffix("_script.lua")) else {
                continue;
            };
            let read_body = SCRIPT_BODY_FACTIONS.contains(&Faction::from_unit_id(uid));
            for (label, sw) in crate::weapon_fire::script_weapons(&String::from_utf8_lossy(&bytes)) {
                if sw.local_class {
                    continue; // URL0303's EMP death weapon: a class of the script itself.
                }
                checked += 1;
                let key = (uid.to_string(), label.clone());
                let tag = format!("{} {label}", uid.to_ascii_uppercase());
                let Some(now) = idx.unit_script_weapons_fa.get(&key) else {
                    bad.push(format!("{tag}: no loader entry"));
                    continue;
                };
                let body = now.contains('.');
                let class = if body {
                    idx.weapon_classes.get(now).and_then(|c| c.parent.clone()).unwrap_or_default()
                } else {
                    now.clone()
                };
                if class != sw.class {
                    bad.push(format!("{tag}: loader {class} / script {}", sw.class));
                }
                if body != (read_body && !sw.fields.is_empty()) {
                    bad.push(format!("{tag}: loader body {body} / script fields {:?}", sw.fields));
                }
                if read_body {
                    if idx.unit_script_weapons.get(&key) != Some(&sw.class) {
                        old_wrong.insert(tag.clone());
                    }
                    if body {
                        bodies.insert(tag);
                    }
                }
            }
        }
        assert!(checked > 400, "{checked} script entries");
        assert!(bad.is_empty(), "loader against the raw script:\n{}", bad.join("\n"));
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<BTreeSet<String>>();
        assert_eq!(
            old_wrong,
            set(&[
                "DEL0204 grenade",
                "UEL0401 leftturret01",
                "UEL0401 leftturret02",
                "UEL0401 rightturret01",
                "UEL0401 rightturret02",
                "UES0302 backturret",
                "UES0302 frontturret01",
                "UES0302 frontturret02",
                "URL0301 rightdisintegrator",
                "URL0303 disintigrator",
                "XEB2306 maingun",
                "XRA0105 maingun",
                "XRA0305 disintegrator01",
                "XRA0305 disintegrator02",
            ]),
            "the trunk's class misreads (aliases)"
        );
        assert_eq!(
            bodies,
            set(&[
                "UEB2108 cruisemissile",
                "UEL0111 missileweapon",
                "UEL0203 riotgun01",
                "UEL0401 leftriotgun",
                "UEL0401 rightriotgun",
                "UES0202 backturret02",
                "URB2301 maingun",
                "URB2303 maingun",
                "URB4302 missilerack",
                "URL0103 maingun",
                "URL0304 maingun",
                "XEL0209 riotgun01",
                "XEL0306 missileweapon",
            ]),
            "Cybran / UEF weapon bodies with their own effect fields"
        );
    }

    #[test]
    fn phase207_sprite_edge_classes() {
        let img = |f: &dyn Fn(u32, u32) -> [u8; 4]| {
            let mut pixels = Vec::new();
            for y in 0..16 {
                for x in 0..16 {
                    pixels.extend_from_slice(&f(x, y));
                }
            }
            RgbaImage { width: 16, height: 16, pixels }
        };
        let ring = img(&|x, y| {
            let d = ((x as f32 - 7.5).powi(2) + (y as f32 - 7.5).powi(2)).sqrt();
            [255, 255, 255, if (4.0..6.0).contains(&d) { 240 } else { 0 }]
        });
        assert_eq!(sprite_edge(&ring), SpriteEdge::AlphaShape, "white RGB, ring in alpha");
        let faint = img(&|x, y| [230, 230, 230, if (5..11).contains(&x) && (5..11).contains(&y) { 18 } else { 0 }]);
        assert_eq!(sprite_edge(&faint), SpriteEdge::AlphaShape, "white RGB, faint alpha smoke");
        let opaque = img(&|x, _| [x as u8 * 16, 0, 0, 255]);
        assert_eq!(sprite_edge(&opaque), SpriteEdge::Other, "alpha-less art, bright edge");
        let black = img(&|x, y| {
            if (5..11).contains(&x) && (5..11).contains(&y) { [200, 200, 255, 255] } else { [0, 0, 0, 255] }
        });
        assert_eq!(sprite_edge(&black), SpriteEdge::BlackOpaque, "shape in RGB on opaque black");
        let clear = img(&|x, _| [x as u8 * 16, 0, 0, 0]);
        assert_eq!(sprite_edge(&clear), SpriteEdge::Other, "shape only in RGB, no alpha");
    }

    const SAMPLE_EMITTER: &str = r#"
EmitterBlueprint {
    BlueprintId = 'test_muzzle_01',
    Lifetime = 1.00,
    Repeattime = 1.00,
    TextureFramecount = 4.00,
    TextureStripcount = 2.00,
    Blendmode = 3.00,
    LocalVelocity = true,
    Gravity = false,
    Flat = false,
    LODCutoff = 180.00,
    Texture = [[/textures/particles/glow_02.dds]],
    RampTexture = [[/textures/particles/ramp_fire_02.dds]],
    EmitRateCurve = {
        XRange = 1.00,
        Keys = {
            { x=0.000, y=2.000, z=0.000 },
            { x=1.000, y=6.000, z=2.000 },
        },
    },
    LifetimeCurve = {
        XRange = 1.00,
        Keys = {
            { x=0.500, y=4.000, z=1.000 },
        },
    },
    StartSizeCurve = {
        XRange = 1.00,
        Keys = {
            { x=0.500, y=1.500, z=0.500 },
        },
    },
    EndSizeCurve = {
        XRange = 1.00,
        Keys = {
            { x=0.500, y=0.200, z=0.000 },
        },
    },
    VelocityCurve = {
        XRange = 1.00,
        Keys = {
            { x=0.500, y=1.200, z=0.400 },
        },
    },
}
"#;

    const SAMPLE_BEAM: &str = r#"
BeamBlueprint {
    Lifetime = 2,
    TextureName = '/textures/particles/build_beam_01.dds',
    Thickness = 0.05,
    StartColor = {x=0.2, y=0.5, z=0.8, w=0.4}, # R,G,B,A
    EndColor = {x=0.1, y=0.3, z=0.9, w=0.2},
    Blendmode = 3,
    RepeatRate = 0.4,
    Length = 8,
    UShift = 0.0,
    VShift = -0.15,
}
"#;

    const SAMPLE_TRAIL: &str = r#"
TrailEmitterBlueprint {
    BlueprintId = 'aeon_cannon_trail',
    Lifetime = -1.00,
    TrailLength = 10,
    Size = 0.12,
    SortOrder = 0,
    BlendMode = 0,
    TextureRepeatRate = 1,
    LODCutoff = 160,
    RepeatTexture = [[/textures/particles/trail_white_01.dds]],
    RampTexture = [[/textures/particles/ramp_trail_01.dds]],
}
"#;

    #[test]
    fn parses_emitter_beam_and_trail_blueprints() {
        let EffectBp::Emitter(e) = parse_effect_blueprint(SAMPLE_EMITTER).unwrap() else {
            panic!("expected EmitterBlueprint");
        };
        assert_eq!(e.id, "test_muzzle_01");
        assert_eq!(e.blend_mode, BlendMode::Additive);
        assert_eq!(e.texture, "textures/particles/glow_02.dds");
        assert_eq!(e.ramp_texture, "textures/particles/ramp_fire_02.dds");
        assert_eq!(e.texture_frame_count, 4);
        assert_eq!(e.texture_strip_count, 2);
        assert_eq!(e.emit_rate.keys.len(), 2);
        assert!((e.start_size.mid_y() - 1.5).abs() < 1e-5);

        let EffectBp::Beam(b) = parse_effect_blueprint(SAMPLE_BEAM).unwrap() else {
            panic!("expected BeamBlueprint");
        };
        assert_eq!(b.texture, "textures/particles/build_beam_01.dds");
        assert!((b.thickness - 0.05).abs() < 1e-5);
        assert!((b.start_color[2] - 0.8).abs() < 1e-5);
        assert_eq!(b.blend_mode, BlendMode::Additive);

        let EffectBp::Trail(t) = parse_effect_blueprint(SAMPLE_TRAIL).unwrap() else {
            panic!("expected TrailEmitterBlueprint");
        };
        assert_eq!(t.id, "aeon_cannon_trail");
        assert_eq!(t.blend_mode, BlendMode::Alpha);
        assert_eq!(t.repeat_texture, "textures/particles/trail_white_01.dds");
        assert!((t.trail_length - 10.0).abs() < 1e-5);
    }

    #[test]
    fn strip_times_cover_the_lifetime_and_procedural_strips_render() {
        let t = strip_frame_times(12.0, STRIP_FRAMES);
        assert_eq!(t.len(), 8);
        assert_eq!(t[0], 0.0);
        assert!((t[7] - 12.0).abs() < 1e-5);
        assert!(t.windows(2).all(|w| w[1] > w[0]));
        // No FA data needed: the procedural fallbacks must still draw a visible effect.
        let lib = EffectLibrary::default();
        let acu = render_strip(&lib, &StripKind::AcuDeath(crate::nuke_fx::NukeLook::Uef), 2.0);
        assert!(acu.peak_particles >= 20, "ACU nuke spawns layered particles ({})", acu.peak_particles);
        let lit = acu.image.pixels.as_chunks::<4>().0.iter().filter(|p| p[0] > 40 || p[1] > 40).count();
        assert!(lit > 300, "strip has lit pixels ({lit})");
        let death = render_strip(&lib, &StripKind::Death, 2.0);
        assert!(death.peak_particles >= 8, "unit death spawns particles ({})", death.peak_particles);
    }

    #[test]
    fn phase181_parses_import_class_parent_multiline_polytrails_and_beam_name() {
        let parent_lua = r#"
SOhCannon = Class(MultiPolyTrailProjectile) {
    PolyTrails = {
        EffectTemplate.SOhCannonPolyTrail01,
        EffectTemplate.SOhCannonPolyTrail02,
    },
    BeamName = '/effects/emitters/seraphim_ohcannon_beam_01_emit.bp',
    FxTrailScale = 1.25,
    FxTrails = {
        '/effects/emitters/seraphim_ohcannon_trail_01_emit.bp',
    },
}
"#;
        let child_lua = r#"
SDFAireauBolter01 = Class(import('/lua/seraphimprojectiles.lua').SOhCannon) {
    FxImpactUnit = EffectTemplate.SOhCannonHitUnit01,
}
"#;
        let mut classes = HashMap::new();
        parse_lua_class_fx(parent_lua, &mut classes);
        let child = parse_projectile_script(child_lua);
        assert_eq!(child.parent.as_deref(), Some("SOhCannon"));
        assert_eq!(child.impact, vec!["SOhCannonHitUnit01".to_string()]);

        let inherited = resolve_class_fx(child.parent.as_deref().unwrap(), &classes);
        assert_eq!(inherited.poly_trail.len(), 2, "must parse both multi-line PolyTrails");
        assert_eq!(inherited.proj_beam.len(), 1, "must parse BeamName");
        assert_eq!(inherited.direct_bp_trails.len(), 1, "must parse multi-line FxTrails");
        assert!((inherited.trail_scale - 1.25).abs() < 1e-4, "must parse FxTrailScale");
    }

    #[test]
    fn phase181_projectile_strips_render_for_all_classes_without_fa_data() {
        let lib = EffectLibrary::default();
        for (uid, cls) in [
            ("UEL0201", ProjStripClass::DirectFire),
            ("URL0103", ProjStripClass::Artillery),
            ("XSL0304", ProjStripClass::Artillery),
            ("UAL0111", ProjStripClass::Missile),
            ("XSL0104", ProjStripClass::AntiAir),
            ("XES0307", ProjStripClass::Beam),
            ("bloom_bulwark", ProjStripClass::DirectFire),
            ("lattice_conduit", ProjStripClass::Beam),
            ("rustborn_slag_mortar", ProjStripClass::Artillery),
        ] {
            assert_eq!(ProjStripClass::classify(uid, &lib, None), cls, "{uid}");
            let r = render_strip(&lib, &StripKind::Projectile(uid.into(), cls), 2.0);
            assert_eq!(r.image.width, STRIP_FRAME_W * STRIP_FRAMES as u32);
            assert_eq!(r.image.height, STRIP_FRAME_H);
            let lit = r.image.pixels.as_chunks::<4>().0.iter().filter(|p| p[0] > 48 || p[1] > 48 || p[2] > 48).count();
            assert!(lit > 120, "{uid} ({cls:?}) projectile strip should draw visible pixels ({lit})");
        }
    }

    #[test]
    fn curve_evaluation_lerp_clamp_and_variance() {
        let c = Curve {
            x_range: 10.0,
            keys: vec![
                CurveKey { x: 2.0, y: 10.0, z: 4.0 },
                CurveKey { x: 6.0, y: 30.0, z: 8.0 },
                CurveKey { x: 6.0, y: 50.0, z: 0.0 }, // duplicate x must not divide by zero
            ],
        };
        assert_eq!(c.eval(0.0), (10.0, 4.0));
        let (y, z) = c.eval(4.0);
        assert!((y - 20.0).abs() < 1e-5 && (z - 6.0).abs() < 1e-5);
        assert_eq!(c.eval(99.0), (50.0, 0.0));
        assert!((c.sample(4.0, 1.0) - 23.0).abs() < 1e-5);
        assert!((c.sample(4.0, -1.0) - 17.0).abs() < 1e-5);
        assert_eq!(c.eval(f32::NAN), (10.0, 4.0));
        assert_eq!(Curve::default().eval(1.0), (0.0, 0.0));
    }

    #[test]
    fn parses_effect_templates_lua_tables_aliases_and_tablecat() {
        let lua = r#"
# Header comment
TableCat = import('utilities.lua').TableCat
EmtBpPath = '/effects/emitters/'
EmitterTempEmtBpPath = '/effects/emitters/temp/'

FlashSml01 = { EmtBpPath .. 'flash_01_emit.bp', }
SmokeSml01 = { EmtBpPath .. 'smoke_01_emit.bp', '/effects/emitters/smoke_02_emit.bp' }
SingleRef = EmtBpPath .. 'single_emit.bp' # trailing comment
AliasRef = FlashSml01
Combined = TableCat(FlashSml01, SmokeSml01, { EmitterTempEmtBpPath .. 'extra_emit.bp' })
"#;
        let t = parse_effect_templates(lua);
        assert_eq!(t.get("FlashSml01").unwrap(), &vec!["effects/emitters/flash_01_emit.bp"]);
        assert_eq!(
            t.get("SmokeSml01").unwrap(),
            &vec!["effects/emitters/smoke_01_emit.bp", "effects/emitters/smoke_02_emit.bp"]
        );
        assert_eq!(t.get("SingleRef").unwrap(), &vec!["effects/emitters/single_emit.bp"]);
        assert_eq!(t.get("AliasRef").unwrap(), &vec!["effects/emitters/flash_01_emit.bp"]);
        assert_eq!(
            t.get("Combined").unwrap(),
            &vec![
                "effects/emitters/flash_01_emit.bp",
                "effects/emitters/smoke_01_emit.bp",
                "effects/emitters/smoke_02_emit.bp",
                "effects/emitters/temp/extra_emit.bp",
            ]
        );
    }

    #[test]
    fn maps_weapon_via_lua_inheritance_and_fallback() {
        let templates = parse_effect_templates(
            r#"
EmtBpPath = '/effects/emitters/'
TPlasmaCannonLightMuzzleFlash = { EmtBpPath .. 't_muzzle_emit.bp' }
TGaussCannonHitUnit01 = { EmtBpPath .. 't_hit_emit.bp' }
CLaserMuzzleFlash01 = { EmtBpPath .. 'c_muzzle_emit.bp' }
CLaserHit01 = { EmtBpPath .. 'c_hit_emit.bp' }
"#,
        );
        let valid_bps: BTreeSet<String> = [
            "effects/emitters/t_muzzle_emit.bp",
            "effects/emitters/t_hit_emit.bp",
            "effects/emitters/c_muzzle_emit.bp",
            "effects/emitters/c_hit_emit.bp",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();

        let mut weapon_classes = HashMap::new();
        parse_lua_class_fx(
            r#"
BaseGauss = Class(DefaultProjectileWeapon) {
    FxMuzzleFlash = EffectTemplate.TPlasmaCannonLightMuzzleFlash,
}
TankGauss = Class(BaseGauss) {
}
"#,
            &mut weapon_classes,
        );
        let mut proj_classes = HashMap::new();
        parse_lua_class_fx(
            r#"
TDFGaussProj = Class(EmitterProjectile) {
    FxImpactUnit = EffectTemplate.TGaussCannonHitUnit01,
}
"#,
            &mut proj_classes,
        );
        let mut proj_scripts = HashMap::new();
        proj_scripts.insert(
            "projectiles/tdfgauss01/tdfgauss01_proj.bp".to_string(),
            parse_projectile_script("TDFGauss01 = Class(TDFGaussProj) {}"),
        );
        let mut unit_weapons = HashMap::new();
        for (lbl, cls) in parse_unit_script_weapons("Weapons = { MainGun = Class(TankGauss) {}, }") {
            unit_weapons.insert(("uel0201".to_string(), lbl), cls);
        }

        let exact_spec = WeaponSpec {
            unit_id: "UEL0201".into(),
            faction: Faction::Uef,
            label: "MainGun".into(),
            category: "Direct Fire".into(),
            projectile_id: Some("projectiles/tdfgauss01/tdfgauss01_proj.bp".into()),
            dummy: false,
            beam_lifetime: 0.0,
            charge_delay: 0.0,
            damage: 24.0,
        };
        let mapped = map_weapon(
            &exact_spec,
            &unit_weapons,
            &weapon_classes,
            &HashMap::new(),
            &proj_scripts,
            &proj_classes,
            &templates,
            &valid_bps,
            false,
        );
        assert_eq!(mapped.source, MappingSource::ExactLua);
        assert_eq!(mapped.muzzle, vec!["effects/emitters/t_muzzle_emit.bp"]);
        assert_eq!(mapped.impact, vec!["effects/emitters/t_hit_emit.bp"]);

        // Cybran weapon without script entry falls back to faction + category FA templates.
        let fb_spec = WeaponSpec {
            unit_id: "URL0107".into(),
            faction: Faction::Cybran,
            label: "LaserArms".into(),
            category: "Direct Fire".into(),
            projectile_id: None,
            dummy: false,
            beam_lifetime: 0.0,
            charge_delay: 0.0,
            damage: 12.0,
        };
        let mapped_fb = map_weapon(
            &fb_spec,
            &unit_weapons,
            &weapon_classes,
            &HashMap::new(),
            &proj_scripts,
            &proj_classes,
            &templates,
            &valid_bps,
            false,
        );
        assert_eq!(mapped_fb.source, MappingSource::FactionCategoryFallback);
        assert_eq!(mapped_fb.muzzle, vec!["effects/emitters/c_muzzle_emit.bp"]);
        assert_eq!(mapped_fb.impact, vec!["effects/emitters/c_hit_emit.bp"]);
    }

    #[test]
    fn samples_color_ramp_from_synthetic_rgba() {
        let mut pixels = vec![0u8; 16 * 2 * 4];
        for x in 0..16 {
            let v = (x * 16).min(255) as u8;
            let i = x * 4;
            pixels[i] = 255;
            pixels[i + 1] = v;
            pixels[i + 2] = 0;
            pixels[i + 3] = 255 - v;
        }
        let img = RgbaImage { width: 16, height: 2, pixels };
        let ramp = ColorRamp::from_rgba_image(&img, 0.0);
        let c0 = ramp.sample(0.0);
        let c_mid = ramp.sample(0.5);
        let c1 = ramp.sample(1.0);
        assert!(c0[0] > 0.9 && c0[3] > c_mid[3]);
        assert!(c1[3] <= 0.05);
    }

    /// Phase 159: Aeon builders draw all three FA beams of `AeonBuildBeams01` (glow + two
    /// alpha-blended `debris_alpha_03` material strands), Aeon factories `AeonBuildBeams02`.
    #[test]
    fn aeon_build_beams_carry_the_material_strands() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("effects.scd").is_file() {
            eprintln!("skipping aeon_build_beams_carry_the_material_strands: no FA install (set FA_PATH)");
            return;
        }
        let lib = load_effect_library(&game_dir, &["UAL0105".to_string()]);
        let eng = lib.build_beam_fx(Faction::Aeon, false);
        let fac = lib.build_beam_fx(Faction::Aeon, true);
        assert_eq!((eng.len(), fac.len()), (3, 3), "Aeon engineer / factory beams");
        for set in [eng, fac] {
            let strands = set.iter().filter(|b| b.has_texture && !b.bp.blend_mode.is_additive()).count();
            assert_eq!(strands, 2, "material strands: {:?}", set.iter().map(|b| &b.bp.texture).collect::<Vec<_>>());
            assert!(set.iter().any(|b| b.bp.texture.contains("debris_alpha_03")));
        }
        assert!((eng[0].bp.thickness - 0.25).abs() < 1e-6 && (fac[0].bp.thickness - 0.15).abs() < 1e-6);
        // The other factions keep their single beam; factories share it.
        assert_eq!(lib.build_beam_fx(Faction::Uef, false).len(), 1);
        assert_eq!(lib.build_beam_fx(Faction::Uef, true).len(), 1);
    }
}
