//! Phase 191: per-faction construction looks of the content factions.
//!
//! A faction definition selects a [`ConstructionStyle`]; every structure of that faction (and
//! every unit leaving its factories) then builds up its own way, without per-unit authoring:
//!
//! * **Sprout** (Bloom): a ring of roots grips the ground first, a narrow stalk rises from the
//!   centre and widens, the outer plates stay folded in (a closed bud) and open at the end.
//!   Sap-lime growth front, teal veins. Builders graft with two twisting sap tendrils.
//! * **Scrap** (Rustborn): a see-through girder cage of the whole shape goes up first, then
//!   plates are welded on patch by patch, each fresh patch glowing furnace-hot at its seams.
//!   Builders throw a jagged welding arc with a falling spark shower.
//! * **Facet** (Lattice): a violet lattice wireframe of the whole shape appears at once, then
//!   solid crystal fills it from the core outward in discrete faceted shells, the newest shell
//!   core-white. Builders spin a cone of thin light threads.
//!
//! The FA factions keep FA's per-family look (`viewer.rs`): the shader patch only adds a branch
//! for the content codes 4..6, and FA ghosts keep `extra.x = 0`, so FA-only frames are
//! unchanged. Display only: nothing here is read by the simulation.

pub use crate::faction::ConstructionStyle;

/// The construction style of a unit built (or building) for `army`: FA-style ids always keep
/// FA's look; content ids take their army's faction definition's style.
pub fn style_for(world: &crate::skirmish::Skirmish, army: crate::skirmish::ArmyId, type_id: &str) -> ConstructionStyle {
    if !enabled() || crate::strategic_icons::is_fa_style_id(type_id) {
        return ConstructionStyle::Fa;
    }
    world.faction(army).and_then(|f| f.def.as_ref()).map_or(ConstructionStyle::Fa, |d| d.construction_style)
}

/// `FARUST_CONSTRUCTION_STYLES=0` turns the content styles off (every unit builds up in FA's
/// look again, content units in UEF's): the A/B switch for evidence and frame-time measurement.
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_CONSTRUCTION_STYLES").map_or(true, |v| v.trim() != "0"))
}

/// WGSL of the content construction looks. `construction_look` returns the shaded colour and
/// `w < 0` for a fragment that is not built yet.
const CONSTRUCTION_WGSL: &str = r#"
// Phase 191: content-faction construction looks (Sprout / Scrap / Facet).
fn cs_hash3(p: vec3<f32>) -> f32 {
    return fract(sin(dot(p, vec3<f32>(12.9898, 78.233, 37.719))) * 43758.5453);
}

fn cs_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

fn construction_look(code: f32, p: f32, h: f32, hw: f32, ly: f32, lxz: vec2<f32>, lit_in: vec3<f32>, team: vec3<f32>, t: f32) -> vec4<f32> {
    let yn = clamp(ly / h, 0.0, 1.2);
    let r = length(lxz) / hw;
    let ang = atan2(lxz.y, lxz.x);
    let lum = cs_luma(lit_in);
    var lit = lit_in;
    if (code < 4.5) {
        // Sprout: roots, then the stalk from the centre, the outer plates last.
        let reach = smoothstep(0.0, 0.30, p) * 1.45;
        let strands = abs(fract(ang * 1.4324 + 0.35 * sin(r * 7.0)) - 0.5);
        let root_band = 0.10 + 0.04 * smoothstep(0.3, 0.6, p);
        let in_roots = yn < root_band && r < reach && (strands < 0.16 + 0.34 * smoothstep(0.25, 0.55, p));
        let g = yn * 0.85 + max(r - 0.18, 0.0) * 0.95;
        let thr = smoothstep(0.08, 0.96, p) * 1.85 - 0.05;
        let in_stalk = g < thr;
        if (!(in_roots || in_stalk)) {
            return vec4<f32>(0.0, 0.0, 0.0, -1.0);
        }
        let front = select(1.0, 1.0 - smoothstep(0.0, 0.05, thr - g), in_stalk);
        let root_glow = select(0.0, 1.0 - smoothstep(0.0, 0.08, root_band - yn), in_roots && !in_stalk);
        let vein = smoothstep(0.86, 1.0, 1.0 - abs(fract(ang * 0.9549 + yn * 1.7 - 0.12 * t) - 0.5) * 2.0);
        let pulse = 0.55 + 0.45 * sin(t * 2.4 - yn * 7.0);
        let bark = vec3<f32>(0.36, 0.29, 0.22) * (0.55 + 1.3 * lum);
        lit = mix(lit, bark + team * 0.06, 0.55);
        lit = mix(lit, vec3<f32>(0.42, 1.0, 0.10), clamp(front * 0.75 + root_glow * 0.6, 0.0, 0.85));
        lit = lit + vec3<f32>(0.20, 0.88, 0.66) * vein * pulse * 0.6;
        return vec4<f32>(lit, 1.0);
    }
    if (code < 5.5) {
        // Scrap: the girder cage first, then welded plates in patches.
        let s = max(0.2 * max(h, hw), 0.15);
        let q = vec3<f32>(lxz.x, ly, lxz.y) / s;
        let fq = abs(fract(q) - vec3<f32>(0.5));
        let gw = 0.40;
        let girder = fq.x > gw || fq.y > gw || fq.z > gw;
        let frame_top = h * min(1.08, 0.12 + 2.3 * p);
        if (ly > frame_top) {
            return vec4<f32>(0.0, 0.0, 0.0, -1.0);
        }
        let cell = floor(q);
        let rnd = cs_hash3(cell);
        let weld = p * 1.55 - 0.55 * clamp(ly / h, 0.0, 1.0) - 0.45 * rnd - 0.10;
        if (!girder && weld < 0.0) {
            return vec4<f32>(0.0, 0.0, 0.0, -1.0);
        }
        if (girder && weld < 0.0) {
            let stripe = step(0.5, fract((q.x + q.y + q.z) * 1.5));
            let steel = mix(vec3<f32>(0.30, 0.33, 0.36), vec3<f32>(0.84, 0.55, 0.14), stripe * 0.75);
            lit = steel * (0.30 + 0.70 * clamp(lum, 0.0, 1.2));
            // Hot top chord where the frame is still going up.
            let top = 1.0 - smoothstep(0.0, 0.06 * h, frame_top - ly);
            lit = lit + vec3<f32>(1.0, 0.45, 0.10) * top * 1.2;
            return vec4<f32>(lit, 1.0);
        }
        // Welded plate: raw steel, hot at the seams while fresh.
        let fresh = 1.0 - smoothstep(0.0, 0.22, weld);
        let seam = select(0.0, 1.0, girder) + smoothstep(0.30, 0.48, max(fq.x, max(fq.y, fq.z)));
        let flicker = 0.7 + 0.3 * sin(t * 37.0 + rnd * 40.0);
        lit = mix(lit, vec3<f32>(0.60, 0.63, 0.65) * (0.3 + 0.7 * clamp(lum, 0.0, 1.2)), 0.35);
        lit = lit + vec3<f32>(1.0, 0.42, 0.08) * fresh * (0.10 + 1.3 * min(seam, 1.0) * flicker);
        return vec4<f32>(lit, 1.0);
    }
    // Facet: a lattice wireframe of the whole shape, crystal from the core out in shells.
    let cd = length(vec3<f32>(lxz.x / hw, (yn - 0.42) * 1.4, lxz.y / hw));
    let cs = max(0.16 * max(h, hw), 0.12);
    let a0 = lxz.x / cs;
    let a1 = dot(lxz, vec2<f32>(0.5, 0.8660254)) / cs;
    let a2 = dot(lxz, vec2<f32>(-0.5, 0.8660254)) / cs;
    let a3 = ly / (cs * 0.85);
    let lw = 0.43;
    let line = abs(fract(a0) - 0.5) > lw || abs(fract(a1) - 0.5) > lw || abs(fract(a2) - 0.5) > lw || abs(fract(a3) - 0.5) > lw;
    let facet = cs_hash3(floor(vec3<f32>(a1, a3, a2)));
    let shells = 8.0;
    let sf = floor(clamp(1.75 * p - 0.05, 0.0, 1.0) * shells) / shells * 1.45 + 0.04;
    let d = cd + 0.22 * facet;
    let wire_on = smoothstep(0.0, 0.10, p);
    let solid = d < sf;
    if (!solid && !line) {
        return vec4<f32>(0.0, 0.0, 0.0, -1.0);
    }
    if (!solid) {
        let shimmer = 0.75 + 0.25 * sin(t * 4.0 + a3 * 2.0);
        return vec4<f32>(vec3<f32>(0.42, 0.24, 1.0) * (0.85 * shimmer * wire_on) + vec3<f32>(0.03, 0.02, 0.08), 1.0);
    }
    let newest = 1.0 - smoothstep(0.0, 1.45 / shells, sf - d);
    let plane = 0.5 + 0.5 * sin(floor(a3) * 1.7 + t * 1.5);
    lit = mix(lit, vec3<f32>(0.55, 0.42, 1.0) * (0.25 + 0.75 * clamp(lum, 0.0, 1.2)), 0.55);
    lit = lit + vec3<f32>(0.93, 0.91, 1.0) * newest * 0.9 + vec3<f32>(0.42, 0.24, 1.0) * (select(0.0, 0.45, line) + 0.08 * plane);
    return vec4<f32>(lit, 1.0);
}

// Sprout: the outer plates are folded in towards the stalk (a closed bud) until the end.
fn construction_bud(lpos: vec3<f32>, extra: vec4<f32>) -> vec3<f32> {
    let h = max(extra.y, 0.25);
    let p = extra.w;
    let yn = clamp(lpos.y / h, 0.0, 1.0);
    let fold = mix(0.30, 1.0, smoothstep(0.62, 0.97, p));
    let k = mix(1.0, fold, smoothstep(0.12, 0.55, yn));
    let bend = 0.07 * h * yn * yn * (1.0 - smoothstep(0.6, 0.97, p));
    return vec3<f32>(lpos.x * k + bend, lpos.y, lpos.z * k);
}
"#;

/// Phase 191: the scene instanced shader with the content construction looks. Applied after
/// the dither and rim variants (`viewer::scene_variant_sources`); the FA build-up branch is
/// kept verbatim behind an `else`, so codes 0..3 shade exactly as before.
pub(crate) fn construction_variant(src: &str) -> String {
    fn once(src: &str, from: &str, to: &str, what: &str) -> String {
        assert_eq!(src.matches(from).count(), 1, "Phase 191 variant: '{what}' must occur exactly once");
        src.replacen(from, to, 1)
    }
    let s = once(
        src,
        "    @location(6) local_y: f32,\n",
        "    @location(6) local_y: f32,\n    @location(8) local_xz: vec2<f32>,\n",
        "VsOut local_y",
    );
    let s = once(
        &s,
        "    let p = vec4<f32>(lpos, 1.0);\n",
        "    let lxz0 = lpos.xz;\n    if (in.extra.z < -4.5 && in.extra.z > -5.5 && in.extra.w > 0.01 && in.extra.w < 0.99) {\n        lpos = construction_bud(lpos, in.extra);\n    }\n    let p = vec4<f32>(lpos, 1.0);\n",
        "vs lpos",
    );
    let s =
        once(&s, "    out.local_y = lpos.y;\n", "    out.local_y = lpos.y;\n    out.local_xz = lxz0;\n", "vs local_y");
    let s = once(&s, "@vertex\nfn vs_main(", &format!("{CONSTRUCTION_WGSL}\n@vertex\nfn vs_main("), "vs_main");
    once(
        &s,
        "    if (in.extra.w > 0.01 && in.extra.w < 0.99) {\n        // Construction build-up:",
        "    if (in.extra.w > 0.01 && in.extra.w < 0.99 && in.extra.z < -4.5) {\n        \
         let cl = construction_look(-in.extra.z - 1.0, in.extra.w, max(in.extra.y, 0.25), max(-in.extra.x, 0.25), \
         in.local_y, in.local_xz, lit, in.team_color.rgb, u.eye_pos.w);\n        \
         if (cl.w < 0.0) {\n            discard;\n        }\n        lit = cl.rgb;\n    \
         } else if (in.extra.w > 0.01 && in.extra.w < 0.99) {\n        // Construction build-up:",
        "fs build-up",
    )
}

/// `extra` of a construction ghost: FA styles keep `[0, height, -1 - family, progress]`; the
/// content styles add the template half width (negative, so the skinning test skips it).
pub fn ghost_extra(style: ConstructionStyle, fa_family: f32, height: f32, half_width: f32, progress: f32) -> [f32; 4] {
    match style.shader_code() {
        Some(code) => [-half_width.max(0.25), height, -1.0 - code, progress],
        None => [0.0, height, -1.0 - fa_family, progress],
    }
}

// ---------------------------------------------------------------------------------------------
// Builder effects
// ---------------------------------------------------------------------------------------------

/// One ribbon of a content builder effect: a polyline (drawn as chained 5-point ribbons),
/// width and colours.
#[derive(Debug, Clone, PartialEq)]
pub struct Strand {
    pub pts: Vec<[f32; 3]>,
    pub width: f32,
    pub min_px: f32,
    pub head: [f32; 4],
    pub tail: [f32; 4],
}

/// A particle of a content builder effect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mote {
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub gravity: f32,
    pub size: [f32; 2],
    pub rgba: [[f32; 4]; 2],
    pub life: f32,
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Two unit vectors perpendicular to `d` (and to each other).
fn basis(d: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-5);
    let f = [d[0] / len, d[1] / len, d[2] / len];
    let up = if f[1].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let cross =
        |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let s = cross(f, up);
    let sl = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt().max(1e-5);
    let s = [s[0] / sl, s[1] / sl, s[2] / sl];
    (s, cross(s, f))
}

fn hash(n: u32) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

/// The strands a content builder draws from `src` to `dst` at time `t` (`seed` decorrelates
/// builders). Empty for [`ConstructionStyle::Fa`] (FA beams are drawn instead).
pub fn builder_strands(
    style: ConstructionStyle,
    src: [f32; 3],
    dst: [f32; 3],
    t: f32,
    seed: u32,
    zb: f32,
) -> Vec<Strand> {
    let d = [dst[0] - src[0], dst[1] - src[1], dst[2] - src[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 0.05 {
        return Vec::new();
    }
    let (s, u) = basis(d);
    let off = |p: [f32; 3], a: f32, b: f32| {
        [p[0] + s[0] * a + u[0] * b, p[1] + s[1] * a + u[1] * b, p[2] + s[2] * a + u[2] * b]
    };
    let w = zb.sqrt();
    let ph = hash(seed) * std::f32::consts::TAU;
    match style {
        ConstructionStyle::Fa => Vec::new(),
        ConstructionStyle::Sprout => {
            // Two sap tendrils twisting round each other, sagging slightly, a drip of light
            // travelling down them.
            let amp = (0.09 * len).clamp(0.18, 0.8) * w;
            (0..2)
                .map(|k| {
                    let k0 = ph + k as f32 * std::f32::consts::PI;
                    let pts = (0..=16)
                        .map(|i| {
                            let f = i as f32 / 16.0;
                            let env = (f * std::f32::consts::PI).sin();
                            let a = k0 + f * 14.0 - t * 3.2;
                            let mut p = off(lerp3(src, dst, f), a.cos() * amp * env, a.sin() * amp * env);
                            p[1] -= 0.08 * len * env;
                            p
                        })
                        .collect();
                    Strand {
                        pts,
                        width: 0.13 * w,
                        min_px: 2.0,
                        head: [0.32, 0.86, 0.06, 0.75],
                        tail: [0.08, 0.70, 0.45, 0.70],
                    }
                })
                .collect()
        }
        ConstructionStyle::Scrap => {
            // A jagged welding arc that re-strikes ~12 times a second, with a thin white core.
            let strike = (t * 12.0).floor() as u32;
            let amp = (0.08 * len).clamp(0.12, 0.7) * w;
            let n = 10;
            let pts: Vec<[f32; 3]> = (0..=n)
                .map(|i| {
                    if i == 0 || i == n {
                        return if i == 0 { src } else { dst };
                    }
                    let f = i as f32 / n as f32;
                    let env = (f * std::f32::consts::PI).sin().sqrt();
                    let h1 = hash(seed ^ strike.wrapping_mul(97) ^ (i as u32 * 31)) * 2.0 - 1.0;
                    let h2 = hash(seed.wrapping_add(7) ^ strike.wrapping_mul(131) ^ (i as u32 * 17)) * 2.0 - 1.0;
                    off(lerp3(src, dst, f), h1 * amp * env, h2 * amp * env)
                })
                .collect();
            vec![
                Strand {
                    pts: pts.clone(),
                    width: 0.26 * w,
                    min_px: 3.0,
                    head: [1.0, 0.40, 0.06, 0.75],
                    tail: [1.0, 0.40, 0.06, 0.55],
                },
                Strand {
                    pts,
                    width: 0.07 * w,
                    min_px: 1.4,
                    head: [1.0, 0.90, 0.66, 1.0],
                    tail: [1.0, 0.90, 0.66, 0.95],
                },
            ]
        }
        ConstructionStyle::Facet => {
            // A slowly turning cone of thin straight light threads converging on the target.
            let rad = (0.22 * len).clamp(0.3, 1.6) * w;
            (0..5)
                .map(|k| {
                    let a = ph + k as f32 * std::f32::consts::TAU / 5.0 + t * 1.3;
                    let start = off(dst, a.cos() * rad, a.sin() * rad);
                    let start = lerp3(start, src, 0.35);
                    Strand {
                        pts: vec![start, dst],
                        width: 0.06 * w,
                        min_px: 1.2,
                        head: [0.42, 0.24, 1.0, 0.85],
                        tail: [0.90, 0.86, 1.0, 0.95],
                    }
                })
                .chain(std::iter::once(Strand {
                    pts: vec![src, lerp3(src, dst, 0.35)],
                    width: 0.08 * w,
                    min_px: 1.4,
                    head: [0.90, 0.86, 1.0, 0.85],
                    tail: [0.42, 0.24, 1.0, 0.85],
                }))
                .collect()
        }
    }
}

/// The particles a content builder emits at the build point this frame (`n` = the FA spark
/// budget of the frame). Empty for [`ConstructionStyle::Fa`].
pub fn builder_motes(style: ConstructionStyle, dst: [f32; 3], n: usize, t: f32, seed: u32, zb: f32) -> Vec<Mote> {
    let w = zb.sqrt();
    let base = seed.wrapping_add((t * 60.0) as u32 * 7919);
    let r = |i: usize, k: u32| hash(base ^ (i as u32).wrapping_mul(2654435761) ^ k.wrapping_mul(40503));
    let sgn = |v: f32| v * 2.0 - 1.0;
    (0..n.min(8))
        .map(|i| match style {
            // Sap motes drifting up and spreading (spores).
            ConstructionStyle::Sprout => Mote {
                pos: [dst[0] + sgn(r(i, 1)) * 0.6 * w, dst[1], dst[2] + sgn(r(i, 2)) * 0.6 * w],
                vel: [sgn(r(i, 3)) * 0.5, 0.6 + r(i, 4) * 0.9, sgn(r(i, 5)) * 0.5],
                gravity: -0.15,
                size: [0.14 * w, 0.28 * w],
                rgba: [[0.66, 0.94, 0.35, 0.9], [0.32, 0.88, 0.72, 0.0]],
                life: 1.1,
            },
            // Weld sparks: fast, bright, falling hard.
            ConstructionStyle::Scrap => Mote {
                pos: dst,
                vel: [sgn(r(i, 1)) * 4.5, 1.5 + r(i, 2) * 3.5, sgn(r(i, 3)) * 4.5],
                gravity: -14.0,
                size: [0.10 * w, 0.04 * w],
                rgba: [[1.0, 0.93, 0.76, 1.0], [1.0, 0.45, 0.10, 0.0]],
                life: 0.55,
            },
            // Facet glints snapping outward on a lattice direction.
            _ => {
                let a = (r(i, 1) * 6.0).floor() * std::f32::consts::TAU / 6.0;
                Mote {
                    pos: dst,
                    vel: [a.cos() * 1.6, 0.4 + r(i, 2) * 0.6, a.sin() * 1.6],
                    gravity: 0.0,
                    size: [0.16 * w, 0.02 * w],
                    rgba: [[0.93, 0.91, 1.0, 1.0], [0.61, 0.48, 1.0, 0.0]],
                    life: 0.45,
                }
            }
        })
        .filter(|_| style != ConstructionStyle::Fa)
        .collect()
}

/// `farust construction snapshot [GAME_DIR] [--out DIR] [--factions a,b,..] [--progress 10,40,..]
/// [--map M] [--size WxH] [--distance M] [--structure factory|generator|radar] [--content DIR] [--crop F] [--frames]`: per faction,
/// the commander building one structure, rendered at each progress step and composed side by
/// side into `construction_<faction>.png` (single frames kept as `construction_<faction>_<p>.png`
/// only with `--frames`).
pub fn cmd(args: &[String]) -> Result<(), String> {
    use crate::sim::{SCALE, TICK_HZ};
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if args.get(2).map(String::as_str) != Some("snapshot") {
        return Err("usage: farust construction snapshot [GAME_DIR] [--out DIR] [--factions a,b] [--progress 10,40,70,100] \
                    [--map M] [--size WxH] [--distance M] [--structure factory|generator|radar] [--content DIR] [--crop F] [--frames]"
            .into());
    }
    let game_dir = (3..args.len())
        .find(|&i| !args[i].starts_with("--") && !args[i - 1].starts_with("--"))
        .map(|i| std::path::PathBuf::from(&args[i]))
        .unwrap_or_else(crate::scd::default_game_dir);
    let out = std::path::PathBuf::from(flag("--out").unwrap_or_else(|| "docs/art/phase191".into()));
    let map_id = flag("--map").unwrap_or_else(|| "SCMP_009".into());
    let size = flag("--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((960, 720));
    let distance = flag("--distance").and_then(|d| d.parse::<f32>().ok());
    let factions: Vec<String> = flag("--factions")
        .unwrap_or_else(|| "bloom,rustborn,lattice".into())
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let steps: Vec<u32> = flag("--progress")
        .unwrap_or_else(|| "10,40,70,100".into())
        .split(',')
        .map(|v| v.trim().parse::<u32>().map_err(|_| format!("bad progress {v}")))
        .collect::<Result<_, _>>()?;
    let structure = flag("--structure").unwrap_or_else(|| "factory".into());
    let keep_frames = args.iter().any(|a| a == "--frames");
    let crop = flag("--crop").and_then(|c| c.parse::<f32>().ok()).unwrap_or(0.6).clamp(0.1, 1.0);
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    // The bundled package (or `--content DIR`) only: not the settings' active mods, so the
    // evidence shows this checkout's content.
    let content = flag("--content")
        .map(std::path::PathBuf::from)
        .or_else(crate::faction::default_content_dir)
        .ok_or("no content package found")?;
    let mods = vec![crate::mods::Mod::load_dir(&content)?];
    let cat = crate::skirmish::Catalog::load_with_mods(&game_dir, &mods)?;
    let map = crate::skirmish::MapContext::load(&game_dir, &map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &cat);
    for key in &factions {
        let fi = cat.faction_index(key).ok_or_else(|| format!("no faction {key}"))?;
        let mut frames = Vec::new();
        for &pct in &steps {
            let mut w = crate::skirmish::Skirmish::on_map(cat.clone(), &map, &[(0, fi), (1, fi)], 7)?;
            let f = w.faction(0).cloned().ok_or("faction")?;
            // The requested structure, else the first real structure of the faction (Rustborn's
            // factory is a mobile crawler).
            let wanted = match structure.as_str() {
                "generator" => vec![f.generator.clone()],
                "radar" => vec![f.radar.clone()],
                _ => vec![f.factory.clone(), f.generator.clone()],
            };
            let target = wanted
                .into_iter()
                .find(|t| w.catalog().get(t).is_some_and(|u| u.role.is_structure()))
                .ok_or_else(|| format!("{key}: no structure to build"))?;
            // Let the commander finish arriving first.
            for _ in 0..3 * TICK_HZ {
                w.step();
            }
            let acu = w.commander_of(0).ok_or("no commander")?;
            let (acu_id, ap) = (acu.id, acu.pos);
            let mut site = None;
            'search: for ring in 0..6i64 {
                for k in 0..8i64 {
                    let a = k as f32 * std::f32::consts::FRAC_PI_4;
                    let r = (8 + ring * 3) as f32;
                    let p = w.snap_build_pos(
                        &target,
                        ap.x + (a.cos() * r * SCALE as f32) as i64,
                        ap.y + (a.sin() * r * SCALE as f32) as i64,
                    );
                    if w.site_is_free(&target, p.0, p.1)
                        && w.apply_command_direct(
                            0,
                            crate::skirmish::Command::Build {
                                builder: acu_id,
                                unit_type: target.clone(),
                                x: p.0,
                                y: p.1,
                                queue: false,
                            },
                        )
                    {
                        site = Some(p);
                        break 'search;
                    }
                }
            }
            let site = site.ok_or_else(|| format!("{key}: the commander cannot place {target}"))?;
            let goal = pct as f32 / 100.0;
            let mut started = false;
            for _ in 0..240 * TICK_HZ {
                let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
                w.bench_set_resources(0, m, e);
                w.step();
                let done = w
                    .units()
                    .filter(|u| u.army == 0)
                    .filter_map(|u| u.build.as_ref())
                    .map(|j| j.progress_permille() as f32 / 1000.0)
                    .fold(-1.0f32, f32::max);
                started |= done >= 0.0;
                if (goal < 1.0 && done >= goal) || (started && done < 0.0) {
                    break;
                }
            }
            // A finished structure: give the frame a moment so the builder settles.
            if goal >= 1.0 {
                for _ in 0..TICK_HZ {
                    w.step();
                }
            }
            let mut s = crate::play::PlaySession::new(w, 0, false, 1);
            s.ais.clear();
            // Nothing selected: the commander's order line would cover the build effect.
            s.selected = Vec::new();
            let aspect = size.0 as f32 / size.1 as f32;
            let mut cam = crate::play::initial_army_camera(&s.world, &map.scmap, 0, aspect);
            let (cx, cz) = ((site.0 + ap.x) as f32 * 0.5 / SCALE as f32, (site.1 + ap.y) as f32 * 0.5 / SCALE as f32);
            cam.target = [cx, crate::play::sample_terrain_y(&map.scmap, cx, cz), cz];
            cam.distance = distance.unwrap_or(24.0);
            cam.min_distance = cam.min_distance.min(8.0).min(cam.distance);
            cam.max_distance = cam.max_distance.max(cam.distance);
            let path = out.join(format!("construction_{key}_{pct:03}.png"));
            crate::play::render_skirmish_snapshot(
                Some(&game_dir),
                &s,
                &map,
                &meshes,
                size.0,
                size.1,
                &path,
                Some(cam),
            )?;
            frames.push(path);
        }
        let strip = out.join(format!("construction_{key}.png"));
        compose_strip(&frames, &steps, &strip, crop)?;
        if !keep_frames {
            for p in &frames {
                let _ = std::fs::remove_file(p);
            }
        }
        let style =
            cat.factions.get(fi).and_then(|f| f.def.as_ref()).map_or(ConstructionStyle::Fa, |d| d.construction_style);
        println!("{} ({key}: construction style {})", strip.display(), style.key());
    }
    Ok(())
}

fn read_rgba(path: &std::path::Path) -> Result<(u32, u32, Vec<u8>), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut r = dec.read_info().map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = vec![0; r.output_buffer_size().ok_or_else(|| format!("{}: image too large", path.display()))?];
    let info = r.next_frame(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
    let (w, h) = (info.width, info.height);
    let px: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf[..(w * h * 4) as usize].to_vec(),
        png::ColorType::Rgb => buf[..(w * h * 3) as usize].chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        c => return Err(format!("{}: unsupported colour type {c:?}", path.display())),
    };
    Ok((w, h, px))
}

/// The frames side by side with a 4 px gap and a progress bar under each: each frame's centre
/// (`crop` of its width and height, clear of the HUD panels).
pub(crate) fn compose_strip(
    frames: &[std::path::PathBuf],
    steps: &[u32],
    out: &std::path::Path,
    crop: f32,
) -> Result<(), String> {
    let imgs = frames
        .iter()
        .map(|p| {
            let (w, h, px) = read_rgba(p)?;
            let (cw, ch) = (((w as f32 * crop) as u32).max(1), ((h as f32 * crop) as u32).max(1));
            let (x0, y0) = ((w - cw) / 2, (h - ch) / 2);
            let mut c = Vec::with_capacity((cw * ch * 4) as usize);
            for y in y0..y0 + ch {
                let s = ((y * w + x0) * 4) as usize;
                c.extend_from_slice(&px[s..s + (cw * 4) as usize]);
            }
            Ok((cw, ch, c))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let (fw, fh) = imgs.first().map(|i| (i.0, i.1)).ok_or("no frames")?;
    let (gap, bar) = (4u32, 10u32);
    let w = fw * imgs.len() as u32 + gap * (imgs.len() as u32).saturating_sub(1);
    let h = fh + bar;
    let mut px = vec![0u8; (w * h * 4) as usize];
    for p in px.chunks_mut(4) {
        p.copy_from_slice(&[18, 18, 22, 255]);
    }
    for (k, (iw, ih, ip)) in imgs.iter().enumerate() {
        let x0 = k as u32 * (fw + gap);
        for y in 0..(*ih).min(fh) {
            for x in 0..(*iw).min(fw) {
                let s = ((y * iw + x) * 4) as usize;
                let d = ((y * w + x0 + x) * 4) as usize;
                px[d..d + 4].copy_from_slice(&ip[s..s + 4]);
            }
        }
        let filled = (fw as f32 * steps.get(k).copied().unwrap_or(0).min(100) as f32 / 100.0) as u32;
        for y in fh + 2..h - 2 {
            for x in 0..fw {
                let d = ((y * w + x0 + x) * 4) as usize;
                let c = if x < filled { [210, 210, 120, 255] } else { [60, 60, 66, 255] };
                px[d..d + 4].copy_from_slice(&c);
            }
        }
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| format!("png header: {e}"))?;
    wr.write_image_data(&px).map_err(|e| format!("png write: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn construction_variant_keeps_the_fa_branch_and_validates() {
        for on in [false, true] {
            let (_, i, _) = crate::viewer::shadow_variant_sources(on);
            let base = crate::content_look::rim_variant(&crate::mesh_lod::dither_variant(&i));
            let s = construction_variant(&base);
            // The FA build-up code is untouched (only the opening condition gains an `else`).
            let fa = base.find("        // Construction build-up:").unwrap();
            let fa_end = base[fa..].find("    let dist = length").unwrap() + fa;
            assert!(s.contains(&base[fa..fa_end]));
            assert!(s.contains("} else if (in.extra.w > 0.01 && in.extra.w < 0.99) {"));
            // VsOut gains location 8 (7 is the dither fade), the FS branch reads it.
            assert!(s.contains("@location(8) local_xz: vec2<f32>,"));
            assert!(s.contains("out.local_xz = lxz0;"));
            assert!(s.find("fn construction_look(").unwrap() < s.find("fn vs_main(").unwrap());
            // The water reflection variant still applies on top.
            assert!(crate::water::reflection_variant(&s, 3).contains("construction_look"));
        }
    }

    #[test]
    fn fa_ghosts_keep_their_extra() {
        assert_eq!(ghost_extra(ConstructionStyle::Fa, 2.0, 3.0, 4.0, 0.5), [0.0, 3.0, -3.0, 0.5]);
        assert_eq!(ghost_extra(ConstructionStyle::Sprout, 2.0, 3.0, 4.0, 0.5), [-4.0, 3.0, -5.0, 0.5]);
        assert_eq!(ghost_extra(ConstructionStyle::Scrap, 0.0, 3.0, 0.1, 0.5), [-0.25, 3.0, -6.0, 0.5]);
        assert_eq!(ghost_extra(ConstructionStyle::Facet, 0.0, 3.0, 1.0, 0.5)[2], -7.0);
    }

    #[test]
    fn builder_effects_differ_per_style_and_fa_draws_none() {
        let (a, b) = ([0.0, 1.0, 0.0], [6.0, 0.5, 2.0]);
        assert!(builder_strands(ConstructionStyle::Fa, a, b, 1.0, 3, 1.0).is_empty());
        assert!(builder_motes(ConstructionStyle::Fa, b, 6, 1.0, 3, 1.0).is_empty());
        let sp = builder_strands(ConstructionStyle::Sprout, a, b, 1.0, 3, 1.0);
        let sc = builder_strands(ConstructionStyle::Scrap, a, b, 1.0, 3, 1.0);
        let fc = builder_strands(ConstructionStyle::Facet, a, b, 1.0, 3, 1.0);
        assert_eq!((sp.len(), sc.len(), fc.len()), (2, 2, 6));
        // Every strand reaches the build point (the facet threads converge on it).
        for st in sp.iter().chain(&sc).chain(&fc[..5]) {
            let e = *st.pts.last().unwrap();
            assert!((e[0] - b[0]).abs() + (e[1] - b[1]).abs() + (e[2] - b[2]).abs() < 1e-3, "{st:?}");
        }
        // The arc re-strikes: a different frame gives a different jag.
        let sc2 = builder_strands(ConstructionStyle::Scrap, a, b, 1.2, 3, 1.0);
        assert_ne!(sc[0].pts[3], sc2[0].pts[3]);
        for st in [ConstructionStyle::Sprout, ConstructionStyle::Scrap, ConstructionStyle::Facet] {
            assert_eq!(builder_motes(st, b, 6, 1.0, 3, 1.0).len(), 6);
        }
    }

    #[test]
    fn bundled_factions_select_their_styles_and_fa_ids_keep_fa() {
        let defs = crate::faction::registry(&crate::faction::mods_with_content(None)).unwrap();
        let style = |k: &str| defs.iter().find(|d| d.key == k).map(|d| d.construction_style);
        assert_eq!(style("bloom"), Some(ConstructionStyle::Sprout));
        assert_eq!(style("rustborn"), Some(ConstructionStyle::Scrap));
        assert_eq!(style("lattice"), Some(ConstructionStyle::Facet));
        for k in ["uef", "aeon", "cybran", "seraphim"] {
            assert_eq!(style(k), Some(ConstructionStyle::Fa), "{k}");
        }
        assert_eq!(ConstructionStyle::parse("SPROUT"), Some(ConstructionStyle::Sprout));
        assert_eq!(ConstructionStyle::parse("nano"), None);
    }
}
