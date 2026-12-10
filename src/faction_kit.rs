//! Phase 130: the faction modding kit.
//!
//! Tools for shipping a whole faction as a mod (`docs/modding/faction-kit.md`):
//!
//! * `farust faction new KEY --out DIR` scaffolds a complete, playable 10-unit faction mod: the
//!   faction definition (Phase 122 framework, Phase 127 AI tables, Phase 128 lore / theme /
//!   voice key), gameplay blueprints with a derived build tree, loc strings, placeholder art
//!   that goes through the Phase 123 pipeline (`asset import`), an original placeholder voice /
//!   announcer / music set, a Phase 104 tutorial challenge and the content-package files
//!   (`package.toml`, licence, `CREDITS.toml`), packed and verified.
//! * `farust faction check DIR [GAME_DIR]` validates such a mod in one pass: faction file,
//!   roster slots and categories, build tree, AI opening steps, per-unit art and loc,
//!   presentation coverage, the tutorial challenge and the package hashes.
//! * `farust asset placeholder ID --out SRC_DIR --shape S` writes placeholder art sources for one
//!   unit (`<id>.glb`, `<id>_albedo_team.png`, `<id>_rme.png`, `<id>_icon_rest.png`,
//!   `<id>_select.wav`, `<id>_fire.wav`) that `farust asset import` accepts without warnings.
//! * `farust asset placeholder-voice KEY --package DIR` writes the faction-wide original cue set
//!   (announcer, category selects, order acks, music stingers, shared SFX).
//!
//! Everything is deterministic (same inputs → byte-identical files), so a scaffolded mod can be
//! regenerated and its hashes compared. Nothing here touches the simulation.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::asset_import::{UnitClass, png_bytes};
use crate::dds_decode::RgbaImage;

// ---------------------------------------------------------------------------
// Placeholder models (glTF binary)
// ---------------------------------------------------------------------------

/// Placeholder silhouette families (one per roster role of the template).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Commander,
    Engineer,
    Tank,
    Artillery,
    AntiAir,
    Scout,
    Factory,
    Extractor,
    Generator,
    Turret,
    Radar,
}

impl Shape {
    pub const ALL: [Shape; 11] = [
        Shape::Commander,
        Shape::Engineer,
        Shape::Tank,
        Shape::Artillery,
        Shape::AntiAir,
        Shape::Scout,
        Shape::Factory,
        Shape::Extractor,
        Shape::Generator,
        Shape::Turret,
        Shape::Radar,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Shape::Commander => "commander",
            Shape::Engineer => "engineer",
            Shape::Tank => "tank",
            Shape::Artillery => "artillery",
            Shape::AntiAir => "antiair",
            Shape::Scout => "scout",
            Shape::Factory => "factory",
            Shape::Extractor => "extractor",
            Shape::Generator => "generator",
            Shape::Turret => "turret",
            Shape::Radar => "radar",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let l = s.to_ascii_lowercase();
        Self::ALL.into_iter().find(|sh| sh.key() == l || (l == "aa" && *sh == Shape::AntiAir)).ok_or_else(|| {
            format!("unknown shape '{s}' ({})", Self::ALL.iter().map(|s| s.key()).collect::<Vec<_>>().join(", "))
        })
    }

    pub fn mobile(self) -> bool {
        matches!(
            self,
            Shape::Commander | Shape::Engineer | Shape::Tank | Shape::Artillery | Shape::AntiAir | Shape::Scout
        )
    }

    pub fn armed(self) -> bool {
        matches!(
            self,
            Shape::Commander | Shape::Tank | Shape::Artillery | Shape::AntiAir | Shape::Scout | Shape::Turret
        )
    }

    /// Asset budget class `asset import` uses for this shape (ART_STYLE §1.4 size band).
    pub fn class(self) -> UnitClass {
        match self {
            Shape::Commander | Shape::Factory => UnitClass::Acu,
            _ => UnitClass::T1,
        }
    }

    /// Boxes `(centre, half extents, team zone)` in model units before fitting to the class
    /// size band. +Y up, +Z forward; every shape is symmetric in X and puts its team-coloured
    /// plates on top, where the top-down team-coverage check (ART_STYLE §1.3) sees them.
    fn parts(self) -> Vec<([f32; 3], [f32; 3], bool)> {
        let b = |c: [f32; 3], h: [f32; 3]| (c, h, false);
        let t = |c: [f32; 3], h: [f32; 3]| (c, h, true);
        match self {
            Shape::Commander => vec![
                b([-0.35, 0.45, 0.0], [0.12, 0.45, 0.16]),
                b([0.35, 0.45, 0.0], [0.12, 0.45, 0.16]),
                b([0.0, 1.15, 0.0], [0.42, 0.3, 0.3]),
                t([0.0, 1.47, -0.1], [0.3, 0.02, 0.15]),
                b([0.0, 1.55, 0.12], [0.12, 0.1, 0.1]),
                b([-0.58, 1.15, 0.12], [0.1, 0.1, 0.3]),
                b([0.58, 1.15, 0.12], [0.1, 0.1, 0.3]),
            ],
            Shape::Engineer => vec![
                b([0.0, 0.2, 0.0], [0.32, 0.2, 0.4]),
                t([0.0, 0.41, -0.08], [0.16, 0.01, 0.2]),
                b([0.0, 0.48, 0.28], [0.05, 0.08, 0.14]),
            ],
            Shape::Tank => vec![
                b([0.0, 0.18, 0.0], [0.32, 0.18, 0.45]),
                b([0.0, 0.42, -0.04], [0.2, 0.06, 0.2]),
                t([0.0, 0.49, -0.04], [0.2, 0.01, 0.2]),
                b([0.0, 0.42, 0.32], [0.04, 0.04, 0.16]),
            ],
            Shape::Artillery => vec![
                b([0.0, 0.16, 0.0], [0.32, 0.16, 0.45]),
                b([0.0, 0.36, -0.15], [0.22, 0.04, 0.2]),
                t([0.0, 0.41, -0.15], [0.22, 0.01, 0.2]),
                b([0.0, 0.5, 0.12], [0.06, 0.06, 0.24]),
            ],
            Shape::AntiAir => vec![
                b([0.0, 0.18, 0.0], [0.3, 0.18, 0.4]),
                t([0.0, 0.37, 0.0], [0.15, 0.01, 0.18]),
                b([-0.12, 0.5, 0.05], [0.04, 0.12, 0.04]),
                b([0.12, 0.5, 0.05], [0.04, 0.12, 0.04]),
            ],
            Shape::Scout => vec![
                b([0.0, 0.12, 0.0], [0.22, 0.12, 0.42]),
                t([0.0, 0.25, -0.06], [0.11, 0.01, 0.2]),
                b([0.0, 0.32, 0.25], [0.03, 0.08, 0.03]),
            ],
            Shape::Factory => vec![
                b([0.0, 0.35, 0.0], [1.0, 0.35, 1.0]),
                b([0.0, 0.85, -0.35], [0.8, 0.15, 0.55]),
                t([0.0, 1.01, -0.35], [0.5, 0.01, 0.5]),
                b([-0.75, 1.0, 0.6], [0.12, 0.3, 0.12]),
                b([0.75, 1.0, 0.6], [0.12, 0.3, 0.12]),
            ],
            Shape::Extractor => vec![
                b([0.0, 0.2, 0.0], [0.45, 0.2, 0.45]),
                b([0.0, 0.5, 0.0], [0.25, 0.1, 0.25]),
                t([0.0, 0.61, 0.0], [0.22, 0.01, 0.22]),
            ],
            Shape::Generator => vec![
                b([0.0, 0.25, 0.0], [0.45, 0.25, 0.45]),
                t([0.0, 0.51, 0.0], [0.22, 0.01, 0.22]),
                b([0.0, 0.75, 0.0], [0.08, 0.25, 0.08]),
            ],
            Shape::Turret => vec![
                b([0.0, 0.2, 0.0], [0.4, 0.2, 0.4]),
                b([0.0, 0.5, 0.0], [0.24, 0.1, 0.24]),
                t([0.0, 0.61, 0.0], [0.2, 0.01, 0.2]),
                b([0.0, 0.5, 0.42], [0.05, 0.05, 0.2]),
            ],
            Shape::Radar => vec![
                b([0.0, 0.15, 0.0], [0.4, 0.15, 0.4]),
                t([0.0, 0.31, 0.0], [0.2, 0.01, 0.2]),
                b([0.0, 0.65, 0.0], [0.05, 0.35, 0.05]),
                b([0.0, 1.0, 0.0], [0.3, 0.06, 0.04]),
            ],
        }
    }
}

/// Largest extent the placeholder is fitted to (inside the class's `size_band`).
fn target_extent(class: UnitClass) -> f32 {
    let (lo, hi) = class.size_band();
    (lo + hi) * 0.5
}

/// A deterministic small hash (FNV-1a) used for per-unit variation.
fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// Placeholder model as a `.glb`: the shape's boxes skinned to `body` (child of `root`), an
/// `idle` loop (2 s, slight yaw sway) and, for mobile shapes, a `move` loop (0.8 s rock).
pub fn placeholder_glb(id: &str, shape: Shape) -> Vec<u8> {
    let mut parts = shape.parts();
    // Fit: centre in X/Z, stand on Y = 0, largest extent = the class target.
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for (c, h, _) in &parts {
        for k in 0..3 {
            lo[k] = lo[k].min(c[k] - h[k]);
            hi[k] = hi[k].max(c[k] + h[k]);
        }
    }
    let ext = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
    let s = target_extent(shape.class()) / ext;
    let off = [-(lo[0] + hi[0]) * 0.5, -lo[1], -(lo[2] + hi[2]) * 0.5];
    for (c, h, _) in &mut parts {
        for k in 0..3 {
            c[k] = (c[k] + off[k]) * s;
            h[k] *= s;
        }
    }
    let body_y = (hi[1] - lo[1]) * s * 0.4;

    let (mut pos, mut nrm, mut uv, mut idx) =
        (Vec::<f32>::new(), Vec::<f32>::new(), Vec::<f32>::new(), Vec::<u16>::new());
    let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        ([0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ];
    for (c, h, team) in &parts {
        // Base parts sample the left half of the texture, team plates the right half.
        let (u0, u1) = if *team { (0.56f32, 0.94f32) } else { (0.06, 0.44) };
        for (n, a, b) in faces {
            let base = (pos.len() / 3) as u16;
            for (sa, sb) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let p: [f32; 3] = std::array::from_fn(|k| c[k] + (n[k] + a[k] * sa + b[k] * sb) * h[k]);
                pos.extend(p);
                nrm.extend(n);
                uv.extend([u0 + (sa * 0.5 + 0.5) * (u1 - u0), 0.06 + (sb * 0.5 + 0.5) * 0.88]);
            }
            idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accs = Vec::new();
    let mut push = |data: Vec<u8>, ctype: u32, count: usize, ty: &str, minmax: Option<(Vec<f32>, Vec<f32>)>| {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        views.push(format!(r#"{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#, bin.len(), data.len()));
        bin.extend_from_slice(&data);
        let mm = minmax.map_or(String::new(), |(lo, hi)| format!(r#","min":{lo:?},"max":{hi:?}"#));
        accs.push(format!(
            r#"{{"bufferView":{},"componentType":{ctype},"count":{count},"type":"{ty}"{mm}}}"#,
            views.len() - 1
        ));
        accs.len() - 1
    };
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let nv = pos.len() / 3;
    let plo: Vec<f32> = (0..3).map(|k| pos.iter().skip(k).step_by(3).copied().fold(f32::MAX, f32::min)).collect();
    let phi: Vec<f32> = (0..3).map(|k| pos.iter().skip(k).step_by(3).copied().fold(f32::MIN, f32::max)).collect();
    let a_pos = push(f32s(&pos), 5126, nv, "VEC3", Some((plo, phi)));
    let a_nrm = push(f32s(&nrm), 5126, nv, "VEC3", None);
    let a_uv = push(f32s(&uv), 5126, nv, "VEC2", None);
    let a_j = push((0..nv).flat_map(|_| [1u8, 0, 0, 0]).collect(), 5121, nv, "VEC4", None);
    let a_w = push(f32s(&(0..nv).flat_map(|_| [1.0f32, 0.0, 0.0, 0.0]).collect::<Vec<_>>()), 5126, nv, "VEC4", None);
    let a_i = push(idx.iter().flat_map(|i| i.to_le_bytes()).collect(), 5123, idx.len(), "SCALAR", None);
    let ibm: Vec<f32> = [0.0, -body_y]
        .iter()
        .flat_map(|&ty| [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, ty, 0.0, 1.0])
        .collect();
    let a_ibm = push(f32s(&ibm), 5126, 2, "MAT4", None);
    // idle: yaw sway 0 → +0.04 rad → 0 → -0.04 rad → 0 over 2 s (seamless).
    let yaw = |r: f32| [0.0, (r * 0.5).sin(), 0.0, (r * 0.5).cos()];
    let pitch = |r: f32| [(r * 0.5).sin(), 0.0, 0.0, (r * 0.5).cos()];
    let idle_t = push(f32s(&[0.0, 0.5, 1.0, 1.5, 2.0]), 5126, 5, "SCALAR", None);
    let idle_r: Vec<f32> = [0.0, 0.04, 0.0, -0.04, 0.0].iter().flat_map(|&r| yaw(r)).collect();
    let idle_o = push(f32s(&idle_r), 5126, 5, "VEC4", None);
    let mut anims = vec![format!(
        r#"{{"name":"idle","channels":[{{"sampler":0,"target":{{"node":3,"path":"rotation"}}}}],"samplers":[{{"input":{idle_t},"output":{idle_o}}}]}}"#
    )];
    if shape.mobile() {
        let move_t = push(f32s(&[0.0, 0.2, 0.4, 0.6, 0.8]), 5126, 5, "SCALAR", None);
        let move_r: Vec<f32> = [0.0, 0.05, 0.0, -0.05, 0.0].iter().flat_map(|&r| pitch(r)).collect();
        let move_o = push(f32s(&move_r), 5126, 5, "VEC4", None);
        anims.push(format!(
            r#"{{"name":"move","channels":[{{"sampler":0,"target":{{"node":3,"path":"rotation"}}}}],"samplers":[{{"input":{move_t},"output":{move_o}}}]}}"#
        ));
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let json = format!(
        r#"{{"asset":{{"version":"2.0","generator":"farust asset placeholder (Phase 130)"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"name":"{id}_rig","children":[2,1]}},{{"name":"{id}_LOD0","mesh":0,"skin":0}},{{"name":"root","children":[3]}},{{"name":"body","translation":[0,{body_y},0]}}],"meshes":[{{"name":"{id}","primitives":[{{"attributes":{{"POSITION":{a_pos},"NORMAL":{a_nrm},"TEXCOORD_0":{a_uv},"JOINTS_0":{a_j},"WEIGHTS_0":{a_w}}},"indices":{a_i}}}]}}],"skins":[{{"joints":[2,3],"inverseBindMatrices":{a_ibm}}}],"animations":[{}],"buffers":[{{"byteLength":{}}}],"bufferViews":[{}],"accessors":[{}]}}"#,
        anims.join(","),
        bin.len(),
        views.join(","),
        accs.join(",")
    );
    let mut jb = json.into_bytes();
    while !jb.len().is_multiple_of(4) {
        jb.push(b' ');
    }
    let total = 12 + 8 + jb.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(jb.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&jb);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

/// Parses `#RRGGBB` (alpha ignored).
pub fn parse_hex_rgb(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    if h.len() < 6 {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([p(0)?, p(2)?, p(4)?])
}

/// `<id>_albedo_team.png` (64²): the left half is the faction base colour (no team mask), the
/// right half neutral grey `#C8C8C8` fully masked (the army colour replaces it in game).
pub fn placeholder_albedo(base: [u8; 3]) -> RgbaImage {
    // Keep the base readable: never darker than ART_STYLE's #282A2E floor, never pure.
    let lift = |c: u8| ((u16::from(c) * 3 + 0x90) / 4) as u8;
    let base = base.map(lift);
    let (w, h) = (64u32, 64u32);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for _y in 0..h {
        for x in 0..w {
            if x < w / 2 {
                px.extend_from_slice(&[base[0], base[1], base[2], 0]);
            } else {
                px.extend_from_slice(&[0xC8, 0xC8, 0xC8, 0xFF]);
            }
        }
    }
    RgbaImage { width: w, height: h, pixels: px }
}

/// `<id>_rme.png` (64²): roughness 0.63, metallic 0.16 (team plates 0.4), no glow, AO 1.
pub fn placeholder_rme() -> RgbaImage {
    let (w, h) = (64u32, 64u32);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for _y in 0..h {
        for x in 0..w {
            let metal = if x < w / 2 { 40 } else { 100 };
            px.extend_from_slice(&[160, metal, 0, 255]);
        }
    }
    RgbaImage { width: w, height: h, pixels: px }
}

/// `<id>_icon_rest.png` (32×32, ART_STYLE §5): a light glyph with a dark 2 px contour inside
/// the top-left 22×22, tier pips under it, the bottom-right 10×10 count corner left clear.
/// Frame by kind: circle = mobile land, square = structure, diamond = commander.
pub fn placeholder_icon(shape: Shape, tier: u8) -> RgbaImage {
    const N: i32 = 32;
    let inside_frame = |x: i32, y: i32| -> bool {
        let (cx, cy) = (x - 11, y - 11);
        match shape {
            Shape::Commander => cx.abs() + cy.abs() <= 9,
            s if s.mobile() => cx * cx + cy * cy <= 72,
            _ => cx.abs() <= 8 && cy.abs() <= 8,
        }
    };
    // Inner glyph (dark), per role.
    let glyph = |x: i32, y: i32| -> bool {
        let (cx, cy) = (x - 11, y - 11);
        match shape {
            Shape::Commander => cx.abs() <= 1 || cy.abs() <= 1,
            Shape::Engineer => (cx.abs() <= 1 && cy.abs() <= 4) || (cy.abs() <= 1 && cx.abs() <= 4),
            Shape::Tank => cx.abs() <= 2 && cy.abs() <= 2,
            Shape::Artillery => cy.abs() <= 1 && cx.abs() <= 5,
            Shape::AntiAir => (cy == -cx.abs() + 2 || cy == -cx.abs() + 3) && cx.abs() <= 4,
            Shape::Scout => {
                let d = cx * cx + cy * cy;
                (6..=12).contains(&d)
            }
            Shape::Factory => (cx.abs() == 4 || cy.abs() == 4) && cx.abs() <= 4 && cy.abs() <= 4,
            Shape::Extractor => (-3..=3).contains(&cy) && cx.abs() <= (3 - cy) / 2 + 1,
            Shape::Generator => (cx - cy).abs() <= 1 && cx.abs() <= 4,
            Shape::Turret => cx.abs() <= 1 && cy.abs() <= 5,
            Shape::Radar => {
                let d = cx * cx + cy * cy;
                d <= 2 || (12..=20).contains(&d)
            }
        }
    };
    let fill = |x: i32, y: i32| (0..N).contains(&x) && (0..N).contains(&y) && inside_frame(x, y);
    let mut px = vec![0u8; (N * N * 4) as usize];
    let mut put = |x: i32, y: i32, c: [u8; 3]| {
        if (0..N).contains(&x) && (0..N).contains(&y) && !(x >= 22 && y >= 22) {
            let i = ((y * N + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
    };
    const FILL: [u8; 3] = [0xE8, 0xEE, 0xF5];
    const INK: [u8; 3] = [0x10, 0x14, 0x1A];
    for y in 0..N {
        for x in 0..N {
            if fill(x, y) {
                put(x, y, if glyph(x, y) { INK } else { FILL });
            } else if (-2..=2).any(|dy| (-2..=2).any(|dx| fill(x + dx, y + dy))) {
                put(x, y, INK);
            }
        }
    }
    for p in 0..tier.clamp(1, 3) as i32 {
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            put(4 + p * 4 + dx, 25 + dy, FILL);
        }
        for dx in -1..=2 {
            put(4 + p * 4 + dx, 24, INK);
            put(4 + p * 4 + dx, 27, INK);
        }
    }
    RgbaImage { width: N as u32, height: N as u32, pixels: px }
}

// ---------------------------------------------------------------------------
// Placeholder sounds (original, synthesised)
// ---------------------------------------------------------------------------

const RATE: u32 = 48_000;

/// Sum of decaying sine partials, one note after another; peak-normalised to −2 dBFS.
fn synth_notes(notes: &[(f32, f32)], partials: &[f32], noise: f32, seed: u64) -> Vec<f32> {
    let mut out = Vec::new();
    let mut rng = seed | 1;
    for &(freq, dur) in notes {
        let n = (dur * RATE as f32) as usize;
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let env = (t * 200.0).min(1.0) * (-(t / dur) * 3.0).exp();
            let mut v = 0.0f32;
            for (k, a) in partials.iter().enumerate() {
                v += a * (std::f32::consts::TAU * freq * (k + 1) as f32 * t).sin();
            }
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let nz = ((rng >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0;
            out.push((v + nz * noise) * env);
        }
    }
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs())).max(1e-6);
    let g = 0.79 / peak;
    out.iter_mut().for_each(|s| *s *= g);
    out
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let s: Vec<i16> = samples.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16).collect();
    crate::xact::wav_bytes_i16(RATE, 1, &s)
}

/// Base pitch (Hz) of a key: spreads factions / units over an octave.
fn pitch_of(key: &str) -> f32 {
    220.0 * 2f32.powf((fnv(key) % 1200) as f32 / 1200.0)
}

/// `<id>_select.wav`: a short two-note chirp.
pub fn placeholder_select_wav(id: &str) -> Vec<u8> {
    let f = pitch_of(id) * 2.0;
    wav(&synth_notes(&[(f, 0.08), (f * 1.5, 0.1)], &[1.0, 0.3], 0.0, fnv(id)))
}

/// `<id>_fire.wav`: a short noisy thump.
pub fn placeholder_fire_wav(id: &str) -> Vec<u8> {
    let f = pitch_of(id) * 0.5;
    wav(&synth_notes(&[(f, 0.16)], &[1.0, 0.5, 0.25], 0.8, fnv(id) ^ 0xF1))
}

/// Every faction-wide cue an original voice set needs (`presentation --coverage`), as
/// `(package-relative path, wav bytes)`: 16 announcer events, 11 select categories, 5 order
/// acks, 5 music stingers and the shared weapon / destroy / construct SFX.
pub fn placeholder_voice_set(key: &str) -> Vec<(String, Vec<u8>)> {
    let base = pitch_of(key);
    let dir = format!("factions/{key}/audio");
    let mut out = Vec::new();
    for (i, ev) in crate::audio_play::AnnouncerEvent::ALL.iter().enumerate() {
        let f = base * 2f32.powf(i as f32 / 16.0);
        let s = synth_notes(&[(f, 0.08), (f * 1.25, 0.08), (f * 1.5, 0.16)], &[1.0, 0.4, 0.2], 0.0, fnv(ev.slug()));
        out.push((format!("{dir}/announcer/{key}_announcer_{}.wav", ev.slug()), wav(&s)));
    }
    for (i, cat) in crate::audio_play::SELECT_CATEGORIES.iter().enumerate() {
        let f = base * 2.0 * 2f32.powf(i as f32 / 11.0);
        let s = synth_notes(&[(f, 0.07), (f * 1.33, 0.11)], &[1.0, 0.35], 0.0, fnv(cat));
        out.push((format!("{dir}/voice/{key}_select_{cat}.wav"), wav(&s)));
    }
    for (i, kind) in crate::audio_play::ACK_KINDS.iter().enumerate() {
        let f = base * 1.5 * 2f32.powf(i as f32 / 5.0);
        let s = synth_notes(&[(f * 1.5, 0.06), (f, 0.1)], &[1.0, 0.3], 0.0, fnv(kind));
        out.push((format!("{dir}/voice/{key}_ack_{kind}.wav"), wav(&s)));
    }
    for (i, kind) in crate::audio_play::MUSIC_STINGERS.iter().enumerate() {
        // A four-chord phrase per stinger; minor for defeat / battle, major otherwise.
        let minor = matches!(*kind, "battle" | "defeat");
        let third = if minor { 1.189 } else { 1.26 };
        let root = base * 0.5 * 2f32.powf(i as f32 / 12.0);
        let mut notes = Vec::new();
        for step in [1.0, 1.335, 1.5, 1.0] {
            for m in [1.0, third, 1.5] {
                notes.push((root * step * m, 0.12));
            }
        }
        let s = synth_notes(&notes, &[1.0, 0.5, 0.3, 0.1], 0.0, fnv(kind));
        out.push((format!("{dir}/music/{key}_music_{kind}.wav"), wav(&s)));
    }
    let sfx: [(&str, &str, f32, f32); 11] = [
        ("weapons", "weapon_light", 2.0, 0.6),
        ("weapons", "weapon_heavy", 0.7, 0.9),
        ("weapons", "weapon_aa", 3.0, 0.4),
        ("weapons", "destroy_small", 1.0, 1.0),
        ("weapons", "destroy_med", 0.7, 1.0),
        ("weapons", "destroy_huge", 0.4, 1.2),
        ("weapons", "destroy_struct", 0.5, 1.1),
        ("weapons", "nuke_impact", 0.25, 1.5),
        ("movement", "construct_start", 1.2, 0.2),
        ("movement", "construct_loop", 1.0, 0.15),
        ("movement", "activate", 1.6, 0.1),
    ];
    for (folder, name, mult, noise) in sfx {
        let s = synth_notes(&[(base * mult, 0.25)], &[1.0, 0.4], noise, fnv(name));
        out.push((format!("{dir}/{folder}/{key}_{name}.wav"), wav(&s)));
    }
    let gate = synth_notes(&[(base * 2.0, 0.1), (base * 3.0, 0.1)], &[1.0, 0.2], 0.1, fnv("gate_in"));
    out.push((format!("{dir}/movement/{key}_gate_in.wav"), wav(&gate)));
    out
}

/// Writes the placeholder art sources of one unit into `out_dir` (created): `<id>.glb`,
/// `<id>_albedo_team.png`, `<id>_rme.png`, `<id>_icon_rest.png`, `<id>_select.wav` and, for
/// armed shapes, `<id>_fire.wav`. Returns the written paths.
pub fn write_placeholder_sources(
    out_dir: &Path,
    id: &str,
    shape: Shape,
    tier: u8,
    base: [u8; 3],
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (format!("{id}.glb"), placeholder_glb(id, shape)),
        (format!("{id}_albedo_team.png"), png_bytes(&placeholder_albedo(base))?),
        (format!("{id}_rme.png"), png_bytes(&placeholder_rme())?),
        (format!("{id}_icon_rest.png"), png_bytes(&placeholder_icon(shape, tier))?),
        (format!("{id}_select.wav"), placeholder_select_wav(id)),
    ];
    if shape.armed() {
        files.push((format!("{id}_fire.wav"), placeholder_fire_wav(id)));
    }
    let mut out = Vec::new();
    for (name, bytes) in files {
        let p = out_dir.join(name);
        std::fs::write(&p, bytes).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        out.push(p);
    }
    Ok(out)
}

/// Runs the Phase 123 importer on `src_dir` and writes the engine files into `package`.
pub fn import_into(
    package: &Path,
    src_dir: &Path,
    id: &str,
    faction: &str,
    class: UnitClass,
    name: &str,
) -> Result<Vec<String>, String> {
    let files = crate::asset_import::import_unit_dir(src_dir, id, faction, class, name)?;
    for (rel, bytes) in &files.files {
        let p = package.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::write(&p, bytes).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
    }
    Ok(files.warnings)
}

// ---------------------------------------------------------------------------
// `farust faction new`: the 10-unit template faction
// ---------------------------------------------------------------------------

/// One unit of the template: id suffix, names and its placeholder shape (which also picks the
/// roster slot in [`template_faction_file`]).
#[derive(Debug, Clone, Copy)]
pub struct TemplateUnit {
    pub slug: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub help: &'static str,
    pub shape: Shape,
}

/// The template roster: the seven required slots plus three land units (tank, artillery,
/// mobile anti-air) = 10 units, all tech 1.
pub const TEMPLATE_UNITS: [TemplateUnit; 10] = [
    TemplateUnit {
        slug: "commander",
        name: "Commander",
        desc: "Armoured Command Unit",
        help: "Armoured Command Unit: builds the base, carries a heavy cannon. Losing it loses the game.",
        shape: Shape::Commander,
    },
    TemplateUnit {
        slug: "engineer",
        name: "Engineer",
        desc: "T1 engineer",
        help: "T1 engineer: builds and repairs structures, reclaims wrecks.",
        shape: Shape::Engineer,
    },
    TemplateUnit {
        slug: "factory",
        name: "Land Factory",
        desc: "Land factory (tier 1)",
        help: "Land factory: produces engineers and land units.",
        shape: Shape::Factory,
    },
    TemplateUnit {
        slug: "extractor",
        name: "Extractor",
        desc: "Mass extractor (tier 1)",
        help: "Mass extractor: build it on a mass deposit.",
        shape: Shape::Extractor,
    },
    TemplateUnit {
        slug: "generator",
        name: "Generator",
        desc: "Power generator (tier 1)",
        help: "Power generator: steady energy income.",
        shape: Shape::Generator,
    },
    TemplateUnit {
        slug: "turret",
        name: "Sentry Turret",
        desc: "T1 point defence",
        help: "T1 point defence: holds chokes and extractors against raids.",
        shape: Shape::Turret,
    },
    TemplateUnit {
        slug: "radar",
        name: "Radar Mast",
        desc: "T1 radar",
        help: "Radar: shows enemy units in a wide radius.",
        shape: Shape::Radar,
    },
    TemplateUnit {
        slug: "tank",
        name: "Line Tank",
        desc: "T1 tank",
        help: "T1 tank: the backbone of the army.",
        shape: Shape::Tank,
    },
    TemplateUnit {
        slug: "artillery",
        name: "Mortar",
        desc: "T1 artillery",
        help: "T1 artillery: slow arcing shells that out-range point defence.",
        shape: Shape::Artillery,
    },
    TemplateUnit {
        slug: "flak",
        name: "Flak Walker",
        desc: "T1 mobile anti-air",
        help: "T1 mobile anti-air: escorts the army against bombers and gunships.",
        shape: Shape::AntiAir,
    },
];

/// Options of `farust faction new`.
#[derive(Debug, Clone)]
pub struct NewFaction {
    pub key: String,
    pub name: String,
    /// Theme primary colour (`#RRGGBB`); border / accent are derived.
    pub color: [u8; 3],
    pub author: String,
    /// Skip placeholder art + voice (blueprints, loc, faction file, mission only).
    pub no_art: bool,
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|k| (f32::from(a[k]) * (1.0 - t) + f32::from(b[k]) * t).round() as u8)
}

/// Valid faction keys: lower-case ASCII letters / digits, starting with a letter, ≤ 16 chars,
/// not an FA faction or one of the bundled content factions.
pub fn valid_key(key: &str) -> Result<(), String> {
    if key.is_empty()
        || key.len() > 16
        || !key.starts_with(|c: char| c.is_ascii_lowercase())
        || !key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(format!(
            "faction key '{key}' must be 1–16 lower-case letters / digits starting with a letter (it prefixes every unit id: '{key}_tank')"
        ));
    }
    if ["uef", "cybran", "aeon", "seraphim", "bloom", "rustborn", "lattice"].contains(&key) {
        return Err(format!("faction key '{key}' is taken by a built-in or bundled faction"));
    }
    Ok(())
}

fn unit_id(key: &str, u: &TemplateUnit) -> String {
    format!("{key}_{}", u.slug)
}

const BUILT_BY_ENGINEER: &str = "'BUILTBYTIER1ENGINEER', 'BUILTBYTIER2ENGINEER', 'BUILTBYTIER3ENGINEER', 'BUILTBYCOMMANDER', 'BUILTBYTIER2COMMANDER', 'BUILTBYTIER3COMMANDER'";
const BUILT_BY_FACTORY: &str = "'BUILTBYTIER1FACTORY', 'BUILTBYTIER2FACTORY', 'BUILTBYTIER3FACTORY'";
const VETERAN: &str = "    Veteran = { Level1 = 3, Level2 = 6, Level3 = 9, Level4 = 12, Level5 = 15 },\n";

/// One weapon table (`AntiAir`: air targets only; `Artillery`: high arc, indirect).
fn weapon(label: &str, kind: &str, damage: f32, radius: f32, rof: f32, range: f32, velocity: f32) -> String {
    let (caps, range_cat, weapon_cat, extra) = match kind {
        "AntiAir" => ("Air", "UWRC_AntiAir", "Anti Air", ""),
        "Artillery" => {
            ("Land|Water|Seabed", "UWRC_IndirectFire", "Artillery", "            BallisticArc = 'RULEUBA_HighArc',\n")
        }
        _ => ("Land|Water|Seabed", "UWRC_DirectFire", "Direct Fire", ""),
    };
    format!(
        "    Weapon = {{\n        {{\n            Label = '{label}',\n            Damage = {damage},\n            DamageRadius = {radius},\n            DamageType = 'Normal',\n            RateOfFire = {rof},\n            MaxRadius = {range},\n            MuzzleVelocity = {velocity},\n{extra}            FireTargetLayerCapsTable = {{ Land = '{caps}', Water = '{caps}' }},\n            RangeCategory = '{range_cat}',\n            WeaponCategory = '{weapon_cat}',\n            TurretBoneYaw = 'body',\n            TurretYawSpeed = 120,\n        }},\n    }},\n"
    )
}

/// Gameplay blueprint text of one template unit (FA blueprint syntax, `docs/modding/
/// faction-kit.md` §3 explains every field the engine reads).
pub fn template_blueprint(key: &str, u: &TemplateUnit) -> String {
    let id = unit_id(key, u);
    let cat = key.to_ascii_uppercase();
    let mut s = String::new();
    let _ = writeln!(s, "-- {} gameplay blueprint (scaffolded by `farust faction new`, Phase 130).", u.name);
    let _ = writeln!(s, "-- Edit freely: stats, weapons, categories. Art lives in factions/{key}/units/{id}.bp.");
    s.push_str("UnitBlueprint {\n");
    let _ = writeln!(s, "    BlueprintId = '{id}',");
    let _ = writeln!(s, "    Description = '{}',", u.name);
    #[allow(clippy::type_complexity)]
    let (cats, hp, regen, armor, cost, build_time, vision, size, extra): (
        String,
        u32,
        u32,
        &str,
        (u32, u32),
        u32,
        u32,
        [f32; 3],
        String,
    ) = match u.shape {
        Shape::Commander => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'COMMAND', 'MOBILE', 'LAND', 'CONSTRUCTION', 'DIRECTFIRE', 'PATROLHELPER'"
            ),
            11_000,
            10,
            "Normal",
            (18_000, 5_000_000),
            60_000,
            26,
            [1.2, 1.6, 1.2],
            String::new(),
        ),
        Shape::Engineer => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'MOBILE', 'LAND', 'ENGINEER', 'CONSTRUCTION', 'REPAIR', 'RECLAIM', 'PATROLHELPER', {BUILT_BY_FACTORY}"
            ),
            160,
            0,
            "Normal",
            (52, 260),
            260,
            20,
            [0.6, 0.6, 0.7],
            String::new(),
        ),
        Shape::Factory => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'STRUCTURE', 'SORTECONOMY', 'FACTORY', 'CONSTRUCTION', 'RALLYPOINT', 'SHOWQUEUE', 'LAND', {BUILT_BY_ENGINEER}"
            ),
            4_800,
            0,
            "Structure",
            (240, 2_100),
            300,
            20,
            [5.0, 4.0, 5.0],
            String::new(),
        ),
        Shape::Extractor => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'STRUCTURE', 'SORTECONOMY', 'LAND', 'MASSEXTRACTION', 'MASSPRODUCTION', {BUILT_BY_ENGINEER}"
            ),
            600,
            0,
            "Structure",
            (36, 360),
            60,
            20,
            [2.0, 1.6, 2.0],
            String::new(),
        ),
        Shape::Generator => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'STRUCTURE', 'SORTECONOMY', 'LAND', 'ENERGYPRODUCTION', {BUILT_BY_ENGINEER}"
            ),
            600,
            0,
            "Structure",
            (75, 750),
            125,
            20,
            [2.0, 1.6, 2.0],
            String::new(),
        ),
        Shape::Turret => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'STRUCTURE', 'SORTECONOMY', 'LAND', 'DIRECTFIRE', {BUILT_BY_ENGINEER}"
            ),
            1_300,
            4,
            "Structure",
            (160, 800),
            250,
            24,
            [1.0, 0.8, 1.0],
            weapon("SentryGun", "Direct", 18.0, 0.0, 1.2, 26.0, 40.0),
        ),
        Shape::Radar => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'STRUCTURE', 'SORTECONOMY', 'LAND', 'RADAR', 'INTELLIGENCE', {BUILT_BY_ENGINEER}"
            ),
            300,
            0,
            "Structure",
            (40, 400),
            80,
            20,
            [1.0, 0.8, 1.0],
            String::new(),
        ),
        Shape::Tank | Shape::Scout => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'MOBILE', 'LAND', 'DIRECTFIRE', {BUILT_BY_FACTORY}"
            ),
            400,
            0,
            "Normal",
            (56, 270),
            280,
            20,
            [0.7, 0.6, 1.0],
            weapon("Cannon", "Direct", 26.0, 0.0, 0.9, 18.0, 28.0),
        ),
        Shape::Artillery => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'MOBILE', 'LAND', 'INDIRECTFIRE', {BUILT_BY_FACTORY}"
            ),
            240,
            0,
            "Normal",
            (54, 270),
            270,
            20,
            [0.7, 0.6, 1.0],
            weapon("Mortar", "Artillery", 90.0, 2.0, 0.33, 34.0, 14.0),
        ),
        Shape::AntiAir => (
            format!(
                "'SELECTABLE', '{cat}', 'TECH1', 'VISIBLETORECON', 'RECLAIMABLE', 'MOBILE', 'LAND', 'ANTIAIR', {BUILT_BY_FACTORY}"
            ),
            240,
            0,
            "Normal",
            (55, 275),
            275,
            20,
            [0.7, 0.6, 1.0],
            weapon("Flak", "AntiAir", 11.0, 2.0, 2.0, 30.0, 40.0),
        ),
    };
    let _ = writeln!(s, "    Categories = {{ {cats} }},");
    let _ =
        writeln!(s, "    Defense = {{ MaxHealth = {hp}, Health = {hp}, RegenRate = {regen}, ArmorType = '{armor}' }},");
    let _ = writeln!(s, "    Display = {{ ContentUnit = '{id}', UniformScale = 1 }},");
    s.push_str("    Economy = {\n");
    let _ = writeln!(s, "        BuildCostMass = {},", cost.0);
    let _ = writeln!(s, "        BuildCostEnergy = {},", cost.1);
    let _ = writeln!(s, "        BuildTime = {build_time},");
    match u.shape {
        Shape::Commander => {
            let _ = writeln!(s, "        BuildRate = 10,");
            let _ = writeln!(s, "        BuildableCategory = {{ 'BUILTBYCOMMANDER {cat}' }},");
            s.push_str("        MaxBuildDistance = 10,\n");
            s.push_str("        ProductionPerSecondMass = 1,\n        ProductionPerSecondEnergy = 20,\n");
            s.push_str("        StorageMass = 650,\n        StorageEnergy = 4000,\n");
        }
        Shape::Engineer => {
            let _ = writeln!(s, "        BuildRate = 5,");
            let _ = writeln!(s, "        BuildableCategory = {{ 'BUILTBYTIER1ENGINEER {cat}' }},");
            s.push_str("        MaxBuildDistance = 6,\n");
        }
        Shape::Factory => {
            let _ = writeln!(s, "        BuildRate = 20,");
            let _ = writeln!(
                s,
                "        BuildableCategory = {{ 'BUILTBYTIER1FACTORY {cat} MOBILE LAND', 'BUILTBYTIER1FACTORY {cat} MOBILE CONSTRUCTION' }},"
            );
        }
        Shape::Extractor => s.push_str("        ProductionPerSecondMass = 2,\n"),
        Shape::Generator => s.push_str("        ProductionPerSecondEnergy = 20,\n"),
        _ => {}
    }
    s.push_str("    },\n");
    let _ = writeln!(s, "    General = {{ UnitName = '{}', TechLevel = 'RULEUTL_Basic' }},", u.name);
    if u.shape == Shape::Radar {
        let _ = writeln!(s, "    Intel = {{ VisionRadius = {vision}, RadarRadius = 115 }},");
    } else {
        let _ = writeln!(s, "    Intel = {{ VisionRadius = {vision} }},");
    }
    match u.shape {
        Shape::Commander => s.push_str(
            "    Physics = { MotionType = 'RULEUMT_Amphibious', MaxSpeed = 1.7, MaxAcceleration = 1.7, TurnRate = 90 },\n",
        ),
        Shape::Engineer => s.push_str(
            "    Physics = { MotionType = 'RULEUMT_Amphibious', MaxSpeed = 1.9, MaxAcceleration = 1.9, TurnRate = 120 },\n",
        ),
        Shape::Tank | Shape::Scout => s.push_str(
            "    Physics = { MotionType = 'RULEUMT_Land', MaxSpeed = 3, MaxAcceleration = 3, TurnRate = 90 },\n",
        ),
        Shape::Artillery => s.push_str(
            "    Physics = { MotionType = 'RULEUMT_Land', MaxSpeed = 2.6, MaxAcceleration = 2.6, TurnRate = 90 },\n",
        ),
        Shape::AntiAir => s.push_str(
            "    Physics = { MotionType = 'RULEUMT_Land', MaxSpeed = 3.2, MaxAcceleration = 3.2, TurnRate = 90 },\n",
        ),
        _ => {
            let f = size[0];
            let _ = writeln!(
                s,
                "    Physics = {{ MotionType = 'RULEUMT_None', MaxSpeed = 0, SkirtSizeX = {f}, SkirtSizeZ = {f}, SkirtOffsetX = 0, SkirtOffsetZ = 0 }},"
            );
            let _ = writeln!(s, "    Footprint = {{ SizeX = {f}, SizeZ = {f} }},");
        }
    }
    let _ = writeln!(s, "    Help = '{}',", u.help.replace('\'', "\\'"));
    let _ = writeln!(s, "    SizeX = {}, SizeY = {}, SizeZ = {},", size[0], size[1], size[2]);
    if u.shape.mobile() && u.shape != Shape::Commander {
        s.push_str("    Transport = { TransportClass = 1 },\n");
    }
    if u.shape == Shape::Commander {
        s.push_str(&weapon("HeavyCannon", "Direct", 100.0, 0.0, 1.0, 22.0, 35.0));
        s.push_str(
            "    -- Enhancements (Phase 18 / 89 keys: NewBuildRate, NewHealth, NewRegenRate, NewMaxRadius,\n    -- NewVisionRadius, NewRateOfFire, ...). Slots: LCH, RCH, Back.\n",
        );
        s.push_str("    Enhancements = {\n");
        s.push_str("        RapidFabrication = { Slot = 'LCH', Name = 'Rapid Fabrication', BuildCostMass = 600, BuildCostEnergy = 15000, BuildTime = 700, NewBuildRate = 25 },\n");
        s.push_str("        ReinforcedPlating = { Slot = 'Back', Name = 'Reinforced Plating', BuildCostMass = 900, BuildCostEnergy = 20000, BuildTime = 900, NewHealth = 3000, NewRegenRate = 20 },\n");
        s.push_str("        LongBarrel = { Slot = 'RCH', Name = 'Long Barrel', BuildCostMass = 700, BuildCostEnergy = 18000, BuildTime = 700, NewMaxRadius = 30 },\n");
        s.push_str("    },\n");
    } else {
        s.push_str(&extra);
    }
    if u.shape.mobile() {
        s.push_str(VETERAN);
    }
    s.push_str("}\n");
    s
}

const SCAFFOLD_TAGLINE: &str = "A new faction — replace this one-line pitch";
const SCAFFOLD_DESCRIPTION: &str = "One sentence shown in lobbies and tooltips.";
const SCAFFOLD_LORE: &str = "Two or three sentences of original lore for the Faction Select screen.";
const SCAFFOLD_PLAYSTYLE: [&str; 3] = ["What the faction is good at", "What it is weak at", "Its signature trick"];

/// The faction definition file (`factions/<key>/<key>_faction.bp`).
pub fn template_faction_file(o: &NewFaction) -> String {
    let k = &o.key;
    let cat = k.to_ascii_uppercase();
    let id = |slug: &str| format!("{k}_{slug}");
    let border = mix(o.color, [255, 255, 255], 0.25);
    let accent = mix(o.color, [0xEC, 0xE8, 0xD0], 0.7);
    let panel = mix(o.color, [0x0C, 0x0C, 0x10], 0.9);
    format!(
        r#"-- {name} — faction definition (scaffolded by `farust faction new`, Phase 130).
-- Format: docs/FACTIONS.md "Faction definition files"; walkthrough: docs/modding/faction-kit.md.
FactionBlueprint {{
    Key = '{k}',                     -- stable id: lobby, --factions, handshake, unit id prefix
    Name = '{name}',
    Tagline = '{SCAFFOLD_TAGLINE}',
    Description = '{SCAFFOLD_DESCRIPTION}',
    Lore = '{SCAFFOLD_LORE}',
    Playstyle = {{
        '{p0}',
        '{p1}',
        '{p2}',
    }},
    Category = '{cat}',              -- blueprint category that marks this faction's units
    LobbyOrder = 20,                 -- after the FA four (0-3) and the bundled factions (10-12)
    -- Roster slots: which blueprint fills each role. Required: Commander, Factory, Extractor,
    -- Generator, PointDefense, Radar, Engineer, LandUnits. Build trees are NOT listed here:
    -- they come from each unit's BuildableCategory (Economy) and categories (BUILTBY...).
    Roster = {{
        Commander = '{cmd}',
        Factory = '{fac}',
        Extractor = '{mex}',
        Generator = '{pgen}',
        PointDefense = '{pd}',
        Radar = '{radar}',
        Engineer = '{eng}',
        LandUnits = {{ '{tank}', '{arty}', '{flak}' }},
    }},
    -- Mechanic hooks: 'Standard' = FA behaviour; or {{ Kind = 'Scaled', MassPct = .., EnergyPct = .. }}
    -- (Economy), {{ Kind = 'Scaled', BuildRatePct = .. }} (Construction), {{ Kind = 'Scaled', SpeedPct = .. }} (Movement).
    Mechanics = {{
        Economy = 'Standard',
        Construction = 'Standard',
        Movement = 'Standard',
    }},
    Theme = {{ Primary = '{primary}', Border = '{border}', Accent = '{accent}', PanelBg = '{panel}E0' }},
    Voice = '{k}',                   -- original voice set: factions/{k}/audio/**/{k}_*.wav
    Effects = 'uef',                 -- weapon-effect style (an FA style for now)
    -- AI tables (Phase 19 openings, Phase 127 knobs and reactions). Steps: docs/modding/faction-kit.md §6.
    Ai = {{
        OpeningAcu = {{ 'LandFactory', 'Mex', 'Mex', 'Pgen', 'Pgen', 'Mex', 'Mex', 'Pgen', 'LandFactory', 'Pgen' }},
        OpeningFactory = {{ 'Engineer', 'Engineer', 'Scout', 'Engineer', 'Line', 'Engineer', 'Line' }},
        -- AI profile knobs (keys of data/ai/*.profile) this faction plays with.
        Profile = {{ }},
        -- Reactions to what the AI has seen (never to the enemy faction key): here, add the
        -- mortar to the factory mix once enemy mobile artillery of 30+ DPS per unit was seen.
        React = {{
            {{ EnemyArtilleryDps = {{ 30, 1000 }}, Build = {{ Units = {{ '{arty}' }}, Weight = 10 }} }},
        }},
    }},
}}
"#,
        name = o.name,
        p0 = SCAFFOLD_PLAYSTYLE[0],
        p1 = SCAFFOLD_PLAYSTYLE[1],
        p2 = SCAFFOLD_PLAYSTYLE[2],
        cmd = id("commander"),
        fac = id("factory"),
        mex = id("extractor"),
        pgen = id("generator"),
        pd = id("turret"),
        radar = id("radar"),
        eng = id("engineer"),
        tank = id("tank"),
        arty = id("artillery"),
        flak = id("flak"),
        primary = hex(o.color),
        border = hex(border),
        accent = hex(accent),
        panel = hex(panel),
    )
}

/// `loc/us/<key>_units.lua`: `<id>_name`, `<id>_desc`, `<id>_help` for every unit.
pub fn template_loc(o: &NewFaction) -> String {
    let mut s = format!(
        "-- {} unit strings (English). Translations: loc/<LANG>/{}_units.lua with the same keys.\n",
        o.name, o.key
    );
    for u in &TEMPLATE_UNITS {
        let id = unit_id(&o.key, u);
        let q = |t: &str| t.replace('"', "\\\"");
        let _ = writeln!(s, "{id}_name=\"{}\"", q(u.name));
        let _ = writeln!(s, "{id}_desc=\"{}\"", q(u.desc));
        let _ = writeln!(s, "{id}_help=\"{}\"", q(u.help));
    }
    s
}

/// `missions/<key>_tutorial.farust-mission`: a Phase 104 tutorial challenge.
pub fn template_tutorial(o: &NewFaction) -> String {
    let k = &o.key;
    let up = k.to_ascii_uppercase();
    format!(
        r#"# {name} tutorial challenge (Phase 104 / 128 format, scaffolded by `farust faction new`).
# Check:  farust --mod DIR mission-lint DIR/missions/{k}_tutorial.farust-mission --run 9000 --human-ai hard
# Medal:  farust --mod DIR challenge run {k}_tutorial --human-ai hard --profile modtest
mission "{name}: First Steps"
map SCMP_007
victory sandbox
challenge {k}_tutorial tutorial
briefing "Welcome, Commander. Every {name} base starts the same way: claim mass, raise power, open a factory."
briefing "Build 2 Extractors, a Land Factory, and field 4 Line Tanks."
score time
medal bronze 9:00
medal silver 7:00
medal gold 5:00
army 0 faction {k} human at ARMY_1
army 1 faction uef ai none at ARMY_2
objective basics primary "Build 2 Extractors, 1 Land Factory and 4 Line Tanks"
when count 0 {up}_EXTRACTOR >= 2 and count 0 {up}_FACTORY >= 1 and count 0 {up}_TANK >= 4 do objective basics complete; win 0
when dead commander 0 do objective basics fail; lose 0
when at 15:00 do objective basics fail; lose 0
"#,
        name = o.name
    )
}

fn template_credits(o: &NewFaction) -> String {
    format!(
        r#"# Per-file attribution (docs/art/PIPELINE.md §6). `farust asset check` fails when a shipped
# file is not matched by an [[asset]] paths glob. Replace the placeholder entry as real art lands.

[package]
name = "{key}"
licence = "CC-BY-SA-4.0"
attribution = "{author}"

[[asset]]
paths = ["factions/{key}/**", "units/**", "loc/**", "missions/**"]
title = "{name}: gameplay data and placeholder art, voice and music"
authors = ["{author}"]
licence = "CC-BY-SA-4.0"
year = 2026
original = true
ai_assisted = false
notes = "Scaffolded by `farust faction new` (Phase 130): procedural placeholder meshes, textures, icons and synthesised sounds."
"#,
        key = o.key,
        name = o.name,
        author = o.author
    )
}

fn template_readme(o: &NewFaction) -> String {
    format!(
        r#"# {name} (`{key}`)

A farust faction mod scaffolded by `farust faction new` (Phase 130). Guide:
`docs/modding/faction-kit.md` in the farust repository.

```sh
farust faction check .                                   # everything in one pass
farust --mod . skirmish SCMP_007 --factions {key},uef --ai hard,easy --quiet
farust asset pack . && farust asset check .              # refresh + verify hashes
farust asset bundle . --out {key}.farc                   # ship it
```

Layout: `factions/{key}/{key}_faction.bp` (faction definition), `units/<id>/<id>_unit.bp`
(gameplay), `factions/{key}/units|meshes|textures|icons|anims|audio/` (engine art written by
`farust asset import`), `src/` (art sources, not shipped), `loc/us/`, `missions/`.
Licence: CC-BY-SA-4.0 (`LICENSE-CC-BY-SA-4.0.txt`), credits in `CREDITS.toml`.
"#,
        name = o.name,
        key = o.key
    )
}

/// Full text of CC-BY-SA-4.0 (the scaffold's package licence; `asset check` requires it).
const CC_BY_SA_TEXT: &str = include_str!("../content/farust-content/LICENSE-CC-BY-SA-4.0.txt");

fn write_rel(dir: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&p, bytes).map_err(|e| format!("cannot write {}: {e}", p.display()))
}

/// Writes a complete faction mod into `dir` (must be empty or missing). Returns notes.
pub fn scaffold(dir: &Path, o: &NewFaction) -> Result<Vec<String>, String> {
    valid_key(&o.key)?;
    if dir.exists() && std::fs::read_dir(dir).map(|mut r| r.next().is_some()).unwrap_or(false) {
        return Err(format!("{} is not empty (scaffold into a new folder)", dir.display()));
    }
    let k = &o.key;
    let mut notes = Vec::new();
    write_rel(
        dir,
        "mod_info.lua",
        format!(
            "-- {name}: a farust faction mod (Phase 130 faction kit).\nname = \"{name}\"\nuid = \"{k}-faction\"\nversion = \"0.1.0\"\nauthor = \"{author}\"\ndescription = \"The {name} faction: 10 units, AI tables, voice set and a tutorial challenge.\"\n",
            name = o.name,
            author = o.author
        )
        .as_bytes(),
    )?;
    write_rel(
        dir,
        "package.toml",
        format!(
            "# farust content package manifest (Phase 123). [package] is edited by hand; [files] is\n# rewritten by `farust asset pack`.\n\n[package]\nname = \"{name}\"\nuid = \"{k}-faction\"\nversion = \"0.1.0\"\nlicence = \"CC-BY-SA-4.0\"\nattribution = \"{author}\"\ndescription = \"The {name} faction mod.\"\nengine = \">=0.1\"\n\n[files]\n",
            name = o.name,
            author = o.author
        )
        .as_bytes(),
    )?;
    write_rel(dir, "LICENSE-CC-BY-SA-4.0.txt", CC_BY_SA_TEXT.as_bytes())?;
    write_rel(dir, "CREDITS.toml", template_credits(o).as_bytes())?;
    write_rel(dir, "README.md", template_readme(o).as_bytes())?;
    write_rel(dir, &format!("factions/{k}/{k}_faction.bp"), template_faction_file(o).as_bytes())?;
    for u in &TEMPLATE_UNITS {
        let id = unit_id(k, u);
        write_rel(dir, &format!("units/{id}/{id}_unit.bp"), template_blueprint(k, u).as_bytes())?;
    }
    write_rel(dir, &format!("loc/us/{k}_units.lua"), template_loc(o).as_bytes())?;
    write_rel(dir, &format!("missions/{k}_tutorial.farust-mission"), template_tutorial(o).as_bytes())?;
    notes.push(format!("wrote faction file, {} unit blueprints, loc, tutorial", TEMPLATE_UNITS.len()));
    if !o.no_art {
        for u in &TEMPLATE_UNITS {
            let id = unit_id(k, u);
            let src = dir.join("src").join(k).join(&id);
            write_placeholder_sources(&src, &id, u.shape, 1, o.color)?;
            let w = import_into(dir, &src, &id, k, u.shape.class(), u.name)?;
            for w in w {
                notes.push(format!("{id}: warning: {w}"));
            }
        }
        for (rel, bytes) in placeholder_voice_set(k) {
            write_rel(dir, &rel, &bytes)?;
        }
        notes.push(format!("placeholder art imported for {} units; original voice set written", TEMPLATE_UNITS.len()));
    }
    let m = crate::content_pack::pack(dir)?;
    notes.push(format!("packed {} files", m.files.len()));
    Ok(notes)
}

// ---------------------------------------------------------------------------
// `farust faction check`: one-pass validation of a faction mod
// ---------------------------------------------------------------------------

/// Result of [`check_mod`].
#[derive(Debug, Default, Clone)]
pub struct CheckReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

impl CheckReport {
    fn err(&mut self, s: impl Into<String>) {
        self.errors.push(s.into());
    }
    fn warn(&mut self, s: impl Into<String>) {
        self.warnings.push(s.into());
    }
    fn note(&mut self, s: impl Into<String>) {
        self.notes.push(s.into());
    }
}

/// Validates the faction mod in `dir` against the FA data in `game_dir` (or the synthetic FA
/// catalog of the tests when `roots` is given). See `docs/modding/faction-kit.md` §9.
pub fn check_mod(
    dir: &Path,
    game_dir: &Path,
    roots: Option<std::collections::BTreeMap<String, crate::blueprint::Value>>,
) -> Result<CheckReport, String> {
    use crate::ai_build::{FactoryStep, Step};
    use crate::skirmish::{Catalog, Role};
    let mut r = CheckReport::default();
    let m = crate::mods::Mod::load_dir(dir)?;
    r.note(format!("mod '{}' (uid {}, version {}), {} blueprint file(s)", m.name, m.uid, m.version, m.files.len()));
    let mods = vec![m.clone()];
    let defs: Vec<crate::faction::FactionDef> = match crate::faction::registry(&mods) {
        Ok(defs) => defs
            .into_iter()
            .filter(|d| matches!(&d.source, crate::faction::FactionSource::Mod { uid, .. } if *uid == m.uid))
            .collect(),
        Err(e) => {
            r.err(format!("faction file: {e}"));
            return Ok(r);
        }
    };
    if defs.is_empty() {
        r.err("no FactionBlueprint under factions/ (expected factions/<key>/<key>_faction.bp)");
        return Ok(r);
    }
    let roots = match roots {
        Some(r) => r,
        None => Catalog::read_blueprints(game_dir)
            .map_err(|e| format!("{e} (faction check needs the FA game data: pass GAME_DIR or set FA_PATH)"))?,
    };
    // Roster slots that name no blueprint (a unit removed or renamed without updating the faction
    // file) would otherwise surface as "cannot read units/<ID>/..." from the FA data.
    let mod_ids: Vec<String> = m.blueprints()?.into_iter().map(|(id, _)| id).collect();
    let mut dangling = false;
    for d in &defs {
        for (id, role, _) in d.roster.load_plan() {
            if !mod_ids.iter().any(|m| m == id) && !roots.contains_key(id) {
                dangling = true;
                r.err(format!(
                    "{}: the roster ({role:?} slot) names '{}', but there is no blueprint units/{l}/{l}_unit.bp with that BlueprintId (unit removed or renamed? update Roster in the faction file)",
                    d.key,
                    id,
                    l = id.to_ascii_lowercase()
                ));
            }
        }
        for rule in &d.ai_react {
            for (u, _) in &rule.build {
                if !mod_ids.contains(u) && !roots.contains_key(u) {
                    dangling = true;
                    r.err(format!("{}: Ai.React names '{u}', which is not a blueprint of this mod", d.key));
                }
            }
        }
    }
    if dangling {
        return Ok(r);
    }
    let catalog = match Catalog::from_roots_with_mods(game_dir, roots, &mods) {
        Ok(c) => c,
        Err(e) => {
            r.err(format!("catalog: {e}"));
            return Ok(r);
        }
    };
    let loc = crate::loc::LocDb::load_with_mods(game_dir, &mods);
    let challenges = crate::challenge::mod_challenges_in(&mods);
    for d in &defs {
        let key = d.key.as_str();
        let Some(fi) = catalog.faction_index(key) else {
            r.err(format!("{key}: not in the catalog"));
            continue;
        };
        let f = &catalog.factions[fi];
        let roster = catalog.faction_roster(fi);
        r.note(format!(
            "faction '{key}' ({}), category {}, wire id {}: {} playable unit(s), commander {}",
            d.name,
            d.category,
            d.wire_id,
            roster.len(),
            f.commander
        ));
        // Presentation data on the definition.
        if d.tagline.trim().is_empty() || d.lore_text().trim().is_empty() || d.playstyle.is_empty() {
            r.warn(format!("{key}: Tagline / Lore / Playstyle missing (Faction Select screen)"));
        }
        let scaffold_text = [SCAFFOLD_TAGLINE, SCAFFOLD_DESCRIPTION, SCAFFOLD_LORE];
        if scaffold_text.contains(&d.tagline.as_str())
            || scaffold_text.contains(&d.description.as_str())
            || scaffold_text.contains(&d.lore.as_str())
            || d.playstyle.iter().any(|p| SCAFFOLD_PLAYSTYLE.contains(&p.as_str()))
        {
            r.warn(format!(
                "{key}: Tagline / Description / Lore / Playstyle still hold the scaffold's placeholder text"
            ));
        }
        if d.theme.is_none() {
            r.warn(format!("{key}: no Theme (the HUD falls back to the UEF palette)"));
        }
        if !d.has_original_voice() {
            r.warn(format!("{key}: Voice = '{}' reuses an FA voice bank", d.voice));
        }
        // Build tree: everything playable must be reachable from the commander.
        let mut reach: Vec<String> = vec![f.commander.clone()];
        let mut i = 0;
        while i < reach.len() {
            let b = reach[i].clone();
            for o in catalog.build_options(&b) {
                if !reach.contains(&o.id) {
                    reach.push(o.id.clone());
                }
            }
            i += 1;
        }
        for t in &roster {
            if !reach.contains(&t.id) {
                r.err(format!(
                    "{key}: {} is in the roster but nothing builds it (check its BUILTBY* categories and the builders' BuildableCategory)",
                    t.id
                ));
            }
        }
        for (slot, id) in [("Factory", &f.factory), ("Extractor", &f.extractor), ("Generator", &f.generator)] {
            if !catalog.builder_can_build(&f.commander, id) {
                r.err(format!("{key}: the commander cannot build its {slot} {id}"));
            }
            if !catalog.builder_can_build(&f.engineer, id) {
                r.err(format!("{key}: the engineer cannot build its {slot} {id}"));
            }
        }
        if !catalog.builder_can_produce(&f.factory, &f.engineer) {
            r.err(format!("{key}: the factory {} cannot produce the engineer {}", f.factory, f.engineer));
        }
        for u in &f.land_units {
            if !catalog.builder_can_produce(&f.factory, u) {
                r.err(format!("{key}: the factory {} cannot produce land unit {u}", f.factory));
            }
        }
        r.note(format!(
            "{key}: build tree — commander builds {}, factory produces {}",
            catalog.build_options(&f.commander).len(),
            catalog.build_options(&f.factory).len()
        ));
        // AI tables: every opening step needs its slot.
        for s in &d.opening_acu {
            let (need, slot) = match s {
                Step::Mex => (&f.extractor, "Extractor"),
                Step::Pgen => (&f.generator, "Generator"),
                Step::Hydro => (&f.hydro, "Hydro"),
                Step::LandFactory => (&f.factory, "Factory"),
                Step::AirFactory => (&f.air_factory, "AirFactory"),
                Step::NavalFactory => (&f.naval_factory, "NavalFactory"),
                Step::EnergyStorage => (&f.energy_storage, "EnergyStorage"),
                Step::Radar => (&f.radar, "Radar"),
                Step::PointDefense => (&f.point_defense, "PointDefense"),
                Step::RootNode => (&f.root_node, "RootNode"),
            };
            if need.is_empty() {
                r.warn(format!("{key}: Ai.OpeningAcu step {s:?} needs roster slot {slot} (the step is skipped)"));
            }
        }
        if d.opening_factory.iter().any(|s| matches!(s, FactoryStep::Scout | FactoryStep::Line))
            && f.land_units.is_empty()
        {
            r.err(format!("{key}: Ai.OpeningFactory builds land units but LandUnits is empty"));
        }
        let mut ai_units: Vec<String> = Vec::new();
        for rule in &d.ai_react {
            ai_units.extend(rule.build.iter().map(|(u, _)| u.clone()));
        }
        if let Some(cb) = &d.counter_battery {
            ai_units.extend(cb.units.iter().cloned());
        }
        ai_units.extend(d.adjacency_fill.iter().map(|a| a.giver.clone()));
        for u in ai_units {
            if catalog.get(&u).is_none() {
                r.err(format!("{key}: an Ai table names {u}, which is not a loaded blueprint"));
            }
        }
        // Per unit: art, loc, sanity.
        let (mut art_ok, mut loc_ok) = (0usize, 0usize);
        for t in &roster {
            let id = t.id.to_ascii_lowercase();
            match t.ext.content_art.as_deref() {
                Some(art) => match crate::asset_import::load_content_unit(dir, art) {
                    Ok(cu) => {
                        art_ok += 1;
                        if !cu.clips.iter().any(|(n, _, _)| n == "idle") {
                            r.warn(format!("{}: art '{art}' has no idle clip", t.id));
                        }
                    }
                    Err(e) => r.err(format!("{}: Display.ContentUnit '{art}' does not load: {e}", t.id)),
                },
                None => r.warn(format!(
                    "{}: no Display.ContentUnit — it renders as a generic role mesh (import art with `farust asset import`)",
                    t.id
                )),
            }
            let has = |suffix: &str| {
                let k = format!("{id}_{suffix}");
                loc.tables.get("us").is_some_and(|tb| tb.get(&k).is_some_and(|v| !v.trim().is_empty()))
            };
            let missing: Vec<&str> = ["name", "desc", "help"].into_iter().filter(|s| !has(s)).collect();
            if missing.is_empty() {
                loc_ok += 1;
            } else {
                r.warn(format!(
                    "{}: loc/us is missing {}",
                    t.id,
                    missing.iter().map(|s| format!("{id}_{s}")).collect::<Vec<_>>().join(", ")
                ));
            }
            if t.role == Role::Mobile && t.weapons.is_empty() && t.domain != crate::flowfield::NavDomain::Air {
                r.warn(format!("{}: a land unit without weapons (the AI uses LandUnits as its army)", t.id));
            }
        }
        r.note(format!("{key}: art {art_ok}/{} units, loc {loc_ok}/{} units", roster.len(), roster.len()));
        // Art shipped for ids no unit uses (left over after removing or renaming a unit).
        let used: Vec<String> =
            catalog.types.values().filter_map(|t| t.ext.content_art.as_deref().map(str::to_ascii_lowercase)).collect();
        if let Ok(rd) = std::fs::read_dir(dir.join("factions").join(key).join("units")) {
            let mut orphans: Vec<String> = rd
                .flatten()
                .filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()))
                .filter(|art| !used.contains(art))
                .collect();
            orphans.sort();
            for art in orphans {
                r.warn(format!(
                    "{key}: art '{art}' is shipped but no unit's Display.ContentUnit uses it (left over? delete factions/{key}/*/{art}_* and factions/{key}/audio/*/{art}_*)"
                ));
            }
        }
        // Tutorial challenge.
        match challenges.iter().find(|c| c.category() == "tutorial" && c.faction() == key) {
            None => r.warn(format!("{key}: no tutorial challenge (missions/*.farust-mission with `challenge ID tutorial` and a human army of faction {key})")),
            Some(c) => {
                let map = crate::pack_lint::resolve_map(&c.mission.map, game_dir)
                    .ok()
                    .and_then(|files| crate::skirmish::MapContext::load_files(game_dir, &files).ok());
                let opts = crate::pack_lint::MissionLintOpts { run_ticks: 0, human_ai: None, trace: None, seed: crate::sim::DEFAULT_SEED };
                let rep = crate::pack_lint::lint_mission_with(c.id(), &c.mission.source, map.as_ref(), Some(&catalog), &opts);
                for i in &rep.issues {
                    // Without the map installed the map itself is the only thing left unchecked.
                    if map.is_none() && i.msg.contains("is not installed") {
                        r.warn(format!("tutorial {}: {i} (map checks skipped)", c.id()));
                    } else if i.level == crate::pack_lint::Level::Error {
                        r.err(format!("tutorial {}: {i}", c.id()));
                    } else {
                        r.warn(format!("tutorial {}: {i}", c.id()));
                    }
                }
                r.note(format!(
                    "{key}: tutorial challenge '{}' (\"{}\") on {}{}",
                    c.id(),
                    c.title(),
                    c.mission.map,
                    if map.is_none() { " — map not found, map checks skipped" } else { "" }
                ));
            }
        }
    }
    // Package hashes / licence / credits.
    if dir.join(crate::content_pack::MANIFEST).is_file() {
        match crate::content_pack::check_dir(dir) {
            Ok(n) => n.into_iter().for_each(|n| r.note(format!("package: {n}"))),
            Err(e) => r.err(format!("package: {e}")),
        }
    } else {
        r.warn("no package.toml: the mod works from its folder but cannot be bundled / hash-verified (docs §10)");
    }
    Ok(r)
}

fn flag<'a>(args: &'a [String], k: &str) -> Option<&'a str> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// `farust faction new KEY --out DIR [--name NAME] [--color #RRGGBB] [--author A] [--no-art]`,
/// `farust faction check DIR [GAME_DIR]`.
pub fn cmd_faction(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust faction new KEY --out DIR [--name \"Display Name\"] [--color #RRGGBB] [--author NAME] [--no-art]\n\
                         \x20      farust faction check DIR [GAME_DIR]";
    match args.get(2).map(String::as_str) {
        Some("new") => {
            let key = args.get(3).filter(|a| !a.starts_with("--")).ok_or(USAGE)?.to_ascii_lowercase();
            let out = PathBuf::from(flag(args, "--out").ok_or(USAGE)?);
            let name = flag(args, "--name").map(str::to_string).unwrap_or_else(|| {
                let mut c = key.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            });
            let color = match flag(args, "--color") {
                Some(c) => parse_hex_rgb(c).ok_or("--color must be #RRGGBB")?,
                None => [0x4C, 0x9E, 0xB8],
            };
            let author = flag(args, "--author").unwrap_or("farust modder").to_string();
            let o = NewFaction { key: key.clone(), name, color, author, no_art: crate::has_flag(args, "--no-art") };
            let notes = scaffold(&out, &o)?;
            println!("scaffolded faction '{key}' ({}) in {}", o.name, out.display());
            for n in notes {
                println!("  {n}");
            }
            println!("next: farust faction check {}", out.display());
            Ok(())
        }
        Some("check") => {
            let dir = PathBuf::from(args.get(3).filter(|a| !a.starts_with("--")).ok_or(USAGE)?);
            let game_dir = args
                .get(4)
                .filter(|a| !a.starts_with("--"))
                .map(PathBuf::from)
                .unwrap_or_else(crate::scd::default_game_dir);
            let r = check_mod(&dir, &game_dir, None)?;
            for n in &r.notes {
                println!("{n}");
            }
            for w in &r.warnings {
                println!("warning: {w}");
            }
            for e in &r.errors {
                println!("error: {e}");
            }
            println!("faction check: {} error(s), {} warning(s)", r.errors.len(), r.warnings.len());
            if !r.errors.is_empty() {
                // The report says everything; skip the global usage text an Err would print.
                std::process::exit(1);
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// `farust asset placeholder ID --out SRC_DIR --shape S [--tier N] [--color #RRGGBB]` and
/// `farust asset placeholder-voice KEY --package DIR`.
pub fn cmd_placeholder(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust asset placeholder ID --out SRC_DIR --shape commander|engineer|tank|artillery|antiair|scout|factory|extractor|generator|turret|radar [--tier 1-3] [--color #RRGGBB]\n\
                         \x20      farust asset placeholder-voice FACTION_KEY --package DIR";
    let target = args.get(3).filter(|a| !a.starts_with("--")).ok_or(USAGE)?;
    if args.get(2).map(String::as_str) == Some("placeholder-voice") {
        let pkg = PathBuf::from(flag(args, "--package").ok_or(USAGE)?);
        let set = placeholder_voice_set(target);
        for (rel, bytes) in &set {
            write_rel(&pkg, rel, bytes)?;
        }
        println!("wrote {} original placeholder cues under {}/factions/{target}/audio/", set.len(), pkg.display());
        return Ok(());
    }
    let out = PathBuf::from(flag(args, "--out").ok_or(USAGE)?);
    let shape = Shape::parse(flag(args, "--shape").ok_or(USAGE)?)?;
    let tier: u8 = flag(args, "--tier").map(|t| t.parse().map_err(|_| "bad --tier")).transpose()?.unwrap_or(1);
    let color = match flag(args, "--color") {
        Some(c) => parse_hex_rgb(c).ok_or("--color must be #RRGGBB")?,
        None => [0x4C, 0x9E, 0xB8],
    };
    for p in write_placeholder_sources(&out, target, shape, tier, color)? {
        println!("wrote {}", p.display());
    }
    println!(
        "next: farust asset import {} --package DIR --id {target} --faction {} --class {} --name \"...\"",
        out.display(),
        target.split('_').next().unwrap_or(target),
        shape.class().label()
    );
    Ok(())
}

#[cfg(test)]
#[path = "faction_kit_tests.rs"]
mod tests;
