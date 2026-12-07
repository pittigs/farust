//! Phase 153: FA's shoreline waves — the `.scmap` wave generators
//! ([`crate::scmap::ScMapWaveGenerator`]) drawn as flat foam sprites rolling in on the water.
//!
//! Every stock map with a coast carries hundreds to tens of thousands of generators along its
//! shoreline. Each one spawns a sprite every `period` ticks; the sprite drifts by `velocity`
//! per tick, plays `frame_count` frames of its texture strip at `frame_rate` frames per tick,
//! and fades in and out through the generator's ramp texture (`u` = age / lifetime). The
//! `first`/`second` pairs are ranges a sprite draws its value from.
//!
//! Render only and stateless: a sprite's every property is a pure function of (generator,
//! spawn cycle, render clock) via a fixed hash ([`hash01`]), so nothing is stored per sprite
//! and nothing is read from or written to the sim. A coarse grid finds the generators near
//! the camera; a per-quality cap bounds the sprite count, nearest first ([`ShoreWaves::emit`]).
//!
//! Sizes: FA's world size of a generator's `Scale` is not documented. Read like FA's particle
//! `Size` (the full width in world units), `Scale` 0.4–2.6 against a generator spacing of
//! 1–1.5 m gives a broken line of foam along the shore that a few sprites per generator keep
//! closed; larger factors pile dozens of sprites into opaque white clouds. This reading is an
//! estimate awaiting the owner's FA reference shots ([`HALF_WIDTH_PER_SCALE`]).

use crate::scene::GpuVertex;
use crate::scmap::ScMapWaveGenerator;

/// Half width (along the crest) of a sprite per unit of the generator's `Scale`, in metres.
pub const HALF_WIDTH_PER_SCALE: f32 = 0.5;
/// Most spawn cycles of one generator alive at once (lifetime / period is up to ~20 on
/// stock maps; the oldest are faded out by the ramp anyway).
pub const MAX_CYCLES: i64 = 8;
/// Grid cell size (m) of the generator lookup.
const CELL: f32 = 32.0;
/// Sprites fade out between these camera distances (m) and are not emitted beyond.
pub const FADE_START: f32 = 260.0;
pub const FADE_END: f32 = 460.0;
/// Sprite budget per water quality (`low`, `high`), scaled by the low-end effect scale.
pub const BUDGET: [usize; 2] = [3_000, 12_000];

#[derive(Debug, Clone, Copy, PartialEq)]
struct Gen {
    pos: [f32; 3],
    /// Unit vectors (x, z) along the crest (`Rotation`) and the travel direction.
    crest: [f32; 2],
    travel: [f32; 2],
    vel: [f32; 2],
    life: [f32; 2],
    period: f32,
    phase: f32,
    scale: [f32; 2],
    frames: u32,
    strips: u32,
    frame_rate: [f32; 2],
    tex: u32,
    ramp: u32,
}

/// One sprite this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveSprite {
    pub centre: [f32; 3],
    /// Half extent vectors (x, z) along the crest and along the travel direction.
    pub half_u: [f32; 2],
    pub half_v: [f32; 2],
    /// Atlas rectangle `(u0, v0, u1, v1)` of the current frame.
    pub uv: [f32; 4],
    pub tex: u32,
    pub ramp: u32,
    /// Age / lifetime (the ramp coordinate).
    pub ramp_u: f32,
    /// Distance fade (1 near, 0 at [`FADE_END`]).
    pub fade: f32,
}

/// A map's wave generators, ready to emit sprites.
#[derive(Debug, Clone, Default)]
pub struct ShoreWaves {
    gens: Vec<Gen>,
    /// Distinct texture / ramp paths (index = sprite `tex` / `ramp`).
    pub textures: Vec<String>,
    pub ramps: Vec<String>,
    /// Height / width of each texture (1 until [`Self::set_texture_size`]).
    tex_hw: Vec<f32>,
    grid_w: usize,
    grid_h: usize,
    cells: Vec<Vec<u32>>,
    pub water_y: f32,
}

/// Deterministic hash of (generator, cycle, salt) to `0..1`.
pub fn hash01(g: u32, n: i64, salt: u32) -> f32 {
    let mut x = u64::from(g).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (n as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= u64::from(salt).wrapping_mul(0x1656_67B1_9E37_79F9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 40) as f32 / (1u64 << 24) as f32
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn finite_or(v: f32, d: f32) -> f32 {
    if v.is_finite() { v } else { d }
}

fn norm_path(p: &str) -> String {
    p.trim().trim_start_matches('/').replace('\\', "/").to_ascii_lowercase()
}

impl ShoreWaves {
    /// Builds the generator set of a map of `map_size` (world units) whose water lies at
    /// `water_y`. Degenerate generators (no texture, non-positive period / lifetime) are dropped.
    pub fn new(gens: &[ScMapWaveGenerator], map_size: [f32; 2], water_y: f32) -> Self {
        let mut out = Self {
            grid_w: ((map_size[0].max(1.0) / CELL).ceil() as usize).max(1),
            grid_h: ((map_size[1].max(1.0) / CELL).ceil() as usize).max(1),
            water_y,
            ..Self::default()
        };
        out.cells = vec![Vec::new(); out.grid_w * out.grid_h];
        let index_of = |list: &mut Vec<String>, p: &str| -> u32 {
            let p = norm_path(p);
            match list.iter().position(|q| *q == p) {
                Some(i) => i as u32,
                None => {
                    list.push(p);
                    (list.len() - 1) as u32
                }
            }
        };
        for g in gens {
            if g.texture.trim().is_empty() || !g.position.iter().all(|v| v.is_finite()) {
                continue;
            }
            let p0 = finite_or(g.period[0], 0.0).max(0.0);
            let p1 = finite_or(g.period[1], p0).max(p0);
            let l0 = finite_or(g.lifetime[0], 0.0).max(0.0);
            let l1 = finite_or(g.lifetime[1], l0).max(l0);
            if l1 < 1.0 || p1 < 0.5 {
                continue;
            }
            let id = out.gens.len() as u32;
            let period = lerp(p0, p1, hash01(id, -1, 1)).max(0.5);
            let r = finite_or(g.rotation, 0.0);
            let wg = Gen {
                pos: g.position,
                crest: [r.cos(), r.sin()],
                travel: [r.sin(), -r.cos()],
                vel: [finite_or(g.velocity[0], 0.0), finite_or(g.velocity[2], 0.0)],
                life: [l0, l1],
                period,
                phase: hash01(id, -1, 2) * period,
                scale: [finite_or(g.scale[0], 1.0).max(0.05), finite_or(g.scale[1], 1.0).max(0.05)],
                frames: (finite_or(g.frame_count, 1.0).round() as i64).clamp(1, 64) as u32,
                strips: (finite_or(g.strip_count, 1.0).round() as i64).clamp(1, 8) as u32,
                frame_rate: [finite_or(g.frame_rate[0], 0.0).max(0.0), finite_or(g.frame_rate[1], 0.0).max(0.0)],
                tex: index_of(&mut out.textures, &g.texture),
                ramp: index_of(&mut out.ramps, &g.ramp),
            };
            let (cx, cz) = out.cell_of(wg.pos[0], wg.pos[2]);
            out.cells[cz * out.grid_w + cx].push(id);
            out.gens.push(wg);
        }
        out
    }

    /// Records the decoded size of texture `tex` (frame aspect of its sprites).
    pub fn set_texture_size(&mut self, tex: usize, width: u32, height: u32) {
        if self.tex_hw.len() < self.textures.len() {
            self.tex_hw.resize(self.textures.len(), 1.0);
        }
        if let Some(v) = self.tex_hw.get_mut(tex)
            && width > 0
        {
            *v = height as f32 / width as f32;
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.gens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.gens.is_empty()
    }

    fn cell_of(&self, x: f32, z: f32) -> (usize, usize) {
        let cx = ((x / CELL).floor().max(0.0) as usize).min(self.grid_w - 1);
        let cz = ((z / CELL).floor().max(0.0) as usize).min(self.grid_h - 1);
        (cx, cz)
    }

    /// The sprite of generator `id` from spawn cycle `n` at `t` ticks, if alive.
    fn sprite(&self, id: u32, n: i64, t: f64) -> Option<WaveSprite> {
        let g = &self.gens[id as usize];
        let born = f64::from(g.phase) + n as f64 * f64::from(g.period);
        let age = (t - born) as f32;
        let life = lerp(g.life[0], g.life[1], hash01(id, n, 3)).max(1.0);
        if !(0.0..life).contains(&age) {
            return None;
        }
        let scale = lerp(g.scale[0], g.scale[1], hash01(id, n, 4));
        let rate = lerp(g.frame_rate[0], g.frame_rate[1], hash01(id, n, 5));
        let frame = if g.frames > 1 { ((age * rate).floor() as u32) % g.frames } else { 0 };
        let strip = ((hash01(id, n, 6) * g.strips as f32) as u32).min(g.strips - 1);
        let (fw, fh) = (1.0 / g.frames as f32, 1.0 / g.strips as f32);
        let uv = [frame as f32 * fw, strip as f32 * fh, (frame + 1) as f32 * fw, (strip + 1) as f32 * fh];
        // Frame aspect (height / width) in texels: (texture h / strips) / (texture w / frames).
        let tex_hw = self.tex_hw.get(g.tex as usize).copied().unwrap_or(1.0);
        let aspect = (g.frames as f32 / g.strips as f32 * tex_hw).clamp(0.25, 4.0);
        let hw = scale * HALF_WIDTH_PER_SCALE;
        let hv = hw * aspect;
        Some(WaveSprite {
            centre: [g.pos[0] + g.vel[0] * age, self.water_y + 0.04, g.pos[2] + g.vel[1] * age],
            half_u: [g.crest[0] * hw, g.crest[1] * hw],
            half_v: [g.travel[0] * hv, g.travel[1] * hv],
            uv,
            tex: g.tex,
            ramp: g.ramp,
            ramp_u: (age / life).clamp(0.0, 1.0),
            fade: 1.0,
        })
    }

    /// Sprites alive at `t_ticks` around `focus` (x, z), nearest generators first, at most
    /// `cap`. `cam_dist` is the camera's distance to its target: nothing beyond [`FADE_END`].
    pub fn emit(&self, t_ticks: f64, focus: [f32; 2], cam_dist: f32, cap: usize, out: &mut Vec<WaveSprite>) {
        out.clear();
        if self.gens.is_empty() || cap == 0 || cam_dist >= FADE_END {
            return;
        }
        let fade = 1.0 - ((cam_dist - FADE_START) / (FADE_END - FADE_START)).clamp(0.0, 1.0);
        let radius = (cam_dist * 1.6).clamp(48.0, 520.0);
        let (cx, cz) = self.cell_of(focus[0], focus[1]);
        let rings = (radius / CELL).ceil() as i64;
        'rings: for ring in 0..=rings {
            for dz in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dz.abs() != ring {
                        continue;
                    }
                    let (x, z) = (cx as i64 + dx, cz as i64 + dz);
                    if x < 0 || z < 0 || x >= self.grid_w as i64 || z >= self.grid_h as i64 {
                        continue;
                    }
                    for &id in &self.cells[z as usize * self.grid_w + x as usize] {
                        let g = &self.gens[id as usize];
                        let since = t_ticks - f64::from(g.phase);
                        let n_hi = (since / f64::from(g.period)).floor() as i64;
                        let n_lo = (((since - f64::from(g.life[1])) / f64::from(g.period)).floor() as i64 + 1)
                            .max(n_hi - MAX_CYCLES + 1);
                        for n in n_lo..=n_hi {
                            if let Some(mut s) = self.sprite(id, n, t_ticks) {
                                s.fade = fade;
                                out.push(s);
                                if out.len() >= cap {
                                    break 'rings;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Quads for `sprites`: `uv` = atlas uv, `color` = (ramp u, ramp layer, texture layer, fade),
/// `normal.x` = the local v coordinate (0 at the front edge) for the shader's edge softening.
pub fn geometry(sprites: &[WaveSprite]) -> (Vec<GpuVertex>, Vec<u32>) {
    let mut v = Vec::with_capacity(sprites.len() * 4);
    let mut i = Vec::with_capacity(sprites.len() * 6);
    for s in sprites {
        let base = v.len() as u32;
        // Corners (u, v) in -1..1; v = -1 is the leading edge (texture top).
        for (cu, cv) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let x = s.centre[0] + s.half_u[0] * cu - s.half_v[0] * cv;
            let z = s.centre[2] + s.half_u[1] * cu - s.half_v[1] * cv;
            let tu = if cu < 0.0 { s.uv[0] } else { s.uv[2] };
            let tv = if cv < 0.0 { s.uv[1] } else { s.uv[3] };
            v.push(GpuVertex {
                position: [x, s.centre[1], z],
                normal: [cv * 0.5 + 0.5, 1.0, 0.0],
                uv: [tu, tv],
                color: [s.ramp_u, s.ramp as f32, s.tex as f32, s.fade],
            });
        }
        i.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (v, i)
}

/// Shore-wave shader: alpha-blended over the water like the wakes, lit by the same light.
pub(crate) const SHORE_WAVE_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    shadow_view_proj: mat4x4<f32>,
    eye_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    ambient_color: vec4<f32>,
    fog_color: vec4<f32>,
    fog_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var t_tex: texture_2d_array<f32>;
@group(0) @binding(2) var t_ramp: texture_2d_array<f32>;
@group(0) @binding(3) var s_clamp: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let tex = textureSample(t_tex, s_clamp, in.uv, i32(in.color.z + 0.5));
    let ramp = textureSample(t_ramp, s_clamp, vec2<f32>(clamp(in.color.x, 0.0, 1.0), 0.5), i32(in.color.y + 0.5));
    let a = clamp(tex.a * ramp.a * in.color.w, 0.0, 1.0);
    let l = normalize(u.sun_dir.xyz);
    let light = u.ambient_color.rgb * 0.55 + vec3<f32>(0.14, 0.16, 0.19) + u.sun_color.rgb * (u.sun_dir.w * 0.5) * max(l.y, 0.0);
    var col = tex.rgb * ramp.rgb * light;
    let dist = length(u.eye_pos.xyz - in.world_pos);
    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    col = mix(col, u.fog_color.rgb, clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35));
    return vec4<f32>(col, a);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn wavegen(x: f32, z: f32) -> ScMapWaveGenerator {
        // Values of the first SCMP_001 generator.
        ScMapWaveGenerator {
            texture: "/env/common/decals/shoreline/wave05_albedo.dds".into(),
            ramp: "/env/common/decals/shoreline/ramp_waves_01.dds".into(),
            position: [x, 17.5, z],
            rotation: -0.95054686,
            velocity: [-0.035482846, 0.0, -0.02534489],
            lifetime: [15.0, 115.0],
            period: [6.0, 14.0],
            scale: [0.45399722, 2.3333652],
            frame_count: 16.0,
            frame_rate: [0.423, 0.517],
            strip_count: 2.0,
        }
    }

    #[test]
    fn hash_is_uniform_and_stable() {
        let mut sum = 0.0;
        for g in 0..2000 {
            let h = hash01(g, 7, 3);
            assert!((0.0..1.0).contains(&h));
            sum += h;
        }
        assert!((sum / 2000.0 - 0.5).abs() < 0.03);
        assert_eq!(hash01(5, -3, 2), hash01(5, -3, 2));
        assert_ne!(hash01(5, -3, 2), hash01(5, -2, 2));
    }

    #[test]
    fn sprites_drift_along_the_generator_velocity_and_follow_the_ramp() {
        let mut w = ShoreWaves::new(&[wavegen(40.5, 695.5)], [1024.0, 1024.0], 17.5);
        w.set_texture_size(0, 1024, 256);
        assert_eq!(w.len(), 1);
        assert_eq!(w.textures, ["env/common/decals/shoreline/wave05_albedo.dds"]);
        let mut a = Vec::new();
        let mut b = Vec::new();
        w.emit(1000.0, [40.0, 690.0], 120.0, 100, &mut a);
        w.emit(1003.0, [40.0, 690.0], 120.0, 100, &mut b);
        assert!(!a.is_empty() && a.len() <= MAX_CYCLES as usize);
        // The same sprite three ticks later moved by 3 × velocity and aged.
        let s0 = a.iter().find(|s| s.ramp_u < 0.5).expect("a young sprite");
        let s1 = b
            .iter()
            .find(|s| (s.half_u[0] - s0.half_u[0]).abs() < 1e-6 && s.ramp_u > s0.ramp_u)
            .expect("same sprite later");
        assert!((s1.centre[0] - s0.centre[0] - 3.0 * -0.035482846).abs() < 1e-3);
        assert!((s1.centre[2] - s0.centre[2] - 3.0 * -0.02534489).abs() < 1e-3);
        // The crest is perpendicular to the travel direction (rotation = travel + 90°).
        let travel = [-0.035482846f32, -0.02534489];
        let dot = s0.half_u[0] * travel[0] + s0.half_u[1] * travel[1];
        assert!(dot.abs() < 1e-3, "crest ⟂ travel");
        let along = s0.half_v[0] * travel[0] + s0.half_v[1] * travel[1];
        assert!(along > 0.0, "v points along the travel direction");
        // Frames of the 16 × 2 atlas: 64 × 128 texels, so the sprite is twice as long as wide.
        assert!((s0.uv[2] - s0.uv[0] - 1.0 / 16.0).abs() < 1e-6 && (s0.uv[3] - s0.uv[1] - 0.5).abs() < 1e-6);
        let (hu, hv) = (s0.half_u[0].hypot(s0.half_u[1]), s0.half_v[0].hypot(s0.half_v[1]));
        assert!((hv / hu - 2.0).abs() < 1e-3, "{hu} {hv}");
        // Same clock → same sprites (stateless).
        let mut c = Vec::new();
        w.emit(1000.0, [40.0, 690.0], 120.0, 100, &mut c);
        assert_eq!(a, c);
    }

    #[test]
    fn emission_is_capped_nearest_first_and_fades_with_zoom() {
        let gens: Vec<_> =
            (0..400).map(|i| wavegen(10.0 + (i % 20) as f32 * 20.0, 10.0 + (i / 20) as f32 * 20.0)).collect();
        let w = ShoreWaves::new(&gens, [512.0, 512.0], 17.5);
        let mut out = Vec::new();
        w.emit(5000.0, [200.0, 200.0], 100.0, 50, &mut out);
        assert_eq!(out.len(), 50);
        let far = out.iter().map(|s| (s.centre[0] - 200.0).hypot(s.centre[2] - 200.0)).fold(0.0f32, f32::max);
        assert!(far < 80.0, "the cap keeps the nearest generators ({far} m)");
        assert!(out.iter().all(|s| s.fade == 1.0));
        w.emit(5000.0, [200.0, 200.0], (FADE_START + FADE_END) * 0.5, 10_000, &mut out);
        assert!(!out.is_empty() && out.iter().all(|s| (s.fade - 0.5).abs() < 1e-3));
        w.emit(5000.0, [200.0, 200.0], FADE_END, 10_000, &mut out);
        assert!(out.is_empty(), "nothing at strategic zoom");
        w.emit(5000.0, [200.0, 200.0], 100.0, 0, &mut out);
        assert!(out.is_empty(), "budget 0 = off");
    }

    #[test]
    fn geometry_is_one_quad_per_sprite_on_the_water() {
        let w = ShoreWaves::new(&[wavegen(40.5, 695.5)], [1024.0, 1024.0], 17.5);
        let mut s = Vec::new();
        w.emit(777.0, [40.0, 690.0], 100.0, 100, &mut s);
        let (v, i) = geometry(&s);
        assert_eq!(v.len(), s.len() * 4);
        assert_eq!(i.len(), s.len() * 6);
        assert!(v.iter().all(|v| (v.position[1] - 17.54).abs() < 1e-4));
    }

    /// Degenerate generators are dropped instead of spawning NaN or endless sprites.
    #[test]
    fn degenerate_generators_are_skipped() {
        let mut g = wavegen(1.0, 1.0);
        g.lifetime = [0.0, 0.0];
        let mut h = wavegen(2.0, 2.0);
        h.texture.clear();
        let mut k = wavegen(3.0, 3.0);
        k.position[0] = f32::NAN;
        assert!(ShoreWaves::new(&[g, h, k], [64.0, 64.0], 0.0).is_empty());
    }
}
