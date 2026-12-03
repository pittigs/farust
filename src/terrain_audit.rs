//! Phase 146: terrain lighting audit (`farust terrain-audit`).
//!
//! For every stock map the audit compares the lit terrain the renderer produces at the
//! start camera against the value FA's own terrain shader would produce from the same
//! map data:
//!
//! * **Actual**: an offscreen render of the map's terrain alone (no units, props,
//!   decals, water surface or skybox; shadows off so the reference's `shadow = 1`
//!   holds) through the normal
//!   `GpuSceneResources` path at the army-1 start camera (distance 220, pitch 0.95,
//!   yaw 0.55 — [`crate::play::initial_army_camera`]'s framing). Luminance is the
//!   Rec. 709 luma of the sRGB output pixels, excluding the black clear colour.
//! * **Expected**: FA's formula on CPU. The blended albedo comes from
//!   [`crate::scene::bake_terrain_albedo`] (which blends the strata exactly like
//!   `effects/terrain.fx`: `saturate(mask * 2 - 1)` weights, one tile per `.scmap`
//!   `scale` world units, upper layer lerped by its alpha), the normal from the
//!   heightmap, and the light from FA's `CalculateLighting` / `TerrainAlbedoXP`
//!   (`effects/terrain.fx`): `light = LightingMultiplier * (SunColor * saturate(N·L) +
//!   SunAmbience) + ShadowFillColor * (1 - that)`, evaluated in gamma space on the
//!   gamma albedo, taken back to linear (`^ 2.2`) and through the renderer's own
//!   exposure / ACES tonemap at gamma 1.0, so both sides are display luminances.
//!   The view-dependent specular term is omitted on the CPU side (it averages to a
//!   few percent on rough strata and is zero on most `TTerrain` maps, whose
//!   `SpecularColor` is `(x, 0, 0, 0)` with `x` scaling a scalar highlight).
//!
//! A map is flagged when its rendered mean luminance deviates from the FA expectation
//! by more than [`MEAN_TOLERANCE`] (display luma, 0..1). The CPU reference only uses
//! heightmap samples visible from the same camera, weighted by projected area, so
//! both sides describe the same view; the percentile columns are reported for
//! context (the reference omits the strata-normal N·L spread, props, and the water
//! surface, so they are not gated on). The tolerance is about twice the spread
//! measured across the stock maps after the Phase 146 shader rewrite (see
//! `docs/PLAN.md`, Phase 146).

use std::path::PathBuf;

use crate::scmap::{ScMap, ScMapLighting};

/// Mean-luminance tolerance of the audit (display luma 0..1, rendered vs FA formula).
/// After the Phase 146 rewrite the largest stock-map residual is 0.079 (`SCMP_020`,
/// seabed strata normals the CPU reference cannot reproduce per-texel; `SCMP_008`'s
/// +0.074 is the omitted view-dependent specular), so the gate sits just above the
/// explained spread. The pre-146 shader deviates by up to 0.29 under the same audit.
pub const MEAN_TOLERANCE: f32 = 0.09;
/// Audit render size (the start camera covers the same framing as play).
const AUDIT_W: u32 = 960;
const AUDIT_H: u32 = 540;
/// Camera distance of the start camera ([`crate::play::initial_army_camera`]).
const START_DISTANCE: f32 = 220.0;
/// Camera distance of the mesh-zoom snapshots (farthest mesh zoom, Phase 141).
const MESH_DISTANCE: f32 = 100.0;

/// FA terrain technique family of a `.scmap` `TerrainShader` name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerrainTechnique {
    /// `TTerrain` / `TTerrainGlow` (`effects/terrain.fx` `TerrainPS`): lower + 4 strata.
    Base,
    /// `TTerrainXP` (`TerrainAlbedoXP`): lower + 8 strata. Also the fallback for names
    /// FA would reject, so user maps still render every layer they carry.
    Xp,
}

/// Technique of a `.scmap` shader name (see [`TerrainTechnique`]).
pub fn technique_for(shader_name: &str) -> TerrainTechnique {
    match shader_name.trim() {
        "TTerrain" | "TTerrainGlow" => TerrainTechnique::Base,
        _ => TerrainTechnique::Xp,
    }
}

/// FA's layer-mask weight of a stored `texturemap` value (`saturate(mask * 2 - 1)` in
/// `TerrainPS` / `TerrainAlbedoXP`, `effects/terrain.fx`).
pub fn fa_mask(stored: f32) -> f32 {
    (stored * 2.0 - 1.0).clamp(0.0, 1.0)
}

/// FA's terrain light (`CalculateLighting` in `effects/terrain.fx`, identical in shape
/// to `ComputeLight` in `effects/mesh.fx`): gamma-space light for a surface with
/// `N·L = ndotl` under shadow factor `shadow` (1 = lit). Not clamped, as in FA; the
/// shaders clamp before the gamma pow, FA's D3D9 target clamped on write.
pub fn fa_light(lighting: &ScMapLighting, ndotl: f32, shadow: f32) -> [f32; 3] {
    let mult = if lighting.lighting_multiplier.is_finite() && lighting.lighting_multiplier > 0.1 {
        lighting.lighting_multiplier
    } else {
        1.4
    };
    let sun = norm3(lighting.sun_direction);
    let _ = sun;
    std::array::from_fn(|k| {
        let pre = lighting.sun_color[k] * ndotl.clamp(0.0, 1.0) * shadow + lighting.sun_ambience[k];
        mult * pre + lighting.shadow_fill_color[k] * (1.0 - pre)
    })
}

fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if l2.is_finite() && l2 > 1e-8 {
        let inv = 1.0 / l2.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        [0.46, 0.71, 0.53]
    }
}

/// Display-luminance statistics of one map side (rendered or FA-expected).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LuminanceStats {
    pub mean: f32,
    pub p5: f32,
    pub p50: f32,
    pub p95: f32,
    pub samples: usize,
}

fn percentile(sorted: &[f32], p: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f32 * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

/// Statistics of display luminances (Rec. 709 luma of sRGB values, 0..1).
pub fn luminance_stats(mut values: Vec<f32>) -> LuminanceStats {
    values.retain(|v| v.is_finite());
    if values.is_empty() {
        return LuminanceStats { mean: 0.0, p5: 0.0, p50: 0.0, p95: 0.0, samples: 0 };
    }
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    values.sort_by(f32::total_cmp);
    LuminanceStats {
        mean,
        p5: percentile(&values, 0.05),
        p50: percentile(&values, 0.50),
        p95: percentile(&values, 0.95),
        samples: values.len(),
    }
}

/// Rec. 709 luma of one sRGB pixel (0..1 channels).
pub fn display_luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// Bilinear gamma albedo of the CPU bake at map uv.
fn sample_bake(bake: &crate::dds_decode::RgbaImage, u: f32, v: f32) -> [f32; 3] {
    let (w, h) = (bake.width.max(1) as f32, bake.height.max(1) as f32);
    let (fx, fy) = ((u * w - 0.5).max(0.0), (v * h - 0.5).max(0.0));
    let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(bake.width as usize - 1), (y0 + 1).min(bake.height as usize - 1));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let at = |x: usize, y: usize| {
        let i = (y * bake.width as usize + x) * 4;
        [
            f32::from(bake.pixels[i]) / 255.0,
            f32::from(bake.pixels[i + 1]) / 255.0,
            f32::from(bake.pixels[i + 2]) / 255.0,
        ]
    };
    let (c00, c10, c01, c11) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    std::array::from_fn(|k| {
        let a = c00[k] + (c10[k] - c00[k]) * tx;
        let b = c01[k] + (c11[k] - c01[k]) * tx;
        a + (b - a) * ty
    })
}

/// FA-expected display luminance of the heightmap samples of `scmap` visible from
/// `camera` (the rendered side's framing; samples weighted by `1 / distance²`,
/// their projected area, for the mean). `None` when the map carries no terrain
/// textures.
pub fn expected_stats(
    game_dir: &std::path::Path,
    scmap: &ScMap,
    camera: &crate::camera::OrbitCamera,
) -> Option<LuminanceStats> {
    let bake = crate::scene::bake_terrain_albedo(game_dir, scmap, 1024)?;
    let lighting = &scmap.lighting;
    let sun = norm3(lighting.sun_direction);
    let exposure = crate::viewer::exposure_from_lighting(lighting.lighting_multiplier);
    let (hw, hh) = (scmap.heightmap_width, scmap.heightmap_height);
    if hw == 0 || hh == 0 {
        return None;
    }
    let vp = camera.view_proj_matrix();
    let eye = camera.eye_position();
    let project = |wx: f32, wy: f32, wz: f32| -> Option<f32> {
        let (cx, cy, cz, cw) = (
            vp[0][0] * wx + vp[1][0] * wy + vp[2][0] * wz + vp[3][0],
            vp[0][1] * wx + vp[1][1] * wy + vp[2][1] * wz + vp[3][1],
            vp[0][2] * wx + vp[1][2] * wy + vp[2][2] * wz + vp[3][2],
            vp[0][3] * wx + vp[1][3] * wy + vp[2][3] * wz + vp[3][3],
        );
        if cw <= 0.0 {
            return None;
        }
        let (nx, ny, nz) = (cx / cw, cy / cw, cz / cw);
        if !(-1.0..=1.0).contains(&nx) || !(-1.0..=1.0).contains(&ny) || !(0.0..=1.0).contains(&nz) {
            return None;
        }
        let d = ((wx - eye[0]).powi(2) + (wy - eye[1]).powi(2) + (wz - eye[2]).powi(2)).sqrt().max(1.0);
        Some(1.0 / (d * d))
    };
    let step = (hw.max(hh) / 220).max(1);
    let sx = if scmap.map_width > 0.0 { scmap.map_width / hw as f32 } else { 1.0 };
    let sz = if scmap.map_height > 0.0 { scmap.map_height / hh as f32 } else { 1.0 };
    let height = |x: u32, z: u32| scmap.height_at(x.min(hw), z.min(hh)).unwrap_or(0.0);
    let mut values: Vec<(f32, f32)> = Vec::new();
    let mut z = 0u32;
    while z <= hh {
        let mut x = 0u32;
        while x <= hw {
            let y = height(x, z);
            let Some(w) = project(x as f32 * sx, y, z as f32 * sz) else {
                x += step;
                continue;
            };
            let (xl, xr) = (x.saturating_sub(step), (x + step).min(hw));
            let (zu, zd) = (z.saturating_sub(step), (z + step).min(hh));
            let n = norm3([
                (height(xl, z) - height(xr, z)) / ((xr - xl).max(1) as f32 * sx),
                1.0,
                (height(x, zu) - height(x, zd)) / ((zd - zu).max(1) as f32 * sz),
            ]);
            let ndotl = (n[0] * sun[0] + n[1] * sun[1] + n[2] * sun[2]).max(0.0);
            // Projected-area weight: a tilted patch covers fewer pixels.
            let vw = {
                let d = ((x as f32 * sx - eye[0]).powi(2) + (y - eye[1]).powi(2) + (z as f32 * sz - eye[2]).powi(2))
                    .sqrt()
                    .max(1.0);
                let facing =
                    (-(x as f32 * sx - eye[0]) * n[0] - (y - eye[1]) * n[1] - (z as f32 * sz - eye[2]) * n[2]) / d;
                w * facing.clamp(0.05, 1.0)
            };
            let light = fa_light(lighting, ndotl, 1.0);
            // Blended gamma albedo from the bake (bilinear).
            let alb_g = sample_bake(&bake, x as f32 / (hw as f32 + 1.0), z as f32 / (hh as f32 + 1.0));
            let g = std::array::from_fn(|k| (alb_g[k] * light[k]).max(0.0));
            let mut lin = g.map(|c| c.powf(2.2));
            if scmap.water.has_water && y < scmap.water.elevation {
                // Same seabed tint as the terrain shader (depth-normalised, linear).
                let range = (scmap.water.elevation - scmap.water.elevation_abyss).max(1.0);
                let t = ((scmap.water.elevation - y) / range).clamp(0.0, 1.0);
                let f = (t * 1.4).clamp(0.0, 0.8);
                lin = std::array::from_fn(|k| lin[k] * (1.0 - f) + lin[k] * [0.45, 0.60, 0.70][k] * f);
            }
            // The terrain shader's distance fog (same constants as the WGSL).
            {
                let dist =
                    ((x as f32 * sx - eye[0]).powi(2) + (y - eye[1]).powi(2) + (z as f32 * sz - eye[2]).powi(2)).sqrt();
                let fog_start = lighting.fog_start.max(eye[1].max(40.0) * 1.35 + 280.0);
                let fog_end = (lighting.fog_end + 800.0).max(fog_start + 1800.0);
                let fog_t = ((dist - fog_start) / (fog_end - fog_start)).clamp(0.0, 0.35);
                lin = std::array::from_fn(|k| lin[k] * (1.0 - fog_t) + lighting.fog_color[k] * fog_t);
            }
            // The renderer's tonemap pass writes ACES + gamma into an sRGB target
            // (hardware encode); mirror that encode here.
            let mapped = crate::viewer::tonemap_rgb(lin, exposure, 1.0);
            let disp = mapped.map(|c| {
                let c = c.clamp(0.0, 1.0);
                if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
            });
            values.push((display_luminance(disp), vw));
            x += step;
        }
        z += step;
    }
    if values.is_empty() {
        return None;
    }
    let mut stats = luminance_stats(values.iter().map(|(v, _)| *v).collect());
    let (mut acc, mut wsum) = (0.0f32, 0.0f32);
    for (v, w) in &values {
        acc += v * w;
        wsum += w;
    }
    if wsum > 0.0 {
        stats.mean = acc / wsum;
    }
    Some(stats)
}

/// One audited map.
#[derive(Debug, Clone)]
pub struct TerrainAuditRow {
    pub map: String,
    pub tileset: String,
    pub technique: TerrainTechnique,
    pub rendered: LuminanceStats,
    pub expected: LuminanceStats,
    /// Rendered mean minus FA-expected mean.
    pub deviation: f32,
    pub flagged: bool,
}

/// Options of one audit run.
#[derive(Debug, Clone)]
pub struct TerrainAuditOptions {
    pub game_dir: PathBuf,
    /// Map ids to audit (empty = every stock map).
    pub maps: Vec<String>,
    pub json: bool,
    /// Writes start-camera and mesh-zoom PNGs per tileset into this directory.
    pub snapshot_dir: Option<PathBuf>,
}

struct GpuCtx {
    device: wgpu::Device,
    queue: wgpu::Queue,
    msaa4_ok: bool,
}

fn gpu() -> Result<GpuCtx, String> {
    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no compatible Vulkan/GPU adapter found".to_string())?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;
    let msaa4_ok = crate::viewer::hdr_msaa4_supported(&adapter);
    Ok(GpuCtx { device, queue, msaa4_ok })
}

/// Start camera of `map` (army 1's start spot, [`START_DISTANCE`]), as in play.
fn start_camera(map: &crate::skirmish::MapContext, distance: f32, aspect: f32) -> crate::camera::OrbitCamera {
    let scmap = &map.scmap;
    let (tx, tz) = map
        .starts
        .first()
        .map(|(_, (x, z))| (*x as f32 / 1000.0, *z as f32 / 1000.0))
        .unwrap_or((scmap.map_width * 0.5, scmap.map_height * 0.5));
    let fy = crate::play::sample_terrain_y(scmap, tx, tz);
    let span = scmap.map_width.max(scmap.map_height).max(128.0);
    let mut cam = crate::camera::OrbitCamera::for_map(scmap.map_width, scmap.map_height, fy, aspect);
    cam.target = [tx, fy, tz];
    cam.yaw = 0.55;
    cam.pitch = 0.95;
    cam.distance = distance.clamp(12.0, span * 1.2);
    cam.max_distance = span * 3.5;
    cam.strategic_tilt = true;
    cam
}

/// Rendered luminance of one frame (black clear colour excluded).
fn frame_stats(pixels: &[u8]) -> LuminanceStats {
    let mut values = Vec::with_capacity(pixels.len() / 4);
    for px in pixels.as_chunks::<4>().0 {
        if px[0] == 0 && px[1] == 0 && px[2] == 0 {
            continue;
        }
        values.push(display_luminance([f32::from(px[0]) / 255.0, f32::from(px[1]) / 255.0, f32::from(px[2]) / 255.0]));
    }
    luminance_stats(values)
}

/// Runs the audit; prints nothing (the caller formats the result).
pub fn run_terrain_audit(opts: &TerrainAuditOptions) -> Result<Vec<TerrainAuditRow>, String> {
    let game_dir = opts.game_dir.as_path();
    let map_ids: Vec<String> = if opts.maps.is_empty() {
        crate::scenario::list_maps(game_dir)?
            .into_iter()
            .filter(|m| m.source == crate::scenario::MapSource::Stock)
            .map(|m| m.id)
            .collect()
    } else {
        opts.maps.clone()
    };
    if map_ids.is_empty() {
        return Err("terrain-audit: no stock maps found (is this a Forged Alliance install?)".to_string());
    }
    let g = gpu()?;
    let aspect = AUDIT_W as f32 / AUDIT_H as f32;
    let prev_settings = crate::settings::active();
    crate::settings::set_active(Some(crate::settings::Settings::default()));
    let mut seen_tilesets: Vec<String> = Vec::new();
    let result = (|| -> Result<Vec<TerrainAuditRow>, String> {
        let mut rows = Vec::new();
        for id in &map_ids {
            let map = crate::skirmish::MapContext::load(game_dir, id)?;
            let cam = start_camera(&map, START_DISTANCE, aspect);
            let expected = expected_stats(game_dir, &map.scmap, &cam)
                .ok_or_else(|| format!("terrain-audit: {id}: no terrain textures to audit"))?;
            let (mut scene, _mm) = crate::play::build_terrain_loaded_scene(Some(game_dir), &map, cam.clone());
            scene.sky_cube = None;
            // Terrain only: the CPU reference has no props, decals or water surface.
            scene.prop_batches.clear();
            scene.decal_batches.clear();
            scene.water = None;
            scene.clear_color = [0.0, 0.0, 0.0, 1.0];
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let mut res = crate::viewer::GpuSceneResources::new_with_shadows(
                &g.device,
                &g.queue,
                &scene,
                format,
                AUDIT_W,
                AUDIT_H,
                g.msaa4_ok,
                &cam,
                crate::settings::ShadowQuality::Off,
            );
            res.set_fixed_time(Some(10.0));
            let _ = crate::play::render_to_rgba(&g.device, &g.queue, &mut res, AUDIT_W, AUDIT_H, scene.clear_color)?;
            let pixels =
                crate::play::render_to_rgba(&g.device, &g.queue, &mut res, AUDIT_W, AUDIT_H, scene.clear_color)?;
            let rendered = frame_stats(&pixels);
            let tileset = crate::readability::tileset(&map.scmap);
            if let Some(dir) = &opts.snapshot_dir
                && !seen_tilesets.contains(&tileset)
            {
                seen_tilesets.push(tileset.clone());
                let stem = format!("{}_{}", tileset.replace(' ', "-"), id.to_ascii_lowercase());
                crate::play::write_rgba_png(&dir.join(format!("{stem}_start.png")), AUDIT_W, AUDIT_H, &pixels)?;
                let mesh_cam = start_camera(&map, MESH_DISTANCE, aspect);
                res.update_camera(&g.queue, &mesh_cam);
                let _ =
                    crate::play::render_to_rgba(&g.device, &g.queue, &mut res, AUDIT_W, AUDIT_H, scene.clear_color)?;
                let mesh_px =
                    crate::play::render_to_rgba(&g.device, &g.queue, &mut res, AUDIT_W, AUDIT_H, scene.clear_color)?;
                crate::play::write_rgba_png(&dir.join(format!("{stem}_mesh.png")), AUDIT_W, AUDIT_H, &mesh_px)?;
            }
            let deviation = rendered.mean - expected.mean;
            rows.push(TerrainAuditRow {
                map: id.clone(),
                tileset,
                technique: technique_for(&map.scmap.terrain_shader),
                rendered,
                expected,
                deviation,
                flagged: deviation.abs() > MEAN_TOLERANCE,
            });
            eprintln!(
                "terrain-audit: {id}: rendered mean {:.3} vs FA {:.3} ({:+.3}){}",
                rendered.mean,
                expected.mean,
                deviation,
                if deviation.abs() > MEAN_TOLERANCE { " FLAG" } else { "" }
            );
        }
        Ok(rows)
    })();
    crate::settings::set_active(prev_settings);
    result
}

fn rows_json(rows: &[TerrainAuditRow]) -> String {
    let mut s = String::from("{\"format\":\"farust-terrain-audit-1\",\"mean_tolerance\":");
    s.push_str(&format!("{MEAN_TOLERANCE},\"rows\":["));
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let f = |v: f32| format!("{v:.4}");
        s.push_str(&format!(
            "{{\"map\":\"{}\",\"tileset\":\"{}\",\"technique\":\"{:?}\",\"rendered\":{{\"mean\":{},\"p5\":{},\"p50\":{},\"p95\":{}}},\"expected\":{{\"mean\":{},\"p5\":{},\"p50\":{},\"p95\":{}}},\"deviation\":{},\"flagged\":{}}}",
            r.map,
            r.tileset,
            r.technique,
            f(r.rendered.mean),
            f(r.rendered.p5),
            f(r.rendered.p50),
            f(r.rendered.p95),
            f(r.expected.mean),
            f(r.expected.p5),
            f(r.expected.p50),
            f(r.expected.p95),
            f(r.deviation),
            r.flagged
        ));
    }
    s.push_str("]}");
    s
}

/// `farust terrain-audit [GAME_DIR] [--json] [--maps ID,..|all] [--snapshots DIR]`.
pub fn cmd_terrain_audit(args: &[String]) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps: Vec<String> = Vec::new();
    let mut json = false;
    let mut snapshot_dir = None;
    let mut it = args.iter().skip(2).peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--maps" => {
                let v = it.next().ok_or("--maps needs ID,.. or all")?;
                if v != "all" {
                    maps.extend(v.split(',').map(str::to_string));
                }
            }
            "--snapshots" => snapshot_dir = Some(PathBuf::from(it.next().ok_or("--snapshots needs a directory")?)),
            other if !other.starts_with("--") && game_dir.is_none() => game_dir = Some(PathBuf::from(other)),
            other => return Err(format!("terrain-audit: unknown argument '{other}'")),
        }
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let opts = TerrainAuditOptions { game_dir, maps, json, snapshot_dir };
    let rows = run_terrain_audit(&opts)?;
    if opts.json {
        println!("{}", rows_json(&rows));
    } else {
        println!(
            "terrain audit: {} stock maps, mean tolerance ±{MEAN_TOLERANCE:.2} (rendered vs FA formula, start camera)",
            rows.len()
        );
        println!(
            "{:<10} {:<14} {:<11} {:>22} {:>22} {:>8}  flag",
            "map", "tileset", "technique", "rendered mean/p5/p50/p95", "FA expected mean/p5/p50/p95", "dev"
        );
        for r in &rows {
            let fmt = |s: &LuminanceStats| format!("{:.3}/{:.3}/{:.3}/{:.3}", s.mean, s.p5, s.p50, s.p95);
            println!(
                "{:<10} {:<14} {:<11?} {:>22} {:>22} {:>+8.3}  {}",
                r.map,
                r.tileset,
                r.technique,
                fmt(&r.rendered),
                fmt(&r.expected),
                r.deviation,
                if r.flagged { "FLAG" } else { "" }
            );
        }
        let flagged: Vec<&str> = rows.iter().filter(|r| r.flagged).map(|r| r.map.as_str()).collect();
        println!(
            "terrain audit: {} of {} maps within tolerance{}",
            rows.len() - flagged.len(),
            rows.len(),
            if flagged.is_empty() { String::new() } else { format!("; flagged: {}", flagged.join(", ")) }
        );
    }
    let flagged = rows.iter().filter(|r| r.flagged).count();
    if flagged > 0 {
        return Err(format!(
            "terrain-audit: {flagged} of {} maps outside the ±{MEAN_TOLERANCE:.2} mean tolerance",
            rows.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lighting() -> ScMapLighting {
        // Seton's Clutch (SCMP_009) values, read from the stock `.scmap`.
        ScMapLighting {
            lighting_multiplier: 1.54,
            sun_direction: [0.6, 0.56, 0.57],
            sun_ambience: [0.0, 0.0, 0.0],
            sun_color: [1.38, 1.29, 1.14],
            shadow_fill_color: [0.54, 0.54, 0.70],
            specular_color: [0.31, 0.0, 0.0, 0.0],
            bloom: 0.036,
            fog_color: [0.37, 0.49, 0.45],
            fog_start: 0.0,
            fog_end: 740.0,
        }
    }

    #[test]
    fn fa_light_matches_the_terrain_fx_formula() {
        // Flat ground, sun elevation from the (unnormalised) map direction.
        let sun = norm3(lighting().sun_direction);
        let lit = fa_light(&lighting(), sun[1], 1.0);
        // pre = SunColor * 0.56-ish + 0; light = 1.54 * pre + fill * (1 - pre).
        let pre = 1.38 * sun[1];
        assert!((lit[0] - (1.54 * pre + 0.54 * (1.0 - pre))).abs() < 1e-5);
        // Back-facing: only the fill term remains, scaled by the multiplier shape.
        let dark = fa_light(&lighting(), 0.0, 1.0);
        assert!((dark[0] - (1.54 * 0.0 + 0.54 * 1.0)).abs() < 1e-5, "{dark:?}");
        // Shadowed flat ground equals the back-facing value (no ambience on this map).
        assert_eq!(fa_light(&lighting(), sun[1], 0.0), dark);
    }

    #[test]
    fn fa_mask_remaps_the_stored_range() {
        assert_eq!(fa_mask(0.0), 0.0);
        assert_eq!(fa_mask(0.5), 0.0);
        assert_eq!(fa_mask(0.75), 0.5);
        assert_eq!(fa_mask(1.0), 1.0);
        assert_eq!(fa_mask(2.0), 1.0);
    }

    #[test]
    fn techniques_of_the_stock_shader_names() {
        assert_eq!(technique_for("TTerrain"), TerrainTechnique::Base);
        assert_eq!(technique_for("TTerrainGlow"), TerrainTechnique::Base);
        assert_eq!(technique_for("TTerrainXP"), TerrainTechnique::Xp);
        assert_eq!(technique_for("TSomethingElse"), TerrainTechnique::Xp);
    }

    #[test]
    fn luminance_percentiles() {
        let s = luminance_stats(vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(s.samples, 5);
        assert!((s.mean - 0.5).abs() < 1e-6);
        assert_eq!(s.p50, 0.5);
        assert_eq!(s.p5, 0.0);
        assert_eq!(s.p95, 1.0);
        assert_eq!(luminance_stats(vec![]).samples, 0);
    }
}
