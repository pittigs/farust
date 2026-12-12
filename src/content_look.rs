//! Phase 188: presentation helpers for the content factions' units (Bloom, Rustborn, Lattice).
//!
//! * **Rim light.** The Phase 184 art standard gave the content units FA's dark value
//!   structure; on the darkest stock grounds (geothermal mud, wet crystalline sand) a few of
//!   them then read too close to the ground. A content unit's instance carries a rim weight in
//!   `GpuUnitInstance::fade[3]` ([`rim_weight`]: [`RIM_STRENGTH`] scaled by how dark the
//!   ground under the unit is, [`GroundLuma`]); the instanced unit shader adds an edge light
//!   for it ([`RIM_WGSL`] via [`rim_variant`]). FA units, props, wrecks and every instance with
//!   `fade[3] == 0` skip the term, so their pixels are unchanged.
//! * **Scrolling treads.** A content rig opts in by skinning its belt to tread bones (`tread_l`,
//!   `tread_r`, any name starting with `tread`; [`is_tread_bone`]). The engine measures each tread's texel density
//!   along U from the mesh ([`tread_bones`]), accumulates the track's travel per unit and writes
//!   the scroll offset (UV units, wrapped at [`TREAD_PERIOD_UV`]) into the otherwise unused
//!   fourth row of that bone's skinning matrix; the vertex shader shifts the UVs of vertices
//!   skinned to it. Authoring rules: `docs/art/PIPELINE.md` §2.3 / §3.4.
//!
//! Presentation only: nothing here reads or writes sim state.

use crate::scm::ScmMesh;

/// The single tunable: rim light strength on the darkest ground. At a fully grazing,
/// sky-facing edge the rim adds this many times the surface's own (linear) albedo, tinted with
/// the sun colour, before tone mapping. `0` turns the rim off.
pub const RIM_STRENGTH: f32 = 6.0;

/// The rim covers surfaces whose `N·V` is below this (seen at more than 60° from head-on):
/// faces turned towards the camera get none, so the unit's overall value stays put.
pub const RIM_CUT: f32 = 0.5;
/// Falloff exponent of the rim inside [`RIM_CUT`]: `(1 − N·V / RIM_CUT)^RIM_POWER`.
pub const RIM_POWER: f32 = 2.0;

/// Ground darkness is `1` at or below this linear lit ground luminance (the terrain shader's
/// output before exposure: wet crystalline sand ≈ 0.047, geothermal mud ≈ 0.03, lava ≈ 0.006) …
pub const GROUND_DARK_Y: f32 = 0.05;
/// … and `0` at or above this one (evergreen dirt ≈ 0.071, tundra ice ≈ 0.081, snow and desert
/// far above): mid-tone and light ground keep the Phase 184 look.
pub const GROUND_MID_Y: f32 = 0.075;
/// Darkness used where no ground data exists (synthetic or flat scenes).
pub const GROUND_DARKNESS_FALLBACK: f32 = 0.5;

/// Tread textures repeat along U every `1/64` of the texture width (8 px on a 512² atlas):
/// the scroll offset wraps there, so a jump back by one period is invisible.
pub const TREAD_PERIOD_UV: f32 = 1.0 / 64.0;

/// Rim weight of a content unit standing on ground of darkness `d` (`0..=1`).
pub fn rim_weight(darkness: f32) -> f32 {
    (RIM_STRENGTH * darkness.clamp(0.0, 1.0)).max(0.0)
}

/// Darkness `0..=1` of a linear lit ground luminance `y` (smoothstep from [`GROUND_MID_Y`] down
/// to [`GROUND_DARK_Y`]).
pub fn darkness_of_y(y: f32) -> f32 {
    let t = ((GROUND_MID_Y - y) / (GROUND_MID_Y - GROUND_DARK_Y)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Rim factor of a surface (the shader's `fres * sky_w`): `N·V` and the normal's up component.
/// Mirrored by [`RIM_WGSL`] and used by the CPU look render of `art-audit --rim`.
pub fn rim_factor(ndotv: f32, n_up: f32) -> f32 {
    let fres = (1.0 - ndotv.clamp(0.0, 1.0) / RIM_CUT).clamp(0.0, 1.0).powf(RIM_POWER);
    fres * (0.35 + 0.65 * n_up).clamp(0.0, 1.0)
}

/// WGSL of the rim term, inserted into the instanced shader's fragment stage just before fog
/// (`lit` is linear light, `base_rgb` the linear albedo after the team colour, `n` / `v` the
/// shading normal and view vector): sky light caught by surfaces seen at a grazing angle,
/// strongest on sky-facing edges (bellies stay dark), proportional to the surface's albedo (dark
/// metal stays dark, so the edge never reads as a drawn outline), tinted with the sun colour.
pub(crate) const RIM_WGSL: &str = r#"    // Phase 188: content-unit rim light (`fade.w` = weight; 0 for FA units, props, wrecks).
    if (in.fade.w > 0.0 && in.flags.z < 0.5) {
        let rim_f = pow(clamp(1.0 - clamp(dot(n, v), 0.0, 1.0) / RIM_CUT, 0.0, 1.0), RIM_POWER) * clamp(0.35 + 0.65 * n.y, 0.0, 1.0);
        let sun_t = u.sun_color.rgb / max(max(u.sun_color.r, max(u.sun_color.g, u.sun_color.b)), 0.001);
        lit = lit + base_rgb * sun_t * (rim_f * in.fade.w);
    }
"#;

/// [`RIM_WGSL`] with the constants filled in.
fn rim_wgsl() -> String {
    RIM_WGSL.replace("RIM_CUT", &format!("{RIM_CUT:?}")).replace("RIM_POWER", &format!("{RIM_POWER:?}"))
}

/// The scene's instanced shader (after the LOD dither variant, which passes `fade` to the
/// fragment stage) with the Phase 188 terms: the tread UV scroll in the vertex stage and the
/// rim light before fog. Instances with `fade.w == 0` and bones with a zero fourth matrix row
/// (every FA palette) compute exactly what they did before.
pub(crate) fn rim_variant(src: &str) -> String {
    fn once(src: &str, from: &str, to: &str, what: &str) -> String {
        assert_eq!(src.matches(from).count(), 1, "Phase 188 variant: '{what}' must occur exactly once");
        src.replacen(from, to, 1)
    }
    let s =
        once(src, "    var lnrm = in.normal;\n", "    var lnrm = in.normal;\n    var uv_scroll = 0.0;\n", "vs lnrm");
    let s = once(
        &s,
        "        lnrm = (bm * vec4<f32>(in.normal, 0.0)).xyz;\n",
        "        lnrm = (bm * vec4<f32>(in.normal, 0.0)).xyz;\n        uv_scroll = bm[0].w;\n",
        "vs skin",
    );
    let s = once(&s, "    out.uv = in.uv;\n", "    out.uv = in.uv - vec2<f32>(uv_scroll, 0.0);\n", "vs uv");
    let fog = "    let dist = length(u.eye_pos.xyz - in.world_pos);\n    let fog_start";
    once(&s, fog, &format!("{}{fog}", rim_wgsl()), "fs fog")
}

// ---------------------------------------------------------------------------------------------
// Ground darkness
// ---------------------------------------------------------------------------------------------

/// Coarse map of the lit ground luminance over a terrain, built once per scene from the splat
/// masks, each stratum's mean albedo and the map light on flat ground.
#[derive(Debug, Clone)]
pub struct GroundLuma {
    w: usize,
    h: usize,
    map_size: [f32; 2],
    /// Linear lit luminance per cell (pre-exposure, the shaders' `lit` units).
    y: Vec<f32>,
}

/// Grid cells per map side.
const GRID: usize = 64;

/// Linear luminance of lit flat ground with gamma albedo `alb` under `l`: the terrain shader's
/// light (FA `ComputeLight` shape, gamma space) on an upward-facing surface, back to linear.
pub fn lit_ground_y(alb: [f32; 3], l: &crate::scmap::ScMapLighting) -> f32 {
    let d = l.sun_direction;
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
    let sun = (d[1] / len).max(0.0);
    let lit: [f32; 3] = std::array::from_fn(|c| {
        let pre = l.sun_color[c] * sun + l.sun_ambience[c];
        (alb[c] * (l.lighting_multiplier * pre + l.shadow_fill_color[c] * (1.0 - pre)).max(0.0)).powf(2.2)
    });
    0.2126 * lit[0] + 0.7152 * lit[1] + 0.0722 * lit[2]
}

/// Darkness of a flat ground of linear colour `rgb` under the default map light (the asset
/// viewer's ground).
pub fn flat_ground_darkness(rgb: [f32; 3]) -> f32 {
    let g = rgb.map(|c| c.max(0.0).powf(1.0 / 2.2));
    darkness_of_y(lit_ground_y(g, &crate::scmap::ScMapLighting::default()))
}

fn mean_rgba(img: &crate::dds_decode::RgbaImage) -> [f32; 4] {
    let n = (img.width as usize * img.height as usize).min(img.pixels.len() / 4);
    if n == 0 {
        return [0.5, 0.5, 0.5, 1.0];
    }
    let mut s = [0.0f64; 4];
    for p in img.pixels.as_chunks::<4>().0.iter().take(n) {
        for (acc, &c) in s.iter_mut().zip(p) {
            *acc += f64::from(c);
        }
    }
    s.map(|v| (v / n as f64 / 255.0) as f32)
}

impl GroundLuma {
    /// From the terrain's splat data (the terrain shader's blend: lower stratum, strata 1..8
    /// over it with FA's `saturate(mask * 2 - 1)` weights, the upper stratum by its alpha).
    pub fn from_splat(sp: &crate::scene::TerrainSplatData) -> Option<Self> {
        if sp.strata_albedo.is_empty() || sp.map_size[0] <= 0.0 || sp.map_size[1] <= 0.0 {
            return None;
        }
        let means: Vec<[f32; 4]> = sp.strata_albedo.iter().map(mean_rgba).collect();
        let active = |k: usize| sp.albedo_active.get(k).is_some_and(|&a| a != 0);
        let base_tech = sp.technique == crate::terrain_audit::TerrainTechnique::Base;
        let px = |img: &crate::dds_decode::RgbaImage, u: f32, v: f32| -> [f32; 4] {
            if img.width == 0 || img.height == 0 || img.pixels.len() < (img.width * img.height * 4) as usize {
                return [0.0; 4];
            }
            let x = ((u * img.width as f32) as usize).min(img.width as usize - 1);
            let y = ((v * img.height as f32) as usize).min(img.height as usize - 1);
            let i = (y * img.width as usize + x) * 4;
            std::array::from_fn(|k| f32::from(img.pixels[i + k]) / 255.0)
        };
        let mut y = Vec::with_capacity(GRID * GRID);
        for gy in 0..GRID {
            for gx in 0..GRID {
                let (u, v) = ((gx as f32 + 0.5) / GRID as f32, (gy as f32 + 0.5) / GRID as f32);
                let (b0, b1) = (px(&sp.tm0, u, v), px(&sp.tm1, u, v));
                let blend = [b0[0], b0[1], b0[2], b0[3], b1[0], b1[1], b1[2], b1[3]];
                let mut alb = [means[0][0], means[0][1], means[0][2]];
                for (k, &raw) in blend.iter().enumerate() {
                    let layer = k + 1;
                    if !active(layer) || layer >= means.len() || (base_tech && layer > 4) {
                        continue;
                    }
                    let t = (raw * 2.0 - 1.0).clamp(0.0, 1.0);
                    for c in 0..3 {
                        alb[c] += (means[layer][c] - alb[c]) * t;
                    }
                }
                if active(9) && means.len() > 9 {
                    let a = means[9][3];
                    for c in 0..3 {
                        alb[c] += (means[9][c] - alb[c]) * a;
                    }
                }
                y.push(lit_ground_y(alb, &sp.lighting));
            }
        }
        Some(Self { w: GRID, h: GRID, map_size: sp.map_size, y })
    }

    /// Bilinear linear lit ground luminance at world `(x, z)`.
    pub fn y_at(&self, x: f32, z: f32) -> f32 {
        let fx = (x / self.map_size[0] * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let fz = (z / self.map_size[1] * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, z0) = (fx.floor() as usize, fz.floor() as usize);
        let (x1, z1) = ((x0 + 1).min(self.w - 1), (z0 + 1).min(self.h - 1));
        let (ax, az) = (fx - x0 as f32, fz - z0 as f32);
        let at = |x: usize, z: usize| self.y[z * self.w + x];
        let top = at(x0, z0) * (1.0 - ax) + at(x1, z0) * ax;
        let bot = at(x0, z1) * (1.0 - ax) + at(x1, z1) * ax;
        top * (1.0 - az) + bot * az
    }

    /// Ground darkness (`0..=1`, [`darkness_of_y`]) at world `(x, z)`.
    pub fn darkness_at(&self, x: f32, z: f32) -> f32 {
        darkness_of_y(self.y_at(x, z))
    }
}

thread_local! {
    static GROUND_CELL: std::cell::RefCell<Option<std::sync::Arc<GroundLuma>>> = const { std::cell::RefCell::new(None) };
}

/// Sets the ground map the next frames on this thread read (per thread like the other render
/// settings in `play.rs`; set by `upload_frame_resources` from the scene resources).
pub(crate) fn set_frame_ground(g: Option<std::sync::Arc<GroundLuma>>) {
    GROUND_CELL.with(|c| *c.borrow_mut() = g);
}

/// The ground map of this thread's frame (see [`set_frame_ground`]).
pub(crate) fn frame_ground() -> Option<std::sync::Arc<GroundLuma>> {
    GROUND_CELL.with(|c| c.borrow().clone())
}

// ---------------------------------------------------------------------------------------------
// Tread scroll
// ---------------------------------------------------------------------------------------------

/// Reserved tread bone names: anything starting with `tread` (`tread_l`, `tread_r`,
/// `tread_01` …). Opt-in: the many Rustborn pods on `track_l` / `track_r` bones are not laid out
/// for scrolling (their pod sides and wheels share the bone), so `track*` bones never scroll.
pub fn is_tread_bone(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("tread")
}

/// One scrolling tread of a content mesh.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreadBone {
    pub bone: usize,
    /// Texel density along the belt: U per raw mesh unit.
    pub uv_per_unit: f32,
    /// Mean lateral position (raw mesh X) of the tread's vertices: tracks on either side of the
    /// hull run at different speeds while it turns.
    pub side_x: f32,
}

/// Tread bones of a content mesh with their measured U density. A bone qualifies when its name
/// is reserved ([`is_tread_bone`]) and vertices are skinned to it whose U runs along the
/// belt (edges with `|ΔU| > 4 |ΔV|`); the density is the median `|ΔU| / length` of those edges.
pub fn tread_bones(scm: &ScmMesh) -> Vec<TreadBone> {
    let mut out = Vec::new();
    for (bi, b) in scm.bones.iter().enumerate() {
        if !is_tread_bone(&b.name) {
            continue;
        }
        let on = |i: u16| scm.vertices.get(usize::from(i)).is_some_and(|v| usize::from(v.bone_indices[0]) == bi);
        let mut ratios = Vec::new();
        let (mut sx, mut n) = (0.0f32, 0usize);
        for v in scm.vertices.iter().filter(|v| usize::from(v.bone_indices[0]) == bi) {
            sx += v.position[0];
            n += 1;
        }
        for t in scm.indices.as_chunks::<3>().0 {
            if !t.iter().all(|&i| on(i)) {
                continue;
            }
            for (a, c) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let (va, vc) = (&scm.vertices[usize::from(a)], &scm.vertices[usize::from(c)]);
                let du = (va.uv0[0] - vc.uv0[0]).abs();
                let dv = (va.uv0[1] - vc.uv0[1]).abs();
                let d = [0, 1, 2].map(|k| va.position[k] - vc.position[k]);
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if len > 1e-5 && du > 4.0 * dv && du > 1e-5 {
                    ratios.push(du / len);
                }
            }
        }
        if ratios.is_empty() || n == 0 {
            continue;
        }
        ratios.sort_by(f32::total_cmp);
        out.push(TreadBone { bone: bi, uv_per_unit: ratios[ratios.len() / 2], side_x: sx / n as f32 });
    }
    out
}

/// [`tread_bones`] as rig controls: side `0` / `1` = the −X / +X half of the mesh.
pub fn tread_controls(scm: &ScmMesh) -> Vec<crate::sca::TreadControl> {
    let cx = scm.bounds.map_or(0.0, |b| (b.min[0] + b.max[0]) * 0.5);
    tread_bones(scm)
        .into_iter()
        .map(|t| crate::sca::TreadControl {
            bone: t.bone,
            side: u8::from(t.side_x >= cx),
            uv_per_unit: t.uv_per_unit,
            side_x: t.side_x,
        })
        .collect()
}

/// Scroll offset (UV units, `0..TREAD_PERIOD_UV`) of a tread phase `0..1` (in periods).
pub fn tread_offset(phase: f32) -> f32 {
    phase.rem_euclid(1.0) * TREAD_PERIOD_UV
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rim_weight_follows_ground_darkness() {
        assert_eq!(rim_weight(0.0), 0.0);
        assert!((rim_weight(1.0) - RIM_STRENGTH).abs() < 1e-6);
        assert_eq!(darkness_of_y(GROUND_MID_Y + 0.01), 0.0);
        assert_eq!(darkness_of_y(GROUND_DARK_Y - 0.01), 1.0);
        let mid = darkness_of_y((GROUND_MID_Y + GROUND_DARK_Y) * 0.5);
        assert!((mid - 0.5).abs() < 1e-5);
        // The asset viewer's grounds: the default temperate tone gets no rim, `#040504` all of it.
        assert_eq!(flat_ground_darkness(crate::asset_view::GROUND_RGB), 0.0);
        assert_eq!(flat_ground_darkness([4.0 / 255.0, 5.0 / 255.0, 4.0 / 255.0]), 1.0);
    }

    #[test]
    fn rim_is_an_edge_term() {
        // Faces turned towards the camera get nothing; grazing sky-facing edges the most.
        assert_eq!(rim_factor(RIM_CUT, 1.0), 0.0);
        assert_eq!(rim_factor(0.9, 0.5), 0.0);
        assert!((rim_factor(0.0, 1.0) - 1.0).abs() < 1e-6);
        assert!(rim_factor(0.1, 1.0) > rim_factor(0.1, 0.0));
        assert!(rim_factor(0.1, -1.0) == 0.0);
        let w = rim_wgsl();
        assert!(w.contains(&format!("/ {RIM_CUT:?}")) && w.contains(&format!("{RIM_POWER:?})")));
    }

    #[test]
    fn tread_names_and_offsets() {
        for n in ["tread_l", "TREAD_R", "tread_01", "Treads"] {
            assert!(is_tread_bone(n), "{n}");
        }
        for n in ["track_l", "track_r", "track", "body", "wheel_l_01", "turret"] {
            assert!(!is_tread_bone(n), "{n}");
        }
        assert_eq!(tread_offset(0.0), 0.0);
        assert!((tread_offset(1.25) - 0.25 * TREAD_PERIOD_UV).abs() < 1e-7);
        assert!(tread_offset(-0.25) > 0.0);
    }

    #[test]
    fn rim_variant_applies_to_both_shadow_modes() {
        for on in [false, true] {
            let (_, i, _) = crate::viewer::shadow_variant_sources(on);
            let s = rim_variant(&crate::mesh_lod::dither_variant(&i));
            assert!(s.contains("uv_scroll = bm[0].w;"));
            assert!(s.contains("Phase 188: content-unit rim light"));
            let fs = s.find("fn fs_main(").unwrap();
            assert!(s[fs..].find("Phase 188").unwrap() < s[fs..].find("let fog_start").unwrap());
            // The water reflection variant still applies on top.
            assert!(crate::water::reflection_variant(&s, 3).contains("Phase 188"));
        }
    }
}
