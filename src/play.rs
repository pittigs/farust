//! Phases 6–10 playable skirmish viewer & interactive controller.
//!
//! Features:
//! - Baked real Forged Alliance `.scmap` terrain strata (`env.scd`) + water overlay
//! - Hardware-instanced `.scm` unit meshes with `_Albedo` + `_SpecTeam` team-color masks
//! - Strategic zoom crossfade (`distance > 340` switches to crisp FA role icons)
//! - In-window 2D HUD (`src/hud.rs`): economy gauges, clickable build/produce palette, minimap
//! - Full Phase 8 gameplay: Engineers, wrecks/reclaim, repair, assist, Overcharge, ballistic
//!   artillery shells, Point Defense, Radar & Fog-of-War (`F2`)
//! - Phase 9 replay playback (`PlaySession::new_replay`)

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::camera::OrbitCamera;
use crate::dds_decode::{RgbaImage, SpecGlowMap, decode_dds_rgba8};
use crate::gpu_cull::UnitDrawList;
use crate::hud::{self, HudAction, HudLayout};
use crate::replay::Replay;
use crate::scd;
use crate::scene::{self, GpuVertex, LoadedScene};
use crate::scm::ScmMesh;
use crate::scmap::ScMap;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Catalog, Command, GameResult, IntelVisibility, MapContext, Role, Skirmish, UnitId};
use crate::skirmish_ai::ScriptedAi;
use crate::viewer::{self, GpuMeshTemplate, GpuSceneResources, GpuUnitInstance};

// ---------------------------------------------------------------------------
// Terrain sampling & mouse-ray picking
// ---------------------------------------------------------------------------

/// Ground height under world `(wx, wz)` as drawn (water surface where it is higher). Phase 139:
/// the drawn terrain mesh ([`scene::sample_terrain_mesh_height`]), not the bilinear heightmap,
/// so everything placed with it (units, wrecks, rings, markers) touches the visible terrain.
pub fn sample_terrain_y(scmap: &ScMap, wx: f32, wz: f32) -> f32 {
    let terrain = scene::sample_terrain_mesh_height(scmap, wx, wz);
    if scmap.water.has_water { terrain.max(scmap.water.elevation) } else { terrain }
}

/// Phase 209: drawn ground height of a unit standing at `(wx, wz)`: the seabed (the drawn
/// terrain under the water) for a seabed walker, else [`sample_terrain_y`] (terrain or the
/// water surface).
pub fn sample_ground_y(scmap: &ScMap, wx: f32, wz: f32, seabed: bool) -> f32 {
    if seabed { scene::sample_terrain_mesh_height(scmap, wx, wz) } else { sample_terrain_y(scmap, wx, wz) }
}

/// Phase 209: how far (`<= 0`) a seabed walker at `(wx, wz)` is drawn below
/// [`sample_terrain_y`]: minus the water depth over the drawn terrain, `0` on land. It is
/// continuous at the waterline, so a walker follows the shore slope down with no pop.
pub fn seabed_drop(scmap: &ScMap, wx: f32, wz: f32) -> f32 {
    sample_ground_y(scmap, wx, wz, true) - sample_terrain_y(scmap, wx, wz)
}

/// Phase 209: whether `u` is drawn on the seabed when over water (a `RULEUMT_Amphibious`
/// walker that is not riding a transport).
pub fn walks_on_seabed(u: &crate::skirmish::Unit) -> bool {
    u.motion.seabed && u.carried_by.is_none() && u.domain != crate::flowfield::NavDomain::Air
}

pub fn pick_terrain_point(
    camera: &OrbitCamera,
    scmap: &ScMap,
    px: f32,
    py: f32,
    width: u32,
    height: u32,
) -> Option<[f32; 3]> {
    if width == 0 || height == 0 {
        return None;
    }
    let ndc_x = (2.0 * px / width as f32) - 1.0;
    let ndc_y = 1.0 - (2.0 * py / height as f32);
    let (eye, dir) = camera.screen_ray(ndc_x, ndc_y);
    let (min_h, max_h, avg_h) = scmap.height_stats();
    let surface_min = if scmap.water.has_water { min_h.max(scmap.water.elevation) } else { min_h };
    let surface_max = max_h.max(surface_min + 0.5);

    if dir[1].abs() <= 1e-6 {
        return camera.ray_plane_y(ndc_x, ndc_y, avg_h);
    }

    let t_a = (surface_max - eye[1]) / dir[1];
    let t_b = (surface_min - eye[1]) / dir[1];
    let mut t_start = t_a.min(t_b).max(1.0);
    let mut t_end = t_a.max(t_b).max(t_start + 1.0);
    let max_t = camera.z_far.max(camera.distance * 4.0);
    t_end = t_end.min(max_t);
    t_start = t_start.min(t_end);

    let mw = scmap.map_width.max(1.0);
    let mh = scmap.map_height.max(1.0);
    let eval = |t: f32| -> (f32, [f32; 3]) {
        let p = [eye[0] + dir[0] * t, eye[1] + dir[1] * t, eye[2] + dir[2] * t];
        let ty = sample_terrain_y(scmap, p[0].clamp(0.0, mw), p[2].clamp(0.0, mh));
        (p[1] - ty, p)
    };

    const STEPS: usize = 64;
    let mut prev_t = t_start;
    let (mut prev_diff, _) = eval(prev_t);
    if prev_diff <= 0.0 {
        return camera.ray_plane_y(ndc_x, ndc_y, surface_max);
    }

    for i in 1..=STEPS {
        let frac = i as f32 / STEPS as f32;
        let t = t_start + (t_end - t_start) * frac;
        let (diff, _) = eval(t);
        if diff <= 0.0 && prev_diff >= 0.0 {
            let mut lo = prev_t;
            let mut hi = t;
            for _ in 0..8 {
                let mid = 0.5 * (lo + hi);
                if eval(mid).0 > 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let (_, mut hit) = eval(0.5 * (lo + hi));
            hit[0] = hit[0].clamp(0.0, mw);
            hit[2] = hit[2].clamp(0.0, mh);
            hit[1] = sample_terrain_y(scmap, hit[0], hit[2]);
            return Some(hit);
        }
        prev_t = t;
        prev_diff = diff;
    }

    let mut fallback = camera.ray_plane_y(ndc_x, ndc_y, camera.target[1])?;
    fallback[0] = fallback[0].clamp(0.0, mw);
    fallback[2] = fallback[2].clamp(0.0, mh);
    fallback[1] = sample_terrain_y(scmap, fallback[0], fallback[2]);
    Some(fallback)
}

fn world_f32_to_milli(p: [f32; 3]) -> (i64, i64) {
    ((p[0] as f64 * SCALE as f64).round() as i64, (p[2] as f64 * SCALE as f64).round() as i64)
}

fn pick_radius_for_camera(camera: &OrbitCamera) -> i64 {
    let meters = (camera.distance * 0.025).clamp(2.5, 16.0) as f64;
    (meters * SCALE as f64).round() as i64
}

// ---------------------------------------------------------------------------
// Real .scm mesh + unit Albedo/SpecTeam texture cache
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NormalizedMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub albedo: Option<RgbaImage>,
    pub spec_glow: Option<SpecGlowMap>,
    /// Phase 159: half the drawn template's X / Z extent (wrecks tilt and settle on it).
    pub half_ext: [f32; 2],
}

/// Half the X / Z extent of template `positions`.
fn half_extent(positions: &[[f32; 3]]) -> [f32; 2] {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in positions {
        lo = [lo[0].min(p[0]), lo[1].min(p[2])];
        hi = [hi[0].max(p[0]), hi[1].max(p[2])];
    }
    if positions.is_empty() { [0.5, 0.5] } else { [(hi[0] - lo[0]) * 0.5, (hi[1] - lo[1]) * 0.5] }
}

#[derive(Debug, Clone, Default)]
pub struct UnitMeshCache {
    by_type: BTreeMap<String, NormalizedMesh>,
    fallback: Vec<(Role, NormalizedMesh)>,
    /// Phase 11 render-only rigs/clips, LOD1 meshes, VFX director, FoW mask & strategic icons.
    pub(crate) living: crate::render_prep::LivingBattlefield,
}

impl UnitMeshCache {
    /// Phase 184: frees the CPU copies of the unit textures once they live on the GPU
    /// ([`upload_unit_templates`] has run). Each `Some` texture keeps its `Some` (the
    /// "has a texture" checks still hold) as a 1 × 1 placeholder; at 512² a content unit's
    /// albedo + spec / glow copy is ≈ 1.3 MiB, so the full rebuilt roster would otherwise keep
    /// ≈ 270 MiB of pixels nobody reads again. Returns the bytes freed.
    pub(crate) fn release_cpu_textures(&mut self) -> usize {
        let mut freed = 0;
        let meshes = self.by_type.values_mut().chain(self.fallback.iter_mut().map(|(_, m)| m));
        for m in meshes {
            if let Some(a) = m.albedo.as_mut()
                && a.pixels.len() > 4
            {
                freed += a.pixels.len();
                *a = RgbaImage { width: 1, height: 1, pixels: vec![128, 128, 128, 0] };
            }
            if let Some(g) = m.spec_glow.as_mut()
                && g.pixels.len() > 2
            {
                freed += g.pixels.len();
                *g = SpecGlowMap { width: 1, height: 1, pixels: vec![0, 0] };
            }
        }
        freed
    }

    /// Phase 142b: normalized mesh of a unit type (HUD mesh icons).
    pub fn mesh(&self, type_id: &str) -> Option<&NormalizedMesh> {
        self.by_type.get(type_id)
    }

    /// Phase 140: mean team-mask weight (`SpecTeam.a`) over `type_id`'s albedo.
    pub(crate) fn team_mask_coverage(&self, type_id: &str) -> Option<f32> {
        let a = self.by_type.get(type_id)?.albedo.as_ref()?;
        let n = a.pixels.len() / 4;
        (n > 0).then(|| {
            a.pixels.as_chunks::<4>().0.iter().map(|p| u32::from(p[3])).sum::<u32>() as f32 / (255.0 * n as f32)
        })
    }

    /// Loads normalized `.scm` meshes (`LOD1`/`LOD0`) and `_Albedo`+`_SpecTeam` textures from
    /// `units.scd` (with `textures.scd` fallback) in parallel, concurrently with [`LivingBattlefield::load`].
    pub fn load(game_dir: Option<&Path>, catalog: &Catalog) -> Self {
        // Phase 122: a re-skinned unit loads its source unit's art (`Catalog::art_id`).
        let entries: Vec<(String, Role, f32, String)> = catalog
            .types
            .iter()
            .map(|(id, utype)| {
                let target_span = crate::render_prep::footprint_mesh_span(utype);
                (id.clone(), utype.role, target_span, catalog.art_id(id).to_ascii_lowercase())
            })
            .collect();

        let (by_type, living) = std::thread::scope(|scope| {
            let living_job = scope.spawn(|| crate::render_prep::LivingBattlefield::load(game_dir, catalog));

            let by_type: BTreeMap<String, NormalizedMesh> = if let Some(dir) = game_dir {
                let gamedata = scd::gamedata_dir(dir);
                let units_scd = gamedata.join("units.scd");
                let norm_key = |n: &str| n.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
                let mut wanted = std::collections::HashSet::with_capacity(entries.len() * 4);
                for (_, _, _, l) in &entries {
                    for suf in ["_lod0.scm", "_lod1.scm", "_albedo.dds", "_specteam.dds", "_unit.bp"] {
                        wanted.insert(format!("units/{l}/{l}{suf}"));
                    }
                }
                let mut files: std::collections::HashMap<String, Vec<u8>> =
                    scd::read_scd_matching(&units_scd, |n| wanted.contains(&norm_key(n)))
                        .map(|v| v.into_iter().map(|(k, b)| (norm_key(&k), b)).collect())
                        .unwrap_or_default();

                let missing_albedo: std::collections::HashSet<String> = entries
                    .iter()
                    .filter_map(|(_, _, _, l)| {
                        let p = format!("units/{l}/{l}_albedo.dds");
                        (!files.contains_key(&p)).then_some(p)
                    })
                    .collect();
                if !missing_albedo.is_empty() {
                    let textures_scd = gamedata.join("textures.scd");
                    if let Ok(extra) = scd::read_scd_matching(&textures_scd, |n| missing_albedo.contains(&norm_key(n)))
                    {
                        for (k, b) in extra {
                            files.entry(norm_key(&k)).or_insert(b);
                        }
                    }
                }

                let threads = crate::jobs::default_thread_count();
                // Phase 94: low-end mode decodes unit textures from a smaller mip level.
                let tex_max = crate::low_end::RenderProfile::current().max_mesh_texture();
                crate::jobs::par_map_ordered(&entries, threads, |_, (id, role, target_span, l)| {
                    // Phase 159: FA's mesh scale (`Display.UniformScale`), as in `LivingBattlefield`.
                    let bp_scale = files
                        .get(&format!("units/{l}/{l}_unit.bp"))
                        .and_then(|b| crate::blueprint::parse_blueprint(&String::from_utf8_lossy(b)).ok())
                        .and_then(|bp| scene::bp_uniform_scale(&bp));
                    let mut loaded = None;
                    for suf in ["_lod0.scm", "_lod1.scm"] {
                        if let Some(bytes) = files.get(&format!("units/{l}/{l}{suf}"))
                            && let Ok(scm) = ScmMesh::parse(bytes)
                            && let Some(span) = scm.bounds.map(|b| {
                                let raw = crate::render_prep::raw_mesh_span(b.min, b.max);
                                match catalog.types.get(id) {
                                    Some(t) => crate::render_prep::unit_mesh_span(t, raw, bp_scale),
                                    None => *target_span,
                                }
                            })
                            && let Some(mut norm) = normalize_scm(&scm, span)
                        {
                            let spec = files
                                .get(&format!("units/{l}/{l}_specteam.dds"))
                                .and_then(|b| crate::dds_decode::decode_dds_rgba8_max(b, tex_max).ok());
                            norm.spec_glow = spec.as_ref().map(SpecGlowMap::from_spec_team);
                            norm.albedo = files
                                .get(&format!("units/{l}/{l}_albedo.dds"))
                                .and_then(|b| crate::dds_decode::decode_dds_rgba8_max(b, tex_max).ok())
                                .map(|albedo| scene::pack_unit_albedo(albedo, spec.as_ref(), l));
                            loaded = Some(norm);
                            break;
                        }
                    }
                    (id.clone(), loaded.unwrap_or_else(|| procedural_role_mesh(*role, *target_span)))
                })
                .into_iter()
                .collect()
            } else {
                entries
                    .iter()
                    .map(|(id, role, target_span, _)| (id.clone(), procedural_role_mesh(*role, *target_span)))
                    .collect()
            };

            let mut by_type = by_type;
            // Phase 124: content-package units (Verdant Bloom) load their art from the package.
            // Phase 189: grouped by art and span first, so each art loads once and its last user
            // takes the mesh by move (a cache of every decoded texture next to the per-type
            // copies doubled the load's peak heap).
            let mut users: BTreeMap<String, (&str, f32, Vec<&String>)> = BTreeMap::new();
            for (id, utype) in &catalog.types {
                let Some(art) = utype.ext.content_art.as_deref() else { continue };
                let span = (utype.size[0].max(utype.size[2]) as f32 / SCALE as f32).max(1.6);
                users.entry(format!("{art}@{span}")).or_insert((art, span, Vec::new())).2.push(id);
            }
            for (art, span, ids) in users.into_values() {
                let mesh = catalog.content_dirs.iter().find_map(|dir| {
                    let cu = crate::asset_import::load_content_unit(dir, art).ok()?;
                    let mut norm = normalize_scm(&cu.lods.first()?.0, span)?;
                    norm.albedo = Some(cu.albedo_team);
                    norm.spec_glow = Some(cu.spec_glow);
                    Some(norm)
                });
                if let (Some(m), Some((last, rest))) = (mesh, ids.split_last()) {
                    for id in rest {
                        by_type.insert((*id).clone(), m.clone());
                    }
                    by_type.insert((*last).clone(), m);
                }
            }
            let living =
                living_job.join().unwrap_or_else(|_| crate::render_prep::LivingBattlefield::load(None, catalog));
            (by_type, living)
        });

        let fallback = [
            Role::Commander,
            Role::Factory,
            Role::Extractor,
            Role::Generator,
            Role::PointDefense,
            Role::Radar,
            Role::Engineer,
            Role::Mobile,
            Role::Wall,
        ]
        .into_iter()
        .map(|r| {
            (
                r,
                procedural_role_mesh(
                    r,
                    match r {
                        Role::Factory => 5.0,
                        Role::Wall => 1.0,
                        _ => 1.8,
                    },
                ),
            )
        })
        .collect();

        Self { by_type, fallback, living }
    }

    pub fn mesh_for(&self, type_id: &str, role: Role) -> &NormalizedMesh {
        self.tex_lookup().mesh_for(type_id, role)
    }

    /// Thread-shareable view of the meshes (the render-state half of the cache is not `Sync`).
    pub(crate) fn tex_lookup(&self) -> MeshLookup<'_> {
        MeshLookup { by_type: &self.by_type, fallback: &self.fallback }
    }
}

/// Read-only mesh lookup usable from the parallel unit pass.
#[derive(Clone, Copy)]
pub(crate) struct MeshLookup<'a> {
    by_type: &'a BTreeMap<String, NormalizedMesh>,
    fallback: &'a [(Role, NormalizedMesh)],
}

impl<'a> MeshLookup<'a> {
    pub(crate) fn mesh_for(&self, type_id: &str, role: Role) -> &'a NormalizedMesh {
        self.by_type.get(type_id).unwrap_or_else(|| {
            let target = match role {
                Role::AirFactory | Role::NavalFactory => Role::Factory,
                Role::Hydro | Role::MassStorage | Role::EnergyStorage => Role::Generator,
                Role::AirStaging | Role::EngStation | Role::Orbital => Role::Factory,
                Role::NetworkNode => Role::Radar,
                Role::Shield | Role::AntiAir | Role::MissileSilo | Role::MissileDefense => Role::PointDefense,
                Role::Experimental => Role::Mobile,
                r => r,
            };
            &self.fallback.iter().find(|(r, _)| *r == target).unwrap_or(&self.fallback[0]).1
        })
    }

    pub(crate) fn has_albedo(&self, type_id: &str, role: Role) -> bool {
        self.mesh_for(type_id, role).albedo.is_some()
    }
}

fn normalize_scm(scm: &ScmMesh, target_span: f32) -> Option<NormalizedMesh> {
    if scm.vertices.is_empty() || scm.indices.is_empty() {
        return None;
    }
    let bounds = scm.bounds?;
    // Phase 139: same normalization as the living rigs (the FA mesh origin on the ground).
    let ([cx, oy, cz], s) = crate::render_prep::normalization_for_bounds(bounds.min, bounds.max, target_span);

    let mut positions = Vec::with_capacity(scm.vertices.len());
    let mut normals = Vec::with_capacity(scm.vertices.len());
    let mut uvs = Vec::with_capacity(scm.vertices.len());
    for v in &scm.vertices {
        positions.push([(v.position[0] - cx) * s, (v.position[1] - oy) * s, (v.position[2] - cz) * s]);
        normals.push(normalize_or_up(v.normal));
        uvs.push(v.uv0);
    }
    let indices = scm.indices.iter().map(|&i| u32::from(i)).collect();
    Some(NormalizedMesh {
        half_ext: half_extent(&positions),
        positions,
        normals,
        uvs,
        indices,
        albedo: None,
        spec_glow: None,
    })
}

fn procedural_role_mesh(role: Role, span: f32) -> NormalizedMesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();
    let half = span * 0.5;
    match role {
        Role::Commander => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.75, span * 0.85, half * 0.75],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.85, 0.0],
                [half * 0.9, span * 0.35, half * 0.65],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 1.2, 0.0],
                [half * 0.42, span * 0.35, half * 0.42],
            );
        }
        Role::Factory => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [-half * 0.72, 0.0, 0.0],
                [half * 0.25, span * 0.45, half * 0.95],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [half * 0.72, 0.0, 0.0],
                [half * 0.25, span * 0.45, half * 0.95],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, -half * 0.72],
                [half * 0.95, span * 0.38, half * 0.25],
            );
        }
        Role::Extractor => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.8, span * 0.55, half * 0.8],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.55, 0.0],
                [half * 0.35, span * 0.85, half * 0.35],
            );
        }
        Role::Generator => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.85, span * 0.45, half * 0.85],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.45, 0.0],
                [half * 0.55, span * 0.45, half * 0.55],
            );
        }
        Role::PointDefense => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.7, span * 0.65, half * 0.7],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.65, half * 0.3],
                [half * 0.28, span * 0.28, half * 0.9],
            );
        }
        Role::Radar => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.6, span * 0.5, half * 0.6],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.5, 0.0],
                [half * 0.18, span * 1.1, half * 0.18],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 1.45, 0.0],
                [half * 0.75, span * 0.25, half * 0.22],
            );
        }
        Role::Engineer => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.75, span * 0.32, half * 0.85],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.32, half * 0.3],
                [half * 0.35, span * 0.35, half * 0.35],
            );
        }
        Role::Wall => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half, span * 0.9, half],
            );
        }
        Role::Mobile | Role::Experimental => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.75, span * 0.35, half],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.35, half * 0.1],
                [half * 0.4, span * 0.25, half * 0.65],
            );
        }
        Role::AirFactory
        | Role::NavalFactory
        | Role::Hydro
        | Role::MassStorage
        | Role::EnergyStorage
        | Role::Shield
        | Role::AntiAir
        | Role::MissileSilo
        | Role::MissileDefense
        | Role::AirStaging
        | Role::EngStation
        | Role::Orbital
        | Role::NetworkNode => {
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, 0.0, 0.0],
                [half * 0.75, span * 0.55, half * 0.75],
            );
            append_local_box(
                &mut positions,
                &mut normals,
                &mut uvs,
                &mut indices,
                [0.0, span * 0.55, 0.0],
                [half * 0.45, span * 0.35, half * 0.45],
            );
        }
    }
    NormalizedMesh {
        half_ext: half_extent(&positions),
        positions,
        normals,
        uvs,
        indices,
        albedo: None,
        spec_glow: None,
    }
}

fn append_local_box(
    positions: &mut Vec<[f32; 3]>,
    normals: &mut Vec<[f32; 3]>,
    uvs: &mut Vec<[f32; 2]>,
    indices: &mut Vec<u32>,
    base_center: [f32; 3],
    half_extents_with_full_h: [f32; 3],
) {
    let hx = half_extents_with_full_h[0];
    let h = half_extents_with_full_h[1];
    let hz = half_extents_with_full_h[2];
    let [cx, cy, cz] = base_center;
    let x0 = cx - hx;
    let x1 = cx + hx;
    let y0 = cy;
    let y1 = cy + h;
    let z0 = cz - hz;
    let z1 = cz + hz;

    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 1.0, 0.0], [[x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0]]),
        ([0.0, -1.0, 0.0], [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]]),
        ([0.0, 0.0, 1.0], [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]]),
        ([0.0, 0.0, -1.0], [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]]),
        ([1.0, 0.0, 0.0], [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]]),
        ([-1.0, 0.0, 0.0], [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]]),
    ];

    for (n, q) in faces {
        let base = positions.len() as u32;
        positions.extend_from_slice(&q);
        normals.extend_from_slice(&[n, n, n, n]);
        uvs.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

// ---------------------------------------------------------------------------
// PlaySession — pure controller state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct PlaySession {
    pub world: Skirmish,
    pub ais: Vec<ScriptedAi>,
    pub human_army: ArmyId,
    pub spectate: bool,
    pub fog_of_war: bool,
    pub selected: Vec<UnitId>,
    pub build_mode: Option<String>,
    pub attack_move_mode: bool,
    pub paused: bool,
    pub speed: u32,
    /// Start with audio muted (`--mute`); F3 toggles at runtime.
    pub muted: bool,
    /// Phase 14 audio (started lazily by the window loop; clones are silent).
    pub audio: crate::audio_play::SessionAudio,
    pub hover_world: Option<[f32; 3]>,
    pub drag_box_world: Option<([f32; 3], [f32; 3])>,
    pub status_banner: String,
    pub(crate) replay: Option<(Replay, usize)>,
    pub ui: crate::controls::UiState,
    /// Phase 15 lockstep: when set, `step_sim` is gated on network turn bundles.
    pub net: Option<crate::net::NetHandle>,
    /// SEB-40: leave the match (close the window) as soon as it ends instead of showing
    /// the score screen (`farust queue --play` reports right away; the frozen final world
    /// is handed back to the caller).
    pub exit_at_match_end: bool,
    /// Phase 21: in-memory record of every command applied (human, AI, network) — the
    /// source of saves and the automatic match replay. `None` for replay playback.
    pub recorder: Option<crate::savegame::MatchRecorder>,
    /// Phase 21: pending time-sliced re-simulation of a loaded save.
    pub load: Option<Box<crate::savegame::LoadJob>>,
    /// Phase 21: UI-side score sampler (read-only on the world).
    pub stats: crate::stats::ScoreSampler,
    /// Phase 21: chat log + input line.
    pub chat: crate::chat::ChatState,
    /// Phase 21: modal overlay (pause menu, load list, score screen).
    pub menu: hud::MatchMenu,
    /// The end-of-game screen was shown (or dismissed with "continue watching").
    pub end_shown: bool,
    /// Write the automatic replay on exit / game end (`--no-record` disables).
    pub auto_record: bool,
    /// Phase 41: render-only dynamic decal tracker (observed while preparing frames).
    pub decals: std::cell::RefCell<crate::decals::DecalTracker>,
    /// Phase 76: render-only naval wake trails (sampled per sim tick from unit motion).
    pub wakes: std::cell::RefCell<crate::water::WakeTracker>,
    /// Phase 153: render-only felled / burning trees (observed while preparing frames).
    pub trees: std::cell::RefCell<crate::tree_fx::TreeFx>,
    /// Render-only inter-tick interpolation state (previous/current tick snapshots & sub-tick alpha).
    pub interp: std::cell::RefCell<crate::interp::RenderInterp>,
    /// Phase 62: client-side pending orders, animated markers, persistent build ghosts & acks.
    pub pending: crate::pending_orders::PendingOrderTracker,
    /// Phase 62: `--latency-probe` input→screen latency tracker (zero overhead when disabled).
    pub latency_probe: crate::pending_orders::LatencyProbe,
    /// Phase 72: caster view state (graphs, PiP minimap, follow camera, observer POV).
    pub caster: crate::caster::CasterState,
    /// Phase 74: sim-derived HUD pieces (observer rows, minimap dots), rebuilt per sim change.
    pub hud_cache: std::cell::RefCell<hud::HudCache>,
    /// Phase 175a: HUD number tickers and panel slides (client-side, render-only).
    pub hud_motion: std::cell::RefCell<crate::hud_motion::HudMotion>,
    /// Phase 104: live achievement tracker of the human army (`None` for spectators, replays,
    /// loaded saves and mid-game joins — those games are evaluated from their replay).
    pub achievements: Option<crate::achievements::Tracker>,
    /// Phase 104: the game was already counted (ledger + challenge progress).
    pub achievements_done: bool,
    /// Phase 104: the challenge this match plays (medal tracker on the HUD).
    pub challenge: Option<std::sync::Arc<crate::challenge::Challenge>>,
    /// Phase 104: result of a finished challenge match (for the menu's result screen).
    pub challenge_result: Option<crate::challenge::MatchResult>,
    /// Phase 104: achievement unlock toasts.
    pub toasts: Vec<crate::achievements::Toast>,
    /// Phase 170: last notice taken from the shared toast queue (`ui_kit::toasts`).
    pub toast_seen: u64,
    /// Phase 147: playtest note box + reports filed in this match.
    pub playtest: crate::playtest::PlaytestState,
    /// Render-only "last seen" memory of enemy structures (fog of war), see `fog_memory`.
    pub fog_memory: std::cell::RefCell<crate::fog_memory::FogMemory>,
    /// Phase 172: top-bar interactive state (economy rate/stored toggles, score pod collapse, jump).
    pub top_bar: crate::hud_alerts::TopBarState,
    /// Phase 172: unified notification feed (combat, stall, idle, experimental, objective).
    pub alerts: crate::hud_alerts::AlertFeed,
    /// Phase 248: the owner's sign-off panel (`farust signoff play` only; `None` in every
    /// normal match, so nothing here changes match UI or input).
    pub signoff: Option<crate::signoff::Overlay>,
    /// Phase 266: the ally whose strip popover is open (`None` in replays / for observers).
    pub ally_popover: Option<ArmyId>,
    /// Phase 267: the one notification queue (asks, gifts, attacks, build done, network).
    pub notifications: crate::notifications::NotificationQueue,
    /// Phase 267: the notification history panel (last 50) is open.
    pub notif_history_open: bool,
    /// Issue #39: the window loop's off-thread sim driver (off for headless callers).
    pub sim_async: crate::sim_async::SimAsync,
}

impl PlaySession {
    /// SEB-50: open the in-match options panel; the draft starts from the active settings
    /// without `FARUST_*` overrides, which must not end up in the file (#105).
    pub fn open_options(&mut self) {
        let live = crate::settings::input_settings();
        self.menu = hud::MatchMenu::Options(Box::new(hud::MatchOptions {
            tab: crate::options_rows::OptTab::Graphics,
            draft: live.clone(),
            snapshot: live,
            dirty: false,
        }));
    }

    /// SEB-50: publish an options draft live (the same globals the menu preview writes;
    /// tests never touch process-wide state).
    fn publish_options_draft(draft: &crate::settings::Settings) {
        #[cfg(not(test))]
        {
            crate::settings::set_active(Some(draft.clone()));
            // Not the draft's: `FARUST_LANG` still wins.
            crate::loc::set_language(&crate::settings::language());
        }
        #[cfg(test)]
        let _ = draft;
    }

    /// SEB-50: toggle / cycle a live row; every other row is disabled in a match.
    pub fn options_activate(&mut self, row: crate::options_rows::OptRow) {
        if let hud::MatchMenu::Options(o) = &mut self.menu
            && crate::options_rows::in_match_enabled(row)
            && crate::options_rows::activate(row, &mut o.draft)
        {
            o.dirty = true;
            Self::publish_options_draft(&o.draft);
        }
    }

    /// SEB-50: set a live slider row from the options track.
    pub fn options_set_slider(&mut self, row: crate::options_rows::OptRow, v: u16) {
        if let hud::MatchMenu::Options(o) = &mut self.menu
            && crate::options_rows::in_match_enabled(row)
        {
            crate::options_rows::set_slider_value(row, &mut o.draft, v);
            o.dirty = true;
            Self::publish_options_draft(&o.draft);
        }
    }

    /// SEB-50: SAVE & APPLY in a match: keep the changed rows on disk, stay on the live
    /// values, back to the pause panel.
    pub fn options_save(&mut self) {
        let (draft, before) = match &self.menu {
            hud::MatchMenu::Options(o) => (o.draft.clone(), o.snapshot.clone()),
            _ => return,
        };
        #[cfg(not(test))]
        {
            if let Some(p) = crate::settings::settings_path()
                && let Err(e) = draft.save_changes_to(&before, &p)
            {
                self.status_banner = e;
                return;
            }
            // Same as the menu save: flush locally queued telemetry if opted in.
            crate::telemetry::spawn_flush_if_enabled();
        }
        #[cfg(test)]
        let _ = (draft, before);
        self.menu = hud::MatchMenu::Pause;
        self.status_banner = crate::loc::tr("ui.toast.saved", "Settings saved and applied");
    }

    /// SEB-50: BACK / Esc out of the in-match options: unsaved draft edits are dropped
    /// (live values revert to the snapshot), back to the pause panel.
    pub fn options_cancel(&mut self) {
        let (snapshot, dirty) = match &self.menu {
            hud::MatchMenu::Options(o) => (o.snapshot.clone(), o.dirty),
            _ => return,
        };
        if dirty {
            Self::publish_options_draft(&snapshot);
        }
        self.menu = hud::MatchMenu::Pause;
    }

    pub fn new(world: Skirmish, human_army: ArmyId, spectate: bool, speed: u32) -> Self {
        let ais: Vec<ScriptedAi> =
            world.armies().iter().filter(|a| spectate || a.id != human_army).map(|a| ScriptedAi::new(a.id)).collect();
        let mut selected = Vec::new();
        if !spectate && let Some(acu) = world.commander_of(human_army) {
            selected.push(acu.id);
        }
        let mut recorder = crate::savegame::MatchRecorder::default();
        for ai in &ais {
            recorder.ai_event(world.tick(), ai.army, true);
        }
        let mut stats = crate::stats::ScoreSampler::default();
        stats.prime(&world);
        let challenge = world
            .mission_source()
            .and_then(|src| crate::challenge::Challenge::from_source(&src).ok())
            .map(std::sync::Arc::new);
        let achievements = (!spectate && world.tick() == 0).then(|| {
            let mut t = crate::achievements::Tracker::new(
                human_army,
                crate::replay::SessionKind::for_mission(world.mission_source().as_deref()),
            );
            t.observe(&world);
            t
        });
        let mut alerts = crate::hud_alerts::AlertFeed::default();
        alerts.prime(&world, human_army);
        let mut notifications = crate::notifications::NotificationQueue::default();
        notifications.prime(&world);
        Self {
            achievements,
            achievements_done: false,
            challenge,
            challenge_result: None,
            toasts: Vec::new(),
            toast_seen: 0,
            playtest: Default::default(),
            fog_memory: Default::default(),
            signoff: None,
            ally_popover: None,
            notifications,
            notif_history_open: false,
            top_bar: Default::default(),
            alerts,
            world,
            ais,
            human_army,
            spectate,
            fog_of_war: false,
            selected,
            build_mode: None,
            attack_move_mode: false,
            paused: false,
            speed: speed.clamp(1, 8),
            muted: false,
            audio: Default::default(),
            hover_world: None,
            drag_box_world: None,
            // Phase 142 (H-20): no debug-style key strip in the default view;
            // the banner only carries transient match messages. Keys live in
            // Options → Keys and in tooltips.
            status_banner: if spectate { "Spectating — F1 to take control".to_string() } else { String::new() },
            replay: None,
            ui: crate::controls::UiState::default(),
            net: None,
            exit_at_match_end: false,
            recorder: Some(recorder),
            load: None,
            stats,
            chat: Default::default(),
            menu: Default::default(),
            end_shown: false,
            auto_record: !crate::savegame::recording_disabled(),
            decals: Default::default(),
            wakes: Default::default(),
            trees: Default::default(),
            interp: Default::default(),
            pending: Default::default(),
            latency_probe: Default::default(),
            caster: Default::default(),
            hud_cache: Default::default(),
            hud_motion: Default::default(),
            sim_async: Default::default(),
        }
    }

    pub fn new_replay(world: Skirmish, replay: Replay, speed: u32) -> Self {
        let ui = crate::controls::UiState::for_replay(&world);
        let mut stats = crate::stats::ScoreSampler::default();
        stats.prime(&world);
        let challenge = world
            .mission_source()
            .and_then(|src| crate::challenge::Challenge::from_source(&src).ok())
            .map(std::sync::Arc::new);
        Self {
            achievements: None,
            achievements_done: true,
            challenge,
            challenge_result: None,
            toasts: Vec::new(),
            toast_seen: 0,
            playtest: Default::default(),
            fog_memory: Default::default(),
            signoff: None,
            ally_popover: None,
            notifications: Default::default(),
            notif_history_open: false,
            top_bar: Default::default(),
            alerts: Default::default(),
            world,
            ais: Vec::new(),
            human_army: 0,
            spectate: true,
            fog_of_war: false,
            selected: Vec::new(),
            build_mode: None,
            attack_move_mode: false,
            paused: false,
            speed: speed.clamp(1, 8),
            muted: false,
            audio: Default::default(),
            hover_world: None,
            drag_box_world: None,
            status_banner: format!("REPLAY ({} cmds)", replay.commands.len()),
            replay: Some((replay, 0)),
            ui,
            net: None,
            exit_at_match_end: false,
            recorder: None,
            load: None,
            stats,
            chat: Default::default(),
            menu: Default::default(),
            end_shown: false,
            auto_record: false,
            decals: Default::default(),
            wakes: Default::default(),
            trees: Default::default(),
            interp: Default::default(),
            pending: Default::default(),
            latency_probe: Default::default(),
            caster: Default::default(),
            hud_cache: Default::default(),
            hud_motion: Default::default(),
            sim_async: Default::default(),
        }
    }

    /// Interpolated horizontal world position `(x, z)` in meters for unit `u` on this render frame.
    #[inline]
    pub fn unit_visual_xz(&self, u: &crate::skirmish::Unit) -> (f32, f32) {
        self.interp.borrow().unit_visual_xz(u)
    }

    /// Issues a local human player command into the simulation while synchronously recording
    /// client-side visual/audio feedback (markers, queued paths, persistent build ghosts, unit acks).
    pub fn issue_local(&mut self, cmd: Command) {
        let now = self.ui.now_secs();
        self.pending.record_command(&self.world, self.human_army, &cmd, now);
        // Phase 173: per-order UI sound on top of the unit ack (FAF toggle).
        if crate::settings::faf_order_feedback() {
            self.ui_sound(crate::ui_parity::UiSound::Click);
        }
        self.world.issue(self.human_army, cmd);
    }

    /// Phase 156: replaces the session's AI armies at match start and records them as the
    /// AIs from this tick (saves rebuild exactly these, with their difficulty / personality).
    pub fn set_ais(&mut self, ais: Vec<ScriptedAi>) {
        self.finish_sim_job();
        self.sim_async.invalidate_ais();
        let tick = self.world.tick();
        if let Some(rec) = self.recorder.as_mut() {
            rec.ai_events.retain(|e| e.0 != tick);
            for ai in &ais {
                rec.ai_event(tick, ai.army, true);
            }
        }
        self.ais = ais;
    }

    pub fn toggle_spectate(&mut self) {
        if self.replay.is_some() {
            return;
        }
        // Issue #39: the authoritative AI roster is on the sim worker while a tick runs.
        self.finish_sim_job();
        self.sim_async.invalidate_ais();
        self.spectate = !self.spectate;
        let tick = self.world.tick();
        if self.spectate {
            if !self.ais.iter().any(|ai| ai.army == self.human_army) {
                self.ais.push(ScriptedAi::new(self.human_army));
                self.ais.sort_by_key(|ai| ai.army);
                if let Some(rec) = self.recorder.as_mut() {
                    rec.ai_event(tick, self.human_army, true);
                }
            }
            self.build_mode = None;
            self.attack_move_mode = false;
            self.status_banner = "AI assisting Army 0 (F1 to take back control)".to_string();
        } else {
            if self.ais.iter().any(|ai| ai.army == self.human_army)
                && let Some(rec) = self.recorder.as_mut()
            {
                rec.ai_event(tick, self.human_army, false);
            }
            self.ais.retain(|ai| ai.army != self.human_army);
            self.caster.pov = None;
            self.status_banner = "Manual command active".to_string();
        }
    }

    /// Whether the window loop should advance the simulation right now. Networked matches
    /// always run (the lockstep core applies synchronized pauses); single player stops for
    /// the pause key, modal menus and pending loads.
    pub fn sim_active(&self) -> bool {
        if self.world.result().is_some() || self.loading() {
            return false;
        }
        if self.net.is_some() {
            return true;
        }
        // Phase 147: single player pauses while the playtest note is typed
        // (multiplayer above keeps running).
        !self.paused && !self.menu.blocks_sim() && !self.playtest.typing()
    }

    /// `Space` / HUD pause button: local pause in single player, synchronized pause request
    /// in networked matches.
    pub fn toggle_pause(&mut self) {
        if let Some(net) = self.net.clone() {
            let want = !net.is_paused();
            match net.request_pause(want) {
                Ok(()) => self.status_banner = if want { "PAUSE REQUESTED" } else { "RESUME REQUESTED" }.to_string(),
                Err(e) => self.chat.system(&e.to_uppercase()),
            }
            return;
        }
        self.paused = !self.paused;
    }

    /// `+`/`-`: local speed, or a host-only synchronized speed request when networked.
    pub fn change_speed(&mut self, faster: bool) {
        let target = if faster { self.speed * 2 } else { self.speed / 2 }.clamp(1, self.max_speed());
        if let Some(net) = self.net.clone() {
            match net.request_speed(target) {
                Ok(()) => self.status_banner = format!("SPEED {target}X REQUESTED"),
                Err(e) => self.chat.system(&e.to_uppercase()),
            }
            return;
        }
        self.speed = target;
    }

    /// SEB-67: what a score-table REPORT chip does (same as the lobby REPORT
    /// button): the score screen closes and the chat input becomes the report
    /// form (`/report NAME`, category + note, Enter).
    pub fn start_player_report(&mut self, army: crate::skirmish::ArmyId) {
        let name = self.world.army(army).map(|a| a.name.clone()).unwrap_or_else(|| format!("ARMY {army}"));
        self.menu = hud::MatchMenu::None;
        self.chat.open(false);
        if let Some(inp) = &mut self.chat.input {
            inp.text = format!("/report {name} ");
        }
        let hint = crate::loc::tr(
            "ui.lobby.report_hint",
            "Report {name}: add a category (harassment, cheating, offensive-name, spam, griefing, other) and a note, then Enter. /block {name} hides their chat and stops their invites.",
        );
        self.chat.system(&hint.replace("{name}", &name));
    }

    /// Sends queued chat lines: over the network when connected, else echoed locally.
    pub fn flush_local_chat(&mut self) {
        if self.net.is_some() {
            return;
        }
        let name = self.world.army(self.human_army).map(|a| a.name.clone()).unwrap_or_else(|| "YOU".to_string());
        for (allies, text) in std::mem::take(&mut self.chat.outbox) {
            self.chat.push(Some(self.human_army), &name, &text, allies);
        }
    }

    /// True once the match is over for this player (victory/defeat/draw) and the score
    /// screen has not been shown yet.
    pub fn end_of_game_due(&self) -> bool {
        if self.end_shown || self.is_replay() || self.loading() {
            return false;
        }
        self.world.result().is_some()
            || (!self.spectate && self.world.army(self.human_army).is_some_and(|a| a.defeated))
            // SEB-40: a tick-limit draw ends the match with no sim result.
            || self.net.as_ref().is_some_and(|n| n.match_done())
    }

    /// Single-player bookkeeping around one `world.step()`: record the commands about to be
    /// applied (all sources), step, then checkpoint + score sampling.
    fn step_recorded(&mut self) {
        let counts = match self.recorder.as_mut() {
            Some(rec) => rec.record_pending(&self.world),
            None => Vec::new(),
        };
        if let Some(t) = self.achievements.as_mut() {
            for (a, c) in self.world.pending_view() {
                t.command(*a, c);
            }
        }
        self.world.step();
        if let Some(t) = self.achievements.as_mut() {
            t.observe(&self.world);
        }
        if let Some(rec) = self.recorder.as_mut() {
            rec.after_step(&self.world);
        }
        self.stats.observe(&self.world, &counts);
    }

    /// Phase 267: feed the one notification queue (alerts, asks, gifts, ally
    /// damage, build done, network and status) and play per-kind sounds.
    pub fn sync_notifications(&mut self) {
        let read_only = self.spectate || self.replay.is_some();
        self.notifications.read_only = read_only;
        let tick = self.world.tick();
        let mut new_kinds = self.notifications.sync_alerts(&self.alerts, tick);
        new_kinds.extend(self.notifications.observe_world(&self.world, self.human_army, read_only));
        if !self.spectate {
            let banner = self.status_banner.clone();
            if self.notifications.push_status(tick, banner) {
                new_kinds.push(crate::notifications::NotifKind::Status);
            }
        }
        if let Some(net) = &self.net {
            let text = net.failure_banner().or_else(|| net.reconnect_banner());
            match text {
                Some(text) => {
                    if self.notifications.push_network(tick, text) {
                        new_kinds.push(crate::notifications::NotifKind::Network);
                    }
                }
                None => self.notifications.reset_network(),
            }
        }
        self.notifications.prune(tick);
        if !read_only {
            let settings = crate::settings::effective();
            for kind in new_kinds {
                if kind.sound_enabled(&settings) {
                    self.ui_sound(kind.sound());
                }
            }
        }
    }

    pub fn step_sim(&mut self) {
        if self.world.result().is_some() {
            return;
        }
        if self.loading() {
            return;
        }
        if let Some(net) = self.net.clone() {
            let _p = crate::profiler::scope("net.step_session");
            net.step_session(self);
            self.alerts.observe(&self.world, self.human_army, self.spectate);
            self.sync_notifications();
            let now = self.ui.now_secs();
            self.pending.reconcile(&self.world, true, now);
            return;
        }
        if let Some((ref rep, ref mut cursor)) = self.replay {
            if self.world.tick() >= rep.final_tick {
                self.paused = true;
                return;
            }
            let t = self.world.tick();
            let mut counts: Vec<(ArmyId, u32)> = Vec::new();
            while *cursor < rep.commands.len() && rep.commands[*cursor].tick == t {
                let rc = &rep.commands[*cursor];
                self.world.issue(rc.army, rc.command.clone());
                crate::stats::count_action(&mut counts, rc.army);
                *cursor += 1;
            }
            self.world.step();
            // Phase 72: replays feed the caster graphs too (read-only on the world).
            self.stats.observe(&self.world, &counts);
            self.sync_notifications();
            self.selected.retain(|id| self.world.unit(*id).is_some());
            return;
        }
        {
            let _p = crate::profiler::scope("ai.think");
            for ai in &mut self.ais {
                ai.think(&mut self.world);
            }
        }
        self.step_recorded();
        self.alerts.observe(&self.world, self.human_army, self.spectate);
        self.sync_notifications();
        self.selected.retain(|id| self.world.unit(*id).is_some());
        let now = self.ui.now_secs();
        self.pending.reconcile(&self.world, false, now);
    }

    /// World-space pick retained for headless callers; the windowed path uses the
    /// Phase 143 screen-space pick (`controls::pick_unit_screen`).
    #[allow(dead_code)]
    pub fn select_at(&mut self, world_xz: (i64, i64), additive: bool, pick_radius: i64) {
        let hit = self.world.unit_at(world_xz, pick_radius, Some(self.human_army), None);
        if !additive {
            self.selected.clear();
        }
        if let Some(id) = hit
            && !self.selected.contains(&id)
        {
            self.selected.push(id);
        }
    }

    pub fn select_box(&mut self, a: (i64, i64), b: (i64, i64), additive: bool) {
        self.select_box_ex(a, b, additive, false);
    }

    /// Phase 173: `alt` keeps everything; FAF smart select drops engineers/ACU.
    pub fn select_box_ex(&mut self, a: (i64, i64), b: (i64, i64), additive: bool, alt: bool) {
        // Phase 143: a unit is caught when any part of its selection volume overlaps
        // the box (FA), not only its centre.
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
        let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
        let mut hits: Vec<UnitId> = self
            .world
            .units()
            .filter(|u| u.army == self.human_army && u.carried_by.is_none())
            .filter(|u| {
                let (hx, hz) = if u.role.is_structure() {
                    u.half_extents
                } else {
                    self.world
                        .catalog()
                        .get(&u.type_id)
                        .map(|t| (t.selection_size[0] / 2, t.selection_size[1] / 2))
                        .unwrap_or((u.radius, u.radius))
                };
                u.pos.x + hx >= x0 && u.pos.x - hx <= x1 && u.pos.y + hz >= y0 && u.pos.y - hz <= y1
            })
            .map(|u| u.id)
            .collect();
        if !alt {
            let has_mobile_or_acu = hits.iter().any(|id| self.world.unit(*id).is_some_and(|u| !u.role.is_structure()));
            if has_mobile_or_acu {
                hits.retain(|id| self.world.unit(*id).is_some_and(|u| !u.role.is_structure()));
            }
            hits = crate::interaction173::smart_filter(&self.world, hits, crate::settings::faf_smart_select(), false);
        }
        // O(N) selection update: avoids O(N^2) contains() hitch when box-selecting 2,000+ units.
        if !additive {
            self.selected = hits;
        } else if self.selected.len() + hits.len() > 16 {
            let mut seen: std::collections::HashSet<UnitId> = self.selected.iter().copied().collect();
            for id in hits {
                if seen.insert(id) {
                    self.selected.push(id);
                }
            }
        } else {
            for id in hits {
                if !self.selected.contains(&id) {
                    self.selected.push(id);
                }
            }
        }
    }

    /// Phase 154: the window lost focus (alt-tab, a click into another window). Button and
    /// key releases that happen elsewhere never reach us, so drags and held modifiers end
    /// here instead of following the cursor once the player comes back.
    pub(crate) fn release_input_on_focus_loss(&mut self) {
        self.drag_box_world = None;
        self.ui.lmb_down_world = None;
        self.ui.build_drag = None;
        self.ui.build_drag_shift = false;
        self.ui.ctrl_held = false;
        self.ui.shift_held = false;
        self.ui.alt_held = false;
        if let Some(r) = self.ui.replay.as_mut() {
            r.dragging = false;
        }
    }

    pub fn select_commander(&mut self) {
        self.selected.clear();
        if let Some(acu) = self.world.commander_of(self.human_army) {
            self.selected.push(acu.id);
        }
    }

    pub fn select_factories(&mut self) {
        self.selected =
            self.world.units().filter(|u| u.army == self.human_army && u.role == Role::Factory).map(|u| u.id).collect();
    }

    pub fn select_army(&mut self) {
        self.selected =
            self.world.units().filter(|u| u.army == self.human_army && u.role == Role::Mobile).map(|u| u.id).collect();
    }

    pub fn issue_left_click_action(&mut self, world_xz: (i64, i64), queue: bool, pick_radius: i64) -> bool {
        if self.handle_left_click_unload(world_xz, queue) {
            return true;
        }
        if self.handle_left_click_order(world_xz, queue, pick_radius) {
            return true;
        }
        if self.place_template(world_xz, queue) {
            return true;
        }
        if let Some(ref btype) = self.build_mode.clone() {
            let Some(builder_id) = self.builder_for(btype) else {
                self.build_mode = None;
                self.status_banner = "No builder alive".to_string();
                return true;
            };
            let target_role = self.world.catalog().get(btype).map(|t| t.role);
            let target = if target_role == Some(Role::Extractor) {
                match self.world.snap_extractor(world_xz.0, world_xz.1) {
                    Some((_, p)) => p,
                    None => {
                        self.status_banner = "No free mass point nearby".to_string();
                        return true;
                    }
                }
            } else if target_role == Some(Role::Hydro) {
                match self.world.snap_hydro(world_xz.0, world_xz.1) {
                    Some((_, p)) => p,
                    None => {
                        self.status_banner = "No free hydrocarbon point nearby".to_string();
                        return true;
                    }
                }
            } else {
                // Phase 60: clicking directly on a compatible anchor (mex, fabricator, pgen)
                // fills all free flush neighbour slots in one "ring" click.
                if let Some(anchor) = self.adjacency_hover_anchor(world_xz, btype) {
                    return self.queue_adjacency_ring(anchor, btype, queue);
                }
                let snapped = self.snap_single_build_pos(btype, world_xz);
                if !self.world.site_is_free(btype, snapped.0, snapped.1) {
                    self.status_banner = "Blocked build site".to_string();
                    return true;
                }
                snapped
            };
            self.issue_local(Command::Build {
                builder: builder_id,
                unit_type: btype.clone(),
                x: target.0,
                y: target.1,
                queue,
            });
            // Phase 23: the other selected builders assist the primary one.
            let helpers: Vec<UnitId> = self.selected_builders().into_iter().filter(|&b| b != builder_id).collect();
            if !helpers.is_empty() {
                self.issue_local(Command::Assist { units: helpers, target: builder_id, queue: true });
            }
            self.status_banner = format!("Ordered build: {btype}");
            if !queue {
                self.build_mode = None;
            }
            return true;
        }

        if self.attack_move_mode {
            let units = self.selected_mobiles();
            let enemy = self.world.unit_at(world_xz, pick_radius, None, Some(self.human_army));
            if let (false, Some(target)) = (units.is_empty(), enemy) {
                self.issue_local(Command::Attack { units, target, queue });
                self.status_banner = format!("Attack target #{target}");
            } else if !units.is_empty() {
                self.issue_local(Command::AttackMove { units, x: world_xz.0, y: world_xz.1, queue });
                self.status_banner = "Attack-move ordered".to_string();
            }
            if !queue {
                self.attack_move_mode = false;
            }
            return true;
        }

        false
    }

    pub fn issue_right_click(&mut self, world_xz: (i64, i64), queue: bool, pick_radius: i64) {
        if self.build_mode.is_some() || self.attack_move_mode || self.ui.unload_mode || self.ui.order_mode.is_some() {
            self.build_mode = None;
            self.clear_order_mode();
            self.status_banner = "Cancelled active mode".to_string();
            return;
        }
        if self.selected.is_empty() {
            return;
        }

        let mut factories = Vec::new();
        let mut mobiles = Vec::new();
        let mut builders = Vec::new();
        for &id in &self.selected {
            let Some(u) = self.world.unit(id) else {
                continue;
            };
            if u.army != self.human_army {
                continue;
            }
            if u.role == Role::Factory {
                factories.push(id);
            }
            if u.speed > 0 {
                mobiles.push(id);
            }
            if u.role.is_builder() {
                builders.push(id);
            }
        }

        if mobiles.is_empty() && !factories.is_empty() {
            for f in factories {
                self.issue_local(Command::Rally { factory: f, x: world_xz.0, y: world_xz.1 });
            }
            self.status_banner = "Factory rally point updated".to_string();
            return;
        }

        if let Some(target) = self.world.unit_at(world_xz, pick_radius, None, Some(self.human_army)) {
            self.issue_local(Command::Attack { units: mobiles, target, queue });
            self.status_banner = format!("Attack target #{target}");
            return;
        }

        if self.handle_right_click_board(world_xz, queue, pick_radius) {
            return;
        }
        if self.handle_right_click_dock(world_xz, queue, pick_radius) {
            return;
        }

        if !builders.is_empty() {
            if let Some((ally_id, ally_hp, ally_max_hp, ally_role)) = self
                .world
                .unit_at(world_xz, pick_radius, Some(self.human_army), None)
                .and_then(|id| self.world.unit(id))
                .map(|u| (u.id, u.hp, u.max_hp, u.role))
            {
                if ally_hp < ally_max_hp {
                    self.issue_local(Command::Repair { units: builders, target: ally_id, queue });
                    self.status_banner = format!("Repairing #{ally_id}");
                    return;
                } else if ally_role == Role::Factory || ally_role.is_builder() {
                    self.issue_local(Command::Assist { units: builders, target: ally_id, queue });
                    self.status_banner = format!("Assisting #{ally_id}");
                    return;
                }
            }
            if let Some((_, wp)) = self.world.wreck_at(world_xz, pick_radius + 4 * SCALE) {
                self.issue_local(Command::Reclaim { units: builders, x: wp.0, y: wp.1, queue });
                self.status_banner = "Reclaiming wreck".to_string();
                return;
            }
        }

        self.issue_local(Command::Move { units: mobiles, x: world_xz.0, y: world_xz.1, queue });
        self.status_banner = "Move ordered".to_string();
    }

    pub fn trigger_build_mode(&mut self, role: Role) {
        let Some(f) = self.world.faction(self.human_army).cloned() else {
            return;
        };
        let tid = match role {
            Role::Factory => f.factory,
            Role::Extractor => f.extractor,
            Role::Generator => f.generator,
            Role::PointDefense => f.point_defense,
            Role::Radar => f.radar,
            _ => return,
        };
        self.attack_move_mode = false;
        self.ui.unload_mode = false;
        self.build_mode = Some(tid.clone());
        self.status_banner = format!("Place {tid} (LMB place/ring, drag = row, Shift queue, RMB cancel)");
    }

    pub fn trigger_produce_engineer(&mut self, count: u32) {
        let Some(f) = self.world.faction(self.human_army).cloned() else {
            return;
        };
        self.trigger_produce_type(f.engineer, count);
    }

    pub fn trigger_produce(&mut self, slot: usize, count: u32) {
        let Some(f) = self.world.faction(self.human_army).cloned() else {
            return;
        };
        let Some(utype) = f.land_units.get(slot).cloned() else {
            return;
        };
        self.trigger_produce_type(utype, count);
    }

    fn trigger_produce_type(&mut self, utype: String, count: u32) {
        let mut factories: Vec<UnitId> = self
            .selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && u.role == Role::Factory))
            .collect();
        if factories.is_empty() {
            factories = self
                .world
                .units()
                .filter(|u| u.army == self.human_army && u.role == Role::Factory)
                .map(|u| u.id)
                .collect();
        }
        if factories.is_empty() {
            self.status_banner = "No Land Factory built yet (press B to build)".to_string();
            return;
        }
        for fid in &factories {
            self.issue_local(Command::Produce { factory: *fid, unit_type: utype.clone(), count });
        }
        self.status_banner = format!("Queued {count}x {utype}");
    }

    pub fn trigger_overcharge_nearest(&mut self) {
        let Some(acu) = self.world.commander_of(self.human_army) else {
            return;
        };
        let acu_id = acu.id;
        let acu_pos = (acu.pos.x, acu.pos.y);
        if let Some(target) = self.world.unit_at(acu_pos, 26 * SCALE, None, Some(self.human_army)) {
            self.issue_local(Command::Overcharge { unit: acu_id, target });
            self.status_banner = format!("OVERCHARGE -> #{target}!");
        } else {
            self.status_banner = "No enemy in Overcharge range".to_string();
        }
    }

    pub fn trigger_stop(&mut self) {
        self.build_mode = None;
        self.attack_move_mode = false;
        self.ui.unload_mode = false;
        if !self.selected.is_empty() {
            let units = self.selected.clone();
            self.issue_local(Command::Stop { units });
            self.status_banner = "Stopped selected units".to_string();
        }
    }

    /// Phase 195: opens the team-share panel (closes it when open).
    pub fn toggle_share_panel(&mut self) {
        self.ally_popover = None;
        let open = matches!(self.menu, hud::MatchMenu::TeamShare(_));
        self.menu = if open { hud::MatchMenu::None } else { hud::MatchMenu::TeamShare(Default::default()) };
        self.ui_sound(if open { crate::ui_parity::UiSound::MenuClose } else { crate::ui_parity::UiSound::MenuOpen });
    }

    /// Phase 195: sets the player's share to `to` (players only; observers / replays read).
    pub fn set_share(&mut self, to: ArmyId, resource: u8, pct: u8) {
        if hud::share_viewer(self).is_none() {
            return;
        }
        let cur = self.world.team_shares().pct_of(self.human_army, to, resource);
        if cur != pct {
            self.issue_local(Command::SetShare { to, resource, pct });
            self.ui_sound(crate::ui_parity::UiSound::Economy);
        }
    }

    /// Phase 195: a key while the share panel is open; `true` when the panel used it.
    pub fn share_panel_key(&mut self, key: crate::team_share_ui::ShareKey) -> bool {
        let view = crate::team_share_ui::ShareView::compute(&self.world, hud::share_viewer(self));
        let hud::MatchMenu::TeamShare(panel) = &mut self.menu else {
            return false;
        };
        match crate::team_share_ui::on_key(panel, &view, key) {
            Some(Command::SetShare { to, resource, pct }) => self.set_share(to, resource, pct),
            Some(Command::Gift { to, mass, energy }) => self.share_gift(to, [mass, energy]),
            Some(Command::Ask { resource, amount }) => self.share_ask(resource, amount),
            Some(Command::GiveUnits { to, .. }) => self.share_units(to),
            _ => {}
        }
        true
    }

    /// Phase 260: a one-off gift `[mass, energy]` (milli) to ally `to` (players only).
    pub fn share_gift(&mut self, to: ArmyId, amount: [i64; 2]) {
        if hud::share_viewer(self).is_none() || amount.iter().all(|&v| v <= 0) {
            return;
        }
        self.issue_local(Command::Gift { to, mass: amount[0].max(0), energy: amount[1].max(0) });
        self.ui_sound(crate::ui_parity::UiSound::Economy);
    }

    /// Phase 260: opens (amount > 0) or withdraws (0) the player's ask for `resource`.
    pub fn share_ask(&mut self, resource: u8, amount: i64) {
        if hud::share_viewer(self).is_none() {
            return;
        }
        self.issue_local(Command::Ask { resource, amount: amount.max(0) });
        self.ui_sound(crate::ui_parity::UiSound::Economy);
    }

    /// Phase 260: gives the selected units (not the commander) to ally `to`.
    pub fn share_units(&mut self, to: ArmyId) {
        let units = hud::share_selected_units(self);
        if units.is_empty() || !self.world.may_share_with(self.human_army, to) {
            return;
        }
        self.issue_local(Command::GiveUnits { units, to });
        self.selected.retain(|id| self.world.unit(*id).is_some_and(|u| u.role == crate::skirmish::Role::Commander));
        self.ui_sound(crate::ui_parity::UiSound::Economy);
    }

    pub fn trigger_hud_action(&mut self, action: HudAction, shift: bool) {
        let count = crate::interaction173::modifier_count(shift, self.ui.ctrl_held);
        match action {
            HudAction::BuildFactory => self.trigger_build_mode(Role::Factory),
            HudAction::BuildExtractor => self.trigger_build_mode(Role::Extractor),
            HudAction::BuildGenerator => self.trigger_build_mode(Role::Generator),
            HudAction::BuildPointDefense => self.trigger_build_mode(Role::PointDefense),
            HudAction::BuildRadar => self.trigger_build_mode(Role::Radar),
            HudAction::ProduceEngineer => self.trigger_produce_engineer(count),
            HudAction::ProduceTank => self.trigger_produce(0, count),
            HudAction::ProduceBot => self.trigger_produce(1, count),
            HudAction::ProduceArtillery => self.trigger_produce(2, count),
            HudAction::AttackMove => {
                self.build_mode = None;
                self.ui.unload_mode = false;
                self.ui.order_mode = None;
                self.attack_move_mode = !self.attack_move_mode;
                self.status_banner = if self.attack_move_mode {
                    "Attack: LMB enemy = attack, ground = attack-move".to_string()
                } else {
                    "Cancelled Attack-Move".to_string()
                };
            }
            HudAction::Stop => self.trigger_stop(),
            HudAction::TogglePause => self.toggle_pause(),
            HudAction::ToggleFog => {
                self.fog_of_war = !self.fog_of_war;
                self.status_banner = if self.fog_of_war {
                    "Fog of War + Radar Intel ON".to_string()
                } else {
                    "Full Map Reveal ON".to_string()
                };
            }
            HudAction::ToggleAi => self.toggle_spectate(),
            // Phase 174: first-time hint card buttons.
            HudAction::HintOk => self.ui.hints.dismiss(),
            HudAction::HintsOff => {
                self.ui.hints.turn_off();
                self.persist_hints();
            }
            HudAction::TeamShare => self.toggle_share_panel(),
            // Phase 266: the ally strip and its popover (players only; observers read-only).
            HudAction::AllyStrip(army) => {
                if hud::share_viewer(self).is_some() {
                    self.ally_popover = if self.ally_popover == Some(army) { None } else { Some(army) };
                }
            }
            HudAction::AllyGift { to, resource, amount } => {
                if let Some(Command::Gift { mass, energy, .. }) =
                    (crate::ally_strip::PopAction::Gift { to, resource, amount }).command()
                {
                    self.share_gift(to, [mass, energy]);
                }
                self.ally_popover = None;
            }
            HudAction::AllyUnits { to } => {
                self.share_units(to);
                self.ally_popover = None;
            }
            HudAction::AllyShare { to, resource, pct } => self.set_share(to, resource, pct),
            HudAction::AllyMore => {
                self.ally_popover = None;
                if !matches!(self.menu, hud::MatchMenu::TeamShare(_)) {
                    self.toggle_share_panel();
                }
            }
            HudAction::AllyClose => self.ally_popover = None,
            HudAction::IdleEngineer => {
                self.cycle_idle_engineer();
            }
            HudAction::UnloadTransport => self.trigger_unload_mode(),
            HudAction::ToggleRepeat => self.trigger_toggle_repeat(),
            // Phase 198: K opens / closes the panel (or installs the row chosen with
            // Shift+K); it no longer starts an enhancement on its own.
            HudAction::EnhanceNext => self.upgrades_key(shift),
            HudAction::ToggleUpgrades => self.toggle_upgrades(),
            HudAction::EnhRemove(idx) => self.remove_enhancement_row(idx as usize),
            HudAction::EnhCancel(idx) => self.cancel_enhance_row(idx as usize),
            HudAction::ToggleShield => self.trigger_toggle_shield(),
            HudAction::Order(kind) => self.trigger_order(kind),
            HudAction::CardItem(idx) => self.trigger_card_item(idx as usize, shift, false),
            HudAction::CardTab(t) => self.set_card_tab(t),
            HudAction::CardGroup(g) => self.set_card_group(g),
            HudAction::CardPage => self.next_card_page(),
            HudAction::QueueItem(idx) => self.trigger_queue_cancel(idx as usize, shift),
            HudAction::Upgrade => self.trigger_upgrade(),
            HudAction::EnhanceRow(idx) => self.trigger_enhance_row(idx as usize),
            HudAction::SelGroup(idx) => self.trigger_sel_group(idx as usize, shift, self.ui.ctrl_held),
            HudAction::EnhQueueItem(idx) => {
                if let Some((unit, _)) = self.enhancement_panel() {
                    self.cancel_enhancement(unit, idx as usize);
                }
            }
            // Phase 172: economy rate/stored toggle, score pod collapse, idle counters, alert jump.
            HudAction::ToggleEconMass => {
                self.top_bar.mass_mode = self.top_bar.mass_mode.toggle();
                self.ui_sound(crate::ui_parity::UiSound::Economy);
            }
            HudAction::ToggleEconEnergy => {
                self.top_bar.energy_mode = self.top_bar.energy_mode.toggle();
                self.ui_sound(crate::ui_parity::UiSound::Economy);
            }
            HudAction::ToggleScorePod => {
                self.top_bar.score_collapsed = !self.top_bar.score_collapsed;
                self.ui_sound(if self.top_bar.score_collapsed {
                    crate::ui_parity::UiSound::ScoreClose
                } else {
                    crate::ui_parity::UiSound::ScoreOpen
                });
            }
            HudAction::IdleEngineersClick => {
                self.select_idle_engineers(shift);
            }
            HudAction::IdleFactoriesClick => {
                self.select_idle_factories(shift);
            }
            HudAction::AlertItem(idx) => {
                let tick = self.world.tick();
                if let Some(entry) = self.notifications.visible(tick).get(idx as usize).cloned() {
                    if let Some(pos) = entry.world_pos {
                        self.top_bar.pending_camera_jump = Some(pos);
                    }
                    if entry.kind == crate::notifications::NotifKind::Idle {
                        self.select_idle_engineers(shift);
                    }
                }
            }
            HudAction::NotifGive(id) => {
                if let Some(n) = self.notifications.entries.iter().find(|e| e.id == id).cloned() {
                    if let Some(crate::notifications::NotifAction::Give { to, resource, amount }) =
                        n.actions(self.notifications.read_only).into_iter().next()
                    {
                        let amount = if amount > 0 {
                            amount
                        } else {
                            crate::team_share_ui::ShareView::compute(&self.world, hud::share_viewer(self))
                                .rows
                                .iter()
                                .find(|r| r.army == to)
                                .map_or(n.amount, |r| r.gift[(resource & 1) as usize])
                        };
                        if amount > 0 {
                            let (mass, energy) = if resource == 0 { (amount, 0) } else { (0, amount) };
                            self.share_gift(to, [mass, energy]);
                        }
                    }
                    self.notifications.dismiss(id);
                }
            }
            HudAction::NotifThank(id) => {
                self.notifications.dismiss(id);
                self.ui_sound(crate::ui_parity::UiSound::Economy);
            }
            HudAction::NotifDismiss(id) => self.notifications.dismiss(id),
            HudAction::NotifHistory => self.notif_history_open = !self.notif_history_open,
        }
    }

    /// Right-click on a HUD element (card entry: dequeue one, queue entry: cancel one).
    /// Returns `true` if the element reacts to RMB.
    pub fn trigger_hud_secondary(&mut self, action: HudAction, shift: bool) -> bool {
        match action {
            HudAction::CardItem(idx) => {
                self.trigger_card_item(idx as usize, shift, true);
                true
            }
            HudAction::QueueItem(idx) => {
                // Phase 173: Alt+RMB on a queue entry = drag reorder (split out).
                if self.ui.alt_held {
                    self.try_reorder_queue(idx as usize, idx as usize);
                } else {
                    self.trigger_queue_cancel(idx as usize, shift);
                }
                true
            }
            // Phase 100: RMB on an enhancement row / queue entry cancels it.
            HudAction::EnhanceRow(idx) => {
                self.cancel_enhance_row(idx as usize);
                true
            }
            HudAction::EnhQueueItem(idx) => {
                if let Some((unit, _)) = self.enhancement_panel() {
                    self.cancel_enhancement(unit, idx as usize);
                }
                true
            }
            // Phase 172: RMB on idle counters cycles one unit and jumps the camera to it.
            HudAction::IdleEngineersClick => {
                if let Some(id) = self.cycle_idle_engineer()
                    && let Some(u) = self.world.unit(id)
                {
                    self.top_bar.pending_camera_jump = Some((u.pos.x, u.pos.y));
                }
                true
            }
            HudAction::IdleFactoriesClick => {
                self.cycle_idle_factory();
                true
            }
            _ => false,
        }
    }

    fn selected_mobiles(&self) -> Vec<UnitId> {
        self.selected
            .iter()
            .copied()
            .filter(|id| self.world.unit(*id).is_some_and(|u| u.army == self.human_army && u.speed > 0))
            .collect()
    }

    pub fn window_title(&self, map_name: &str) -> String {
        let secs = self.world.tick() / TICK_HZ;
        let time = format!("{:02}:{:02}", secs / 60, secs % 60);
        let speed_tag = if self.paused {
            "PAUSED".to_string()
        } else if self.spectate {
            format!("{}x AI", self.speed)
        } else {
            format!("{}x", self.speed)
        };
        let end_tag = match self.world.result() {
            Some(GameResult::Victory(a)) => format!(" | VICTORY: Army {a}"),
            Some(GameResult::Draw) => " | DRAW".to_string(),
            None => String::new(),
        };
        let Some(a) = self.world.army(self.human_army) else {
            return format!("{} — {map_name} [{time}]{end_tag}", crate::GAME_NAME);
        };
        format!(
            "{} — {map_name} [{time} {speed_tag}] | M {}/{} E {}/{} | Sel {}{end_tag}",
            crate::GAME_NAME,
            a.mass / SCALE,
            a.mass_cap / SCALE,
            a.energy / SCALE,
            a.energy_cap / SCALE,
            self.selected.len(),
        )
    }
}

// ---------------------------------------------------------------------------
// Colors, Instanced Unit Batches & Dynamic Overlays (Tracers, Projectiles, Icons)
// ---------------------------------------------------------------------------

/// Colour of `army` (sRGB, as the HUD draws it). Phase 140: every army of a match has its own
/// colour (see [`crate::readability::assign_army_colours`]); before, the colour followed the
/// faction, so mirror matches and content factions on army 1 showed two armies in one colour.
pub(crate) fn army_rgb(world: &Skirmish, army: ArmyId) -> [f32; 3] {
    army_palette(world)[usize::from(army & 7)]
}

/// Phase 140: the army colours of `world`'s match, cached per thread on the colour mode and the
/// (army, faction) list.
pub(crate) fn army_palette(world: &Skirmish) -> [[f32; 3]; 8] {
    use std::hash::{Hash, Hasher};
    let cb = crate::settings::colorblind();
    let cat = world.catalog();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cb.hash(&mut h);
    for a in world.armies() {
        a.id.hash(&mut h);
        cat.factions.get(a.faction).map(|f| f.key.as_str()).unwrap_or("").hash(&mut h);
    }
    let swap = AUDIT_SWAP_ARMY_COLOURS.load(std::sync::atomic::Ordering::Relaxed);
    swap.hash(&mut h);
    let key = h.finish();
    thread_local! {
        static CACHE: std::cell::Cell<Option<(u64, [[f32; 3]; 8])>> = const { std::cell::Cell::new(None) };
    }
    if let Some((k, p)) = CACHE.with(std::cell::Cell::get)
        && k == key
    {
        return p;
    }
    let mut p = crate::readability::army_palette(world, cb);
    if swap {
        p.swap(0, 1);
    }
    CACHE.with(|c| c.set(Some((key, p))));
    p
}

/// Phase 140: light model of a unit mesh, carried in the instance's `flags.y` (values `<= 0`
/// never trigger the alpha cutout, which tests `flags.y > 0.5`): `-1` = FA's `Insect` shader
/// (Cybran art: `2 * sunDiffuse` in `NormalMappedInsectPS`), `0` = FA's `ComputeLight`.
pub(crate) fn unit_light_model(catalog: &Catalog, type_id: &str) -> f32 {
    match crate::scene::shader_family(catalog.art_id(type_id)) {
        crate::scene::ShaderFamily::Insect => -1.0,
        _ => 0.0,
    }
}

/// Phase 140: team-mask strength of unit meshes (FA lerps the albedo fully to the army colour
/// where `SpecTeam.a` is set; was 0.85).
pub(crate) const TEAM_MASK_STRENGTH: f32 = 1.0;

/// Phase 140: instance tint of a unit mesh: the army colour converted to linear light (the
/// scene shaders light in linear space; the palette is sRGB like the HUD, so the raw values
/// rendered far paler than the scoreboard showed them) and the specular strength in `w`.
pub(crate) fn unit_team_tint(rgb: [f32; 3]) -> [f32; 4] {
    let lin = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    [lin(rgb[0]), lin(rgb[1]), lin(rgb[2]), 0.45]
}

/// A render setting held per thread: the thread that sets it ([`upload_frame_resources`], a
/// benchmark, `readability-audit`) is the one that builds the frame reading it, so parallel
/// renders and tests never see each other's value (`store` / `load` mirror the atomics these
/// were; the ordering is ignored).
pub(crate) struct ThreadSetting<T: Copy + 'static>(&'static std::thread::LocalKey<std::cell::Cell<T>>);

impl<T: Copy + 'static> ThreadSetting<T> {
    pub(crate) fn store(&self, v: T, _: std::sync::atomic::Ordering) {
        self.0.with(|c| c.set(v));
    }

    pub(crate) fn load(&self, _: std::sync::atomic::Ordering) -> T {
        self.0.with(|c| c.get())
    }
}

thread_local! {
    static VIEWPORT_H_CELL: std::cell::Cell<u32> = const { std::cell::Cell::new(1080) };
    static AUDIT_MASK_UNITS_CELL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static AUDIT_SWAP_ARMY_COLOURS_CELL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static AUDIT_HIDE_UNIT_OVERLAYS_CELL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Phase 140: height in pixels of the viewport the frame is built for (overlay pixel floors);
/// set by [`upload_frame_resources`].
pub(crate) static VIEWPORT_H: ThreadSetting<u32> = ThreadSetting(&VIEWPORT_H_CELL);

/// Sets the viewport height read by [`build_skirmish_render_frame`] when running headless benchmarks.
pub(crate) fn set_viewport_h_for_bench(height: u32) {
    VIEWPORT_H.store(height.max(1), std::sync::atomic::Ordering::Relaxed);
}

/// Phase 140: `farust readability-audit` draws unit meshes untextured magenta to find their
/// exact pixels.
pub(crate) static AUDIT_MASK_UNITS: ThreadSetting<bool> = ThreadSetting(&AUDIT_MASK_UNITS_CELL);

/// Phase 140: `farust readability-audit` swaps armies 1 and 2's colours to measure what the
/// team colour changes on each unit.
pub(crate) static AUDIT_SWAP_ARMY_COLOURS: ThreadSetting<bool> = ThreadSetting(&AUDIT_SWAP_ARMY_COLOURS_CELL);

/// Phase 140: `farust readability-audit` measures bare units (no health bars / selection
/// rings in its unit masks).
pub(crate) static AUDIT_HIDE_UNIT_OVERLAYS: ThreadSetting<bool> = ThreadSetting(&AUDIT_HIDE_UNIT_OVERLAYS_CELL);

fn army_color(world: &Skirmish, army: ArmyId) -> [f32; 4] {
    let c = army_rgb(world, army);
    [c[0], c[1], c[2], 0.45]
}

/// Wreck mesh placement `(origin, right, up, forward, scale)`: the settle / fall pose of
/// [`crate::render_prep::WreckView::pose`] on the drawn terrain. Phase 139: the wreck lies on the
/// terrain slope plus its resting tilt and sinks until no corner of its base hangs in the air
/// (also used by `farust ground-audit`).
pub(crate) fn wreck_placement(
    scmap: &ScMap,
    catalog: &Catalog,
    w: &crate::skirmish::Wreck,
    wt: &crate::render_prep::WreckTransform,
    mesh_half: Option<[f32; 2]>,
    zoom_boost: f32,
) -> ([f32; 3], [f32; 3], [f32; 3], [f32; 3], f32) {
    let scale = SCALE as f32;
    let (wx, wz) = (w.pos.x as f32 / scale, w.pos.y as f32 / scale);
    let wy = sample_terrain_y(scmap, wx, wz) + wt.dy;
    let yaw =
        wt.yaw.unwrap_or_else(|| ((w.id.wrapping_mul(2654435761) & 1023) as f32 / 1024.0) * std::f32::consts::TAU);
    let render_scale = zoom_boost * 1.10;
    // Phase 159: tilt and settle on the drawn mesh (FA scale), not the old footprint fit.
    let half = mesh_half
        .map(|h| h[0].max(h[1]))
        .unwrap_or_else(|| catalog.get(&w.type_id).map_or(0.8, |t| crate::render_prep::footprint_mesh_span(t) * 0.5))
        * render_scale;
    let (tp, tr) = crate::render_prep::ground_tilt(scmap, [wx, wz], yaw, [half, half]);
    let (l, up, fw) = crate::render_prep::ypr_basis(yaw, wt.pitch + tp, wt.roll + tr);
    // A falling air wreck (`dy > 0`) is checked against its resting height.
    let rest_y = wy - wt.dy.max(0.0) - 0.12 * render_scale;
    let hang = crate::render_prep::footprint_hang(scmap, [wx, rest_y, wz], l, fw, [half, half]).max(0.0);
    ([wx, wy - 0.12 * render_scale - hang, wz], l, up, fw, render_scale)
}

pub(crate) fn build_skirmish_render_frame(
    session: &PlaySession,
    scmap: &ScMap,
    meshes: &UnitMeshCache,
    camera: &OrbitCamera,
) -> (UnitDrawList, DynSegments) {
    build_skirmish_render_frame_ex(session, scmap, meshes, camera, &[])
}

/// [`build_skirmish_render_frame`] with this frame's shadow cascades (Phase 75): units inside a
/// cascade but off screen still get their bone palette sampled, so their shadows animate.
pub(crate) fn build_skirmish_render_frame_ex(
    session: &PlaySession,
    scmap: &ScMap,
    meshes: &UnitMeshCache,
    camera: &OrbitCamera,
    shadow_views: &[crate::gpu_cull::CullView],
) -> (UnitDrawList, DynSegments) {
    let _p = crate::profiler::scope("render.build_frame");
    // Phase 74: every candidate mesh instance with its cull sphere; culled on the GPU
    // (compute + indirect draws) or by `UnitDrawList::cpu_cull` with the same predicate.
    let mut batches = UnitDrawList::default();
    let mut verts = Vec::with_capacity(8192);
    let mut indices = Vec::with_capacity(16384);
    let scale = SCALE as f32;
    let zoom_boost = (camera.distance / 320.0).clamp(1.0, 3.2);
    // Phase 77: meshes dither out and strategic icons fade in over a camera-distance band
    // (`mesh_fade` is applied by the culler to icon-faded records, `icon_alpha` to the icons).
    // Phase 141: icons fade in at FA's `IconFadeInZoom` (130) and sit over the shrinking meshes
    // until those dither out (FA's look), so the hand-over has no gap and no pop.
    let (mesh_fade, _) = crate::mesh_lod::icon_fade(crate::mesh_lod::lod_distance(camera));
    let icon_alpha = crate::strategic_icons::icon_alpha(crate::mesh_lod::lod_distance(camera));
    let strategic_zoom = mesh_fade <= 0.0;
    let icons_on = icon_alpha > 0.0;
    let hover_unit = session.ui.hover_unit;
    let world = &session.world;
    let selected_set = &session.selected;
    let fow_viewer = session.fog_viewer();
    let alive: Vec<&crate::skirmish::Unit> = world.units().collect();
    {
        let _p = crate::profiler::scope("render.interp_sync");
        session.interp.borrow_mut().sync_world_with_alive_pooled(world, &alive, Some(meshes.living.render_pool()));
    }
    let interp = session.interp.borrow();
    {
        let _p = crate::profiler::scope("render.begin_frame");
        let vh = VIEWPORT_H.load(std::sync::atomic::Ordering::Relaxed) as f32;
        meshes.living.set_camera_view(camera, vh);
        meshes.living.begin_frame(world, &alive, &interp, scmap, fow_viewer, zoom_boost);
    }
    let frame_time = meshes.living.frame_time();
    // CPU frustum culling of unit/wreck mesh instances, bone poses and bars (generous margin so
    // shadows of units just off-screen still land in view).
    let frustum = viewer::Frustum::from_view_proj(&camera.view_proj_matrix());

    let mut army_colors = [[0.7, 0.7, 0.7, 0.85]; 8];
    for idx in 0..8usize {
        army_colors[idx] = army_color(world, idx as ArmyId);
    }
    let sel_lookup: Option<std::collections::HashSet<UnitId>> =
        (selected_set.len() > 8).then(|| selected_set.iter().copied().collect());
    let is_unit_selected = |id: UnitId| -> bool {
        if selected_set.is_empty() {
            false
        } else if let Some(ref set) = sel_lookup {
            set.contains(&id)
        } else {
            selected_set.contains(&id)
        }
    };

    // 1. Unclaimed mass deposit pads + emerald locator rings (Phase 74: rebuilt only when the
    //    claims (world stamp), the zoom boost or the map change; the first dynamic segment).
    {
        let key = (hud::WorldStamp::of(world), zoom_boost.to_bits(), std::ptr::from_ref(scmap) as usize);
        let mut cache = session.hud_cache.borrow_mut();
        let pads = cache.mass_pads(key, || {
            let (mut v, mut i) = (Vec::new(), Vec::new());
            for (idx, &(mx, mz)) in world.mass_points().iter().enumerate() {
                if world.mass_claim(idx).is_some() {
                    continue;
                }
                let wx = mx as f32 / scale;
                let wz = mz as f32 / scale;
                let wy = sample_terrain_y(scmap, wx, wz) + 0.10;
                let s = zoom_boost.sqrt();
                append_box_world(&mut v, &mut i, [wx, wy - 0.06, wz], 0.85 * s, 0.12, [0.018, 0.022, 0.028, 0.45]);
                append_ring(&mut v, &mut i, [wx, wy + 0.08, wz], 1.15 * s, 0.26 * s, [0.14, 0.86, 0.40, 0.22], 12);
            }
            (v, i)
        });
        verts.extend_from_slice(&pads.0);
        indices.extend_from_slice(&pads.1);
    }

    // 2. Reclaimable wrecks (charred real unit .scm meshes; box fallback in strategic zoom or missing type)
    //    Phase 74: parallel chunks in wreck order. Box fallbacks become their own dynamic
    //    segments right after the mass pads; mesh records use a chunk-local batch table and are
    //    appended + remapped in chunk order (same records, keys and draw order as a serial pass).
    let wreck_span = crate::profiler::scope("render.wrecks");
    #[derive(Default)]
    struct WreckChunk {
        verts: Vec<GpuVertex>,
        indices: Vec<u32>,
        keys: Vec<String>,
        records: Vec<crate::gpu_cull::CullRecord>,
    }
    let wrecks: Vec<&crate::skirmish::Wreck> = world.wrecks().collect();
    let tex_lookup = meshes.tex_lookup();
    // Phase 77: wrecks use their unit's LOD chain (looked up once per type, outside the pool).
    let wreck_lods: std::collections::HashMap<&str, Vec<(String, f32)>> = if strategic_zoom {
        Default::default()
    } else {
        wrecks
            .iter()
            .map(|w| w.type_id.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|t| Some((t, meshes.living.lod_levels(t)?)))
            .collect()
    };
    let wreck_chunks: Vec<WreckChunk> = meshes.living.with_wreck_view(|wv| {
        crate::render_prep::par_chunks(meshes.living.render_pool(), &wrecks, 256, |out: &mut WreckChunk, _, w| {
            let Some(wt) = wv.pose(w, scmap) else {
                return;
            };
            let wx = w.pos.x as f32 / scale;
            let wz = w.pos.y as f32 / scale;
            let wy = sample_terrain_y(scmap, wx, wz) + wt.dy;
            if strategic_zoom || w.type_id.is_empty() {
                let sz = 0.48 * zoom_boost.sqrt();
                append_box_world(
                    &mut out.verts,
                    &mut out.indices,
                    [wx, wy, wz],
                    sz,
                    sz * 0.35,
                    [0.05, 0.045, 0.042, 0.25],
                );
            } else {
                let use_tex = if tex_lookup.mesh_for(&w.type_id, Role::Mobile).albedo.is_some() { 1.0 } else { 0.0 };
                // Phase 141: meshes keep their true size when zoomed out (no zoom boost).
                let half = tex_lookup.mesh_for(&w.type_id, Role::Mobile).half_ext;
                let (pos, l, up, fw, render_scale) = wreck_placement(scmap, world.catalog(), w, &wt, Some(half), 1.0);
                let mut intern = |k: &str| match out.keys.iter().position(|x| x == k) {
                    Some(b) => b as u32,
                    None => {
                        out.keys.push(k.to_string());
                        (out.keys.len() - 1) as u32
                    }
                };
                let chain = match wreck_lods.get(w.type_id.as_str()) {
                    Some(levels) => {
                        let lv: Vec<(u32, f32)> = levels.iter().map(|(k, c)| (intern(k), *c)).collect();
                        crate::gpu_cull::LodChain::new(&lv)
                    }
                    None => crate::gpu_cull::LodChain::single(intern(&w.type_id)),
                };
                out.records.push(crate::gpu_cull::make_record(
                    GpuUnitInstance::from_basis(
                        pos,
                        l,
                        up,
                        fw,
                        [render_scale; 3],
                        [0.45, 0.42, 0.40, 0.12],
                        [use_tex, 0.0, 1.0, 0.10],
                    )
                    .icon_faded(),
                    [wx, wy, wz],
                    6.0 * render_scale + 4.0,
                    chain,
                ));
            }
        })
    });
    let mut wreck_segs = Vec::new();
    for c in wreck_chunks {
        let r0 = batches.records.len();
        batches.records.extend(c.records);
        let r1 = batches.records.len();
        batches.remap_range(r0..r1, &c.keys);
        if !c.indices.is_empty() {
            wreck_segs.push((c.verts, c.indices));
        }
    }

    drop(wreck_span);
    // 3. Units (instanced real .scm meshes at close/mid zoom, crisp strategic icons when zoomed far
    //    out). Phase 74: one parallel pass over the live units (chunk outputs merged in unit order).
    let sel_ring_segs: u32 = if selected_set.len() > 256 {
        8
    } else if selected_set.len() > 64 {
        12
    } else {
        16
    };
    let draw_full_hp_sel_bars = selected_set.len() <= 256;
    let hide_overlays = AUDIT_HIDE_UNIT_OVERLAYS.load(std::sync::atomic::Ordering::Relaxed);
    let viewport_h = VIEWPORT_H.load(std::sync::atomic::Ordering::Relaxed) as f32;
    // Bars face the camera sideways (they used to lie in the world x axis).
    let bar_right = [camera.yaw.cos(), 0.0, -camera.yaw.sin()];
    let mask_units = AUDIT_MASK_UNITS.load(std::sync::atomic::Ordering::Relaxed);
    // Phase 188: the frame's ground darkness map (read here: the unit pass runs on a pool).
    let ground = crate::content_look::frame_ground();
    let prof_bars = crate::profiler::enabled();
    let battlefield = crate::settings::battlefield_symbols();
    let bar_ctx = crate::readability::BarLayoutCtx::new(camera, viewport_h);
    let to_lin_bar =
        |c: [f32; 3]| [c[0].clamp(0.0, 1.0).powf(2.2), c[1].clamp(0.0, 1.0).powf(2.2), c[2].clamp(0.0, 1.0).powf(2.2)];
    let hp_pal = crate::colorblind::hud_palette().hp;
    let hp_cols_lin: [[f32; 4]; 3] = hp_pal.map(|c| {
        let l = to_lin_bar(c);
        [l[0], l[1], l[2], 0.0]
    });
    let shield_on_col = {
        let l = to_lin_bar([0.22, 0.72, 0.98]);
        [l[0], l[1], l[2], 0.0]
    };
    let shield_off_col = {
        let l = to_lin_bar([0.36, 0.42, 0.50]);
        [l[0], l[1], l[2], 0.0]
    };
    let build_bar_col = {
        let l = to_lin_bar([0.18, 0.76, 0.92]);
        [l[0], l[1], l[2], 0.0]
    };
    let army_frames: Vec<[f32; 4]> = army_colors
        .iter()
        .map(|c| {
            let l = to_lin_bar([c[0], c[1], c[2]]);
            [l[0] * 0.85, l[1] * 0.85, l[2] * 0.85, 0.0]
        })
        .collect();

    let units_span = crate::profiler::scope("render.units");
    // One fixed record slot per live unit (dead when drawn as icon / blip / not at all), so the
    // workers write their records in place and nothing is merged afterwards.
    let unit_rec_base = batches.records.len();
    batches.records.resize(unit_rec_base + alive.len(), crate::gpu_cull::DEAD_RECORD);
    // SEB-141: structures with a remembered ghost are not drawn as radar blips as well.
    let remembered = session.fog_memory.borrow().remembered_ids();
    let unit_body = |view: &crate::render_prep::UnitPassView<'_>,
                     out: &mut UnitChunk,
                     i: usize,
                     u: &crate::skirmish::Unit,
                     slot: &mut crate::render_prep::UnitSlot<'_>,
                     rec: &mut crate::gpu_cull::CullRecord| {
        if u.build.is_some() {
            out.builders.push(i);
        }
        let vis = if let Some(viewer) = fow_viewer {
            if let Some(cid) = u.carried_by
                && let Some(carrier) = world.unit(cid)
            {
                world.intel_visibility(viewer, carrier)
            } else {
                world.intel_visibility(viewer, u)
            }
        } else {
            IntelVisibility::Visible
        };
        if vis == IntelVisibility::Hidden {
            return;
        }
        let uvis = view.unit_visual(i, u);
        let (lift, pos_ovr, yaw_ovr) = slot.pose_override(u, uvis, frame_time);
        if vis == IntelVisibility::Visible
            && let Some(viewer) = fow_viewer
            && u.is_immobile_structure()
            && !world.are_allies(viewer, u.army)
        {
            out.seen.push((i, lift));
        }
        let (wx, wy, wz) = match pos_ovr {
            Some(p) => (p[0], p[1], p[2]),
            None => {
                let (wx, wz) = (uvis.xz[0], uvis.xz[1]);
                (wx, sample_terrain_y(scmap, wx, wz) + lift, wz)
            }
        };
        let color = army_colors.get(usize::from(u.army)).copied().unwrap_or_else(|| army_color(world, u.army));

        if vis == IntelVisibility::RadarBlip {
            if u.carried_by.is_some() || (u.is_immobile_structure() && remembered.contains(&u.id)) {
                return;
            }
            let r = 1.8 * zoom_boost.sqrt();
            append_box_world(&mut out.verts, &mut out.indices, [wx, wy + 0.6, wz], r, r * 1.4, [1.0, 0.3, 0.25, 0.2]);
            return;
        }

        // Phase 141: meshes keep their true size when zooming out (they shrink on screen like
        // FA's); the strategic icons take over readability.
        let render_scale = if u.role.is_structure() { 1.0 } else { 1.15 };
        let cull_r = (u.radius as f32 / scale).max(1.0) * render_scale * 2.5 + 6.0;
        let on_screen = frustum.sphere_visible([wx, wy, wz], cull_r);
        let is_sel = is_unit_selected(u.id);

        // Phase 149 (option b): with battlefield symbols on, the same single
        // strategic icon is also shown at close zoom above the model; its
        // anchor eases to the strategic anchor while zooming out, so it
        // cross-fades into the Phase 141 icon with no doubling and no pop.
        // Hidden under fog: `Hidden` returned above, `RadarBlip` returns
        // before this point, so neither draws a symbol.
        if (icons_on || battlefield) && u.carried_by.is_none() {
            let state = crate::strategic_icons::IconState::of(is_sel, hover_unit == Some(u.id));
            let dist = crate::mesh_lod::lod_distance(camera);
            let unit_h = slot.catalog_size(u, world).map(|t| (t[1] / scale) * render_scale).unwrap_or(1.0);
            let anchor_y = if battlefield {
                wy + crate::strategic_icons::battlefield_anchor_offset(unit_h, dist)
            } else {
                wy + 0.5
            };
            let alpha =
                if battlefield { icon_alpha.max(crate::strategic_icons::battlefield_alpha(dist)) } else { icon_alpha };
            match view.strategic_icon(u, [wx, anchor_y, wz], [color[0], color[1], color[2]], state) {
                Some(mut icon) => {
                    icon.2[3] *= alpha;
                    out.icons.push(icon);
                }
                None if !strategic_zoom => {}
                None => {
                    let s = (u.radius as f32 / scale).max(1.2) * (zoom_boost * 0.75);
                    let h = if u.role == Role::Commander {
                        s * 1.6
                    } else if u.role.is_structure() {
                        s * 0.9
                    } else {
                        s * 1.1
                    };
                    append_box_world(&mut out.verts, &mut out.indices, [wx, wy + 0.3, wz], s, h, color);
                }
            }
        }
        if !strategic_zoom {
            let yaw = yaw_ovr.unwrap_or_else(|| if u.is_immobile_structure() { 0.0 } else { uvis.heading });
            let tb = out.type_batch(&u.type_id, || {
                let use_tex = if tex_lookup.has_albedo(&u.type_id, u.role) { 1.0 } else { 0.0 };
                let levels =
                    view.lod_levels(&u.type_id).unwrap_or_else(|| vec![(u.type_id.clone(), crate::gpu_cull::NEVER)]);
                let content = world.catalog().get(&u.type_id).is_some_and(|t| t.ext.content_art.is_some());
                (use_tex, levels, unit_light_model(world.catalog(), &u.type_id), content)
            });
            let inst = GpuUnitInstance::from_pos_yaw_scale(
                [wx, wy, wz],
                yaw,
                0.0,
                render_scale,
                if mask_units { [1.0, 0.0, 1.0, 0.0] } else { unit_team_tint([color[0], color[1], color[2]]) },
                [if mask_units { 0.0 } else { tb.0 }, tb.2, 0.0, TEAM_MASK_STRENGTH],
            )
            .icon_faded();
            // Bone palettes are sampled on the CPU, so the pose is gated by a conservative sphere
            // test (a superset of what either cull path draws); culled units only keep history.
            let gate_r = cull_r * POSE_GATE_SCALE + POSE_GATE_PAD;
            let pose_gate = frustum.sphere_visible([wx, wy, wz], gate_r)
                || shadow_views.iter().any(|v| v.sphere_visible([wx, wy, wz], gate_r));
            let (mut inst, pose) = slot.skin(view, u, yaw, inst, pose_gate);
            // Phase 188: content units get the rim light, scaled by the ground's darkness.
            if tb.3 && !mask_units {
                let d =
                    ground.as_deref().map_or(crate::content_look::GROUND_DARKNESS_FALLBACK, |g| g.darkness_at(wx, wz));
                inst.fade[3] = crate::content_look::rim_weight(d);
            }
            *rec = crate::gpu_cull::make_record(inst, [wx, wy, wz], cull_r, tb.1);
            if let Some(p) = pose {
                out.poses.push((unit_rec_base + i, p));
            }
        }

        let radius_m = (u.radius as f32 / scale) * render_scale;

        if is_sel && on_screen && u.carried_by.is_none() && !hide_overlays {
            // Phase 140: ring / bar sizes with screen-pixel floors.
            let ov = bar_ctx.overlay_sizes([wx, wy, wz], radius_m, zoom_boost);
            append_ring(
                &mut out.verts,
                &mut out.indices,
                [wx, wy + 0.18, wz],
                ov.ring_radius,
                ov.ring_width,
                [0.25, 1.0, 0.45, 0.25],
                sel_ring_segs,
            );
        }

        // Playtest: mass extractors carry a steady ground ring (own, allied and visible enemy)
        // so they can be found in the world without selecting them.
        if u.role == Role::Extractor && on_screen && u.carried_by.is_none() && !hide_overlays && !is_sel {
            let ov = bar_ctx.overlay_sizes([wx, wy, wz], radius_m, zoom_boost);
            append_ring(
                &mut out.verts,
                &mut out.indices,
                [wx, wy + 0.18, wz],
                ov.ring_radius,
                ov.ring_width,
                [0.35, 1.0, 0.75, 0.55],
                sel_ring_segs,
            );
        }

        // Phase 149 / 172: FA health and shield bars — thin, army-coloured
        // frame, green -> yellow -> red fill (zero specular so sunlight never
        // washes bars to flat white), shield bar stacked directly above health,
        // visible only for selected, damaged, or hovered units.
        let can_draw_bars = on_screen && u.carried_by.is_none() && !hide_overlays;
        if can_draw_bars {
            let is_hover = hover_unit == Some(u.id);
            let shield_damaged = u.shield_max_hp > 0 && u.shield_on && u.shield_hp < u.shield_max_hp;
            let show_hp = (is_sel && draw_full_hp_sel_bars) || is_hover || u.hp < u.max_hp || shield_damaged;
            if show_hp || u.build.is_some() {
                let t_bar = prof_bars.then(std::time::Instant::now);
                let foot_w = slot
                    .catalog_size(u, world)
                    .map(|t| (t[0] / scale) * render_scale)
                    .unwrap_or_else(|| radius_m * 2.0);
                let bar = bar_ctx.bar_layout([wx, wy, wz], foot_w);
                let army_frame = army_frames.get(usize::from(u.army)).copied().unwrap_or_else(|| {
                    let l = to_lin_bar([color[0], color[1], color[2]]);
                    [l[0] * 0.85, l[1] * 0.85, l[2] * 0.85, 0.0]
                });
                let mut stack_y = wy + bar.y_offset;
                if show_hp {
                    let (bar_w, bar_h) = (bar.width, bar.height);
                    let frac = (u.hp as f32 / u.max_hp.max(1) as f32).clamp(0.0, 1.0);
                    let hp_col = if frac > 0.55 {
                        hp_cols_lin[0]
                    } else if frac >= 0.25 {
                        hp_cols_lin[1]
                    } else {
                        hp_cols_lin[2]
                    };
                    append_bar_billboard(
                        &mut out.verts,
                        &mut out.indices,
                        [wx, stack_y, wz],
                        bar_w,
                        bar_h,
                        bar.frame_w,
                        bar.frame_h,
                        frac,
                        hp_col,
                        army_frame,
                        bar_right,
                    );
                    stack_y += bar_h + bar.stack_gap;

                    if u.shield_max_hp > 0 {
                        let s_frac = (u.shield_hp as f32 / u.shield_max_hp.max(1) as f32).clamp(0.0, 1.0);
                        let s_col = if u.shield_on && u.shield_hp > 0 { shield_on_col } else { shield_off_col };
                        append_bar_billboard(
                            &mut out.verts,
                            &mut out.indices,
                            [wx, stack_y, wz],
                            bar_w,
                            bar.shield_height,
                            bar.frame_w,
                            bar.frame_h,
                            s_frac,
                            s_col,
                            army_frame,
                            bar_right,
                        );
                        stack_y += bar.shield_height + bar.stack_gap;
                    }
                }
                if let Some(ref job) = u.build {
                    let prog = (job.progress_permille() as f32 / 1000.0).clamp(0.0, 1.0);
                    // Phase 149 / 172: build bar follows the health/shield stack above the base anchor.
                    let bar_y = if show_hp { stack_y } else { wy + bar.y_offset + bar.height + bar.stack_gap };
                    append_bar_billboard(
                        &mut out.verts,
                        &mut out.indices,
                        [wx, bar_y, wz],
                        bar.width,
                        bar.height,
                        bar.frame_w,
                        bar.frame_h,
                        prog,
                        build_bar_col,
                        army_frame,
                        bar_right,
                    );
                }
                if let Some(t0) = t_bar {
                    out.bar_ns += t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                }
            }
        }
        if let Some(ref job) = u.build
            && (u.role.is_builder() || u.role.is_factory())
            && !view.has_effect_library()
            // Phase 191: content builders draw their faction's own effect (render_prep).
            && crate::construction_style::style_for(world, u.army, &u.type_id)
                == crate::construction_style::ConstructionStyle::Fa
        {
            let (bx, bz) = if u.role.is_factory() && u.speed > 0 {
                (wx, wz)
            } else {
                (job.x as f32 / scale, job.y as f32 / scale)
            };
            let by = sample_terrain_y(scmap, bx, bz) + 1.2;
            let origins = view.builder_beam_origins(u.id);
            if origins.is_empty() {
                append_beam(
                    &mut out.verts,
                    &mut out.indices,
                    [wx, wy + 1.6 * render_scale, wz],
                    [bx, by, bz],
                    0.22 * zoom_boost.sqrt(),
                    [1.0, 0.85, 0.25, 0.80],
                );
            } else {
                for &orig in origins {
                    append_beam(
                        &mut out.verts,
                        &mut out.indices,
                        orig,
                        [bx, by, bz],
                        0.22 * zoom_boost.sqrt(),
                        [1.0, 0.85, 0.25, 0.80],
                    );
                }
            }
        }

        // Phase 181: weapons no longer emit legacy full-range `append_beam` slabs on `u.last_shot`;
        // projectiles, beam weapons, and hitscan AA tracers all render through `LivingBattlefield`'s
        // VFX pass (`render_prep.rs`) with authentic FA lengths, curves, and lifetime bounds.
    };
    let chunks = meshes.living.par_unit_pass(&alive, &interp, &mut batches.records[unit_rec_base..], unit_body);
    drop(units_span);

    let merge_span = crate::profiler::scope("render.units_merge");
    // 4. Merge the unit chunks (unit order), then death clips, construction build-up ghosts &
    //    projectile meshes (glows/trails: VFX pass).
    let mut dyn_mesh = DynSegments::default();
    dyn_mesh.segs.push((std::mem::take(&mut verts), std::mem::take(&mut indices)));
    dyn_mesh.segs.extend(wreck_segs);
    let mut poses = Vec::with_capacity(chunks.len());
    let mut icons = Vec::new();
    let mut builders = Vec::new();
    let mut seen_structures: Vec<(&crate::skirmish::Unit, f32)> = Vec::new();
    let mut total_bar_ns = 0u64;
    for (start, n, c) in chunks {
        let r0 = unit_rec_base + start;
        batches.remap_range(r0..r0 + n, &c.keys);
        dyn_mesh.segs.push((c.verts, c.indices));
        poses.push(c.poses);
        icons.extend(c.icons);
        builders.extend(c.builders);
        seen_structures.extend(c.seen.iter().map(|&(k, lift)| (alive[k], lift)));
        total_bar_ns += c.bar_ns;
    }
    if prof_bars {
        crate::profiler::record_ms("hud.readability_bars", total_bar_ns as f64 / 1e6);
    }
    meshes.living.push_icons(icons);
    drop(merge_span);
    meshes.living.resolve_poses(&mut batches, poses);
    meshes.living.push_phase_shells(&alive, &mut batches, unit_rec_base);
    let _pfi = crate::profiler::scope("render.frame_instances");
    meshes.living.append_frame_instances(
        world,
        &alive,
        &interp,
        &builders,
        scmap,
        fow_viewer,
        zoom_boost,
        strategic_zoom,
        &mut batches,
        &|id| meshes.mesh_for(id, Role::Mobile).albedo.is_some(),
    );
    // SEB-24: the translucent mesh ghosts of the cursor placement and of queued builds.
    crate::build_ghosts::push_meshes(session, scmap, &meshes.living, &mut batches, zoom_boost, &|id| {
        meshes.mesh_for(id, Role::Mobile).albedo.is_some()
    });
    // Fog of war: enemy structures seen earlier and now out of sight, drawn as last seen.
    {
        let _p = crate::profiler::scope("render.fog_memory");
        let mut mem = session.fog_memory.borrow_mut();
        mem.update(world, fow_viewer, seen_structures);
        if !mem.is_empty() {
            let mut verts_m = Vec::new();
            let mut indices_m = Vec::new();
            let mut keys: Vec<String> = Vec::new();
            let mut records = Vec::new();
            let mut icons_m = Vec::new();
            let dist = crate::mesh_lod::lod_distance(camera);
            for g in mem.ghosts() {
                let (wx, wz) = (g.x as f32 / scale, g.y as f32 / scale);
                let wy = sample_terrain_y(scmap, wx, wz) + g.dy;
                let cull_r = (g.radius as f32 / scale).max(1.0) * 2.5 + 6.0;
                if !frustum.sphere_visible([wx, wy, wz], cull_r) {
                    continue;
                }
                // Desaturated, dimmed army colour.
                let c = army_colors.get(usize::from(g.army)).copied().unwrap_or([0.7, 0.7, 0.7, 0.85]);
                let luma = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
                let color =
                    [0.4 * c[0] + 0.6 * luma, 0.4 * c[1] + 0.6 * luma, 0.4 * c[2] + 0.6 * luma, c[3]].map(|v| v * 0.75);
                if icons_on || battlefield {
                    let unit_h = world.catalog().get(&g.type_id).map_or(1.0, |t| t.size[1] as f32 / scale);
                    let anchor_y = if battlefield {
                        wy + crate::strategic_icons::battlefield_anchor_offset(unit_h, dist)
                    } else {
                        wy + 0.5
                    };
                    let alpha = if battlefield {
                        icon_alpha.max(crate::strategic_icons::battlefield_alpha(dist))
                    } else {
                        icon_alpha
                    };
                    match meshes.living.memory_icon(&g.type_id, [wx, anchor_y, wz], [color[0], color[1], color[2]]) {
                        Some(mut icon) => {
                            icon.2[3] *= alpha * 0.7;
                            icons_m.push(icon);
                        }
                        None if !strategic_zoom => {}
                        None => {
                            let s = (g.radius as f32 / scale).max(1.2) * (zoom_boost * 0.75);
                            append_box_world(&mut verts_m, &mut indices_m, [wx, wy + 0.3, wz], s, s * 0.9, color);
                        }
                    }
                }
                if !strategic_zoom {
                    let use_tex = if tex_lookup.has_albedo(&g.type_id, g.role) { 1.0 } else { 0.0 };
                    let levels = meshes
                        .living
                        .lod_levels(&g.type_id)
                        .unwrap_or_else(|| vec![(g.type_id.clone(), crate::gpu_cull::NEVER)]);
                    let lv: Vec<(u32, f32)> = levels
                        .iter()
                        .map(|(k, cut)| {
                            let i = keys.iter().position(|x| x == k).unwrap_or_else(|| {
                                keys.push(k.clone());
                                keys.len() - 1
                            });
                            (i as u32, *cut)
                        })
                        .collect();
                    let light = unit_light_model(world.catalog(), &g.type_id);
                    // `flags.z = 2` selects the shader's "last seen" look; no team mask, no rim.
                    let inst = GpuUnitInstance::from_pos_yaw_scale(
                        [wx, wy, wz],
                        g.yaw,
                        0.0,
                        1.0,
                        unit_team_tint([color[0], color[1], color[2]]),
                        [use_tex, light, 2.0, 0.0],
                    )
                    .icon_faded();
                    records.push(crate::gpu_cull::make_record(
                        inst,
                        [wx, wy, wz],
                        cull_r,
                        crate::gpu_cull::LodChain::new(&lv),
                    ));
                }
            }
            if !records.is_empty() {
                let r0 = batches.records.len();
                batches.records.extend(records);
                let r1 = batches.records.len();
                batches.remap_range(r0..r1, &keys);
            }
            if !indices_m.is_empty() {
                dyn_mesh.segs.push((verts_m, indices_m));
            }
            meshes.living.push_icons(icons_m);
        }
    }
    drop(interp);

    // 5. Phase 60: rectangular build placement ghost (grid-snapped per-cell green/red box,
    //    or flush neighbour ring slots when hovering a compatible mex/fabricator/pgen)
    drop(_pfi);
    let _ov = crate::profiler::scope("render.ui_overlays");
    let (mut soft_v, mut soft_i) = (Vec::new(), Vec::new());
    append_build_grid_for_session(session, scmap, &mut soft_v, &mut soft_i, zoom_boost);
    // Sim time, so the haze stands still in a paused match.
    let site_time = (session.world.tick() as f32 + session.interp.borrow().alpha()) / TICK_HZ as f32;
    meshes.living.append_site_frames(&mut soft_v, &mut soft_i, zoom_boost, site_time);
    dyn_mesh.soft = (soft_v, soft_i);
    append_build_placement_ghost(session, scmap, &mut verts, &mut indices, zoom_boost);

    // 6. Box selection rectangle
    if let Some((a, b)) = session.drag_box_world {
        let x0 = a[0].min(b[0]);
        let x1 = a[0].max(b[0]);
        let z0 = a[2].min(b[2]);
        let z1 = a[2].max(b[2]);
        if (x1 - x0) > 0.5 || (z1 - z0) > 0.5 {
            let y00 = sample_terrain_y(scmap, x0, z0) + 0.5;
            let y10 = sample_terrain_y(scmap, x1, z0) + 0.5;
            let y11 = sample_terrain_y(scmap, x1, z1) + 0.5;
            let y01 = sample_terrain_y(scmap, x0, z1) + 0.5;
            let col = [0.35, 1.0, 0.55, 0.25];
            let w = 0.28 * zoom_boost.sqrt();
            append_beam(&mut verts, &mut indices, [x0, y00, z0], [x1, y10, z0], w, col);
            append_beam(&mut verts, &mut indices, [x1, y10, z0], [x1, y11, z1], w, col);
            append_beam(&mut verts, &mut indices, [x1, y11, z1], [x0, y01, z1], w, col);
            append_beam(&mut verts, &mut indices, [x0, y01, z1], [x0, y00, z0], w, col);
        }
    }

    // 7. Phase 13 overlays: range rings, formation preview, area circle, drag-line ghosts
    // Phase 162: the adjacency cables' glow goes to the additive VFX pass.
    let mut links = crate::adjacency_view::LinkDraw::of(camera);
    crate::controls::append_ui_overlays(session, scmap, &mut verts, &mut indices, zoom_boost, &mut links);
    meshes.living.set_link_fx(links.fx_verts, links.fx_indices);

    // 8. Phase 62 overlays: queued-order paths (sim + pending), persistent build ghosts, order markers
    crate::pending_orders::append_pending_overlays(session, scmap, &mut verts, &mut indices, zoom_boost);

    dyn_mesh.segs.push((verts, indices));
    (batches, dyn_mesh)
}

/// Phase 74: the frame's dynamic overlay mesh as segments with local indices (unit chunks
/// are uploaded as they come out of the parallel pass, drawn with `base_vertex`).
#[derive(Debug, Default)]
pub(crate) struct DynSegments {
    pub segs: Vec<(Vec<GpuVertex>, Vec<u32>)>,
    /// Alpha-blended site overlays (construction cages, build grids): real opacity.
    pub soft: (Vec<GpuVertex>, Vec<u32>),
}

impl DynSegments {
    /// One mesh with global indices (tests and CPU-only callers).
    pub(crate) fn flatten(self) -> (Vec<GpuVertex>, Vec<u32>) {
        let mut v = Vec::new();
        let mut i = Vec::new();
        for (sv, si) in self.segs {
            let base = v.len() as u32;
            v.extend(sv);
            i.extend(si.into_iter().map(|x| x + base));
        }
        (v, i)
    }
}

/// Pose sampling gate = cull sphere × this + pad (a superset of both cull paths' visible set).
const POSE_GATE_SCALE: f32 = 1.25;
const POSE_GATE_PAD: f32 = 2.0;

/// `(use_tex, LOD chain over chunk-local batches, light model)` of one unit type in a
/// [`UnitChunk`] (light model: see [`unit_light_model`]).
/// `(use_tex, LOD chain, light model, content unit (Phase 188 rim))`.
type TypeBatch = (f32, crate::gpu_cull::LodChain, f32, bool);

/// One worker chunk of the parallel unit pass in [`build_skirmish_render_frame`].
#[derive(Default)]
struct UnitChunk {
    verts: Vec<GpuVertex>,
    indices: Vec<u32>,
    /// Chunk-local batch table (remapped into the frame's [`UnitDrawList`] on merge).
    keys: Vec<String>,
    /// Per type: `(use_tex, LOD chain, light model)`.
    types: std::collections::HashMap<String, TypeBatch>,
    poses: Vec<(usize, crate::render_prep::PendingPose)>,
    icons: Vec<crate::render_prep::IconAnchor>,
    /// Indices (into the frame's live units) of units with a build job (construction ghosts).
    builders: Vec<usize>,
    /// Phase 175a: accumulated CPU time spent building unit readability bars in this chunk (ns).
    bar_ns: u64,
    /// Enemy immobile structures in view: `(index into the frame's live units, drawn lift)`.
    seen: Vec<(usize, f32)>,
}

impl UnitChunk {
    fn type_batch(&mut self, type_id: &str, info: impl FnOnce() -> (f32, Vec<(String, f32)>, f32, bool)) -> TypeBatch {
        if let Some(&t) = self.types.get(type_id) {
            return t;
        }
        let (use_tex, levels, light, content) = info();
        let mut intern = |k: &str| {
            let i = self.keys.len() as u32;
            self.keys.push(k.to_string());
            i
        };
        let lv: Vec<(u32, f32)> = levels.iter().map(|(k, c)| (intern(k), *c)).collect();
        let t = (use_tex, crate::gpu_cull::LodChain::new(&lv), light, content);
        self.types.insert(type_id.to_string(), t);
        t
    }
}

#[allow(dead_code)]
pub fn build_skirmish_dynamic_mesh(
    session: &PlaySession,
    scmap: &ScMap,
    meshes: &UnitMeshCache,
    camera: &OrbitCamera,
) -> (Vec<GpuVertex>, Vec<u32>) {
    let (_batches, dyn_mesh) = build_skirmish_render_frame(session, scmap, meshes, camera);
    dyn_mesh.flatten()
}

fn append_box_world(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    base_center: [f32; 3],
    half_xz: f32,
    height: f32,
    color: [f32; 4],
) {
    let mut pos = Vec::new();
    let mut nrm = Vec::new();
    let mut uvs = Vec::new();
    let mut idx = Vec::new();
    append_local_box(&mut pos, &mut nrm, &mut uvs, &mut idx, base_center, [half_xz, height, half_xz]);
    let base = verts.len() as u32;
    for ((p, n), uv) in pos.into_iter().zip(nrm).zip(uvs) {
        verts.push(GpuVertex { position: p, normal: n, uv, color });
    }
    indices.extend(idx.into_iter().map(|i| base + i));
}

/// Edge scrolling starts this many pixels inside each window edge (was 4 px, too thin to hit).
const EDGE_SCROLL_MARGIN_PX: f32 = 12.0;

pub(crate) fn append_ring(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    center: [f32; 3],
    outer_r: f32,
    thickness: f32,
    color: [f32; 4],
    segments: u32,
) {
    let inner_r = (outer_r - thickness).max(0.05);
    let base = verts.len() as u32;
    let n = [0.0, 1.0, 0.0];
    for i in 0..segments {
        let ang = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let (s, c) = ang.sin_cos();
        verts.push(GpuVertex {
            position: [center[0] + inner_r * c, center[1], center[2] + inner_r * s],
            normal: n,
            uv: [0.5, 0.5],
            color,
        });
        verts.push(GpuVertex {
            position: [center[0] + outer_r * c, center[1], center[2] + outer_r * s],
            normal: n,
            uv: [0.5, 0.5],
            color,
        });
    }
    for i in 0..segments {
        let next = (i + 1) % segments;
        let i0 = base + i * 2;
        let o0 = i0 + 1;
        let i1 = base + next * 2;
        let o1 = i1 + 1;
        indices.extend_from_slice(&[i0, o0, i1, i1, o0, o1]);
    }
}

#[allow(clippy::too_many_arguments)] // geometry helper: target buffers, placement, frame, fill and the facing axis
fn append_bar_billboard(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    center: [f32; 3],
    width: f32,
    height: f32,
    frame_w: f32,
    frame_h: f32,
    fill_frac: f32,
    fill_color: [f32; 4],
    frame_color: [f32; 4],
    right: [f32; 3],
) {
    // Phase 140 / 172: the bar spans `right` (the camera's horizontal axis) so it never shows
    // edge on; layers sit front-to-back along the camera direction: army frame -> dark track -> fill.
    let at = |s: f32, y: f32, toward: f32| {
        [center[0] + right[0] * s - right[2] * toward, center[1] + y, center[2] + right[2] * s + right[0] * toward]
    };
    let (s0, s1) = (-width * 0.5, width * 0.5);
    let sf = s0 + width * fill_frac.clamp(0.0, 1.0);
    let n = [0.0, 1.0, 0.0];

    // Army-coloured outer frame (1 px thick, zero specular).
    let fr = verts.len() as u32;
    verts.extend_from_slice(&[
        GpuVertex { position: at(s0 - frame_w, -frame_h, -0.03), normal: n, uv: [0.5, 0.5], color: frame_color },
        GpuVertex { position: at(s1 + frame_w, -frame_h, -0.03), normal: n, uv: [0.5, 0.5], color: frame_color },
        GpuVertex {
            position: at(s1 + frame_w, height + frame_h, -0.03),
            normal: n,
            uv: [0.5, 0.5],
            color: frame_color,
        },
        GpuVertex {
            position: at(s0 - frame_w, height + frame_h, -0.03),
            normal: n,
            uv: [0.5, 0.5],
            color: frame_color,
        },
    ]);
    indices.extend_from_slice(&[fr, fr + 1, fr + 2, fr, fr + 2, fr + 3]);

    // Dark interior backing so the thin fill reads against any terrain (linear dark, zero specular).
    let bg = [0.004, 0.007, 0.012, 0.0];
    let b = verts.len() as u32;
    verts.extend_from_slice(&[
        GpuVertex { position: at(s0, 0.0, 0.0), normal: n, uv: [0.5, 0.5], color: bg },
        GpuVertex { position: at(s1, 0.0, 0.0), normal: n, uv: [0.5, 0.5], color: bg },
        GpuVertex { position: at(s1, height, 0.0), normal: n, uv: [0.5, 0.5], color: bg },
        GpuVertex { position: at(s0, height, 0.0), normal: n, uv: [0.5, 0.5], color: bg },
    ]);
    indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);

    if sf > s0 + 0.01 {
        let f = verts.len() as u32;
        verts.extend_from_slice(&[
            GpuVertex { position: at(s0, 0.0, 0.05), normal: n, uv: [0.5, 0.5], color: fill_color },
            GpuVertex { position: at(sf, 0.0, 0.05), normal: n, uv: [0.5, 0.5], color: fill_color },
            GpuVertex { position: at(sf, height, 0.05), normal: n, uv: [0.5, 0.5], color: fill_color },
            GpuVertex { position: at(s0, height, 0.05), normal: n, uv: [0.5, 0.5], color: fill_color },
        ]);
        indices.extend_from_slice(&[f, f + 1, f + 2, f, f + 2, f + 3]);
    }
}

pub(crate) fn append_beam(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    a: [f32; 3],
    b: [f32; 3],
    half_width: f32,
    color: [f32; 4],
) {
    let dx = b[0] - a[0];
    let dz = b[2] - a[2];
    let len = (dx * dx + dz * dz).sqrt();
    if len < 1e-4 {
        return;
    }
    let px = (-dz / len) * half_width;
    let pz = (dx / len) * half_width;
    let n = [0.0, 1.0, 0.0];
    let base = verts.len() as u32;
    verts.extend_from_slice(&[
        GpuVertex { position: [a[0] - px, a[1], a[2] - pz], normal: n, uv: [0.5, 0.5], color },
        GpuVertex { position: [a[0] + px, a[1], a[2] + pz], normal: n, uv: [0.5, 0.5], color },
        GpuVertex { position: [b[0] + px, b[1], b[2] + pz], normal: n, uv: [0.5, 0.5], color },
        GpuVertex { position: [b[0] - px, b[1], b[2] - pz], normal: n, uv: [0.5, 0.5], color },
    ]);
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Phase 60: the build placement ghost under the cursor (`hover_world`): a grid-snapped
/// per-cell green/red box, or the flush neighbour ring slots when hovering a compatible
/// anchor (mex, fabricator, pgen). Rebuilt every frame from the live cursor.
/// Phase 160: while a structure is being placed, a 1 m build grid around the cursor and the
/// footprint of every structure of the player's army nearby, so new placements line up on whole
/// metres with the base that is already there. Render only; the grid is drawn from the same
/// cell rule the placement uses (`SCALE` sim units per metre). `anchor` is a grid
/// crossing near the cursor, shifted by a fraction of a metre so the lines start at the edges of
/// the footprint being placed.
pub(crate) fn append_build_grid(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    scmap: &ScMap,
    world: &crate::skirmish::Skirmish,
    army: crate::skirmish::ArmyId,
    anchor: (f32, f32),
    zoom_boost: f32,
) {
    const R: i64 = 14;
    // `anchor` is a grid crossing near the cursor: whole metres plus the footprint's fraction.
    let phase = (anchor.0 - anchor.0.floor(), anchor.1 - anchor.1.floor());
    let scale = SCALE;
    let cx = anchor.0.floor() as i64;
    let cz = anchor.1.floor() as i64;
    let w = (0.03 * zoom_boost.sqrt()).clamp(0.025, 0.09);
    let col = [0.55, 0.85, 1.0, 0.20];
    let pt = |x: f32, z: f32| [x, sample_terrain_y(scmap, x, z) + 0.10, z];
    for i in -R..=R {
        for k in -R..R {
            // Vertical grid line at x = cx + i, one metre segment.
            let (x, za, zb) = ((cx + i) as f32 + phase.0, (cz + k) as f32 + phase.1, (cz + k + 1) as f32 + phase.1);
            append_beam(verts, indices, pt(x, za), pt(x, zb), w, col);
            // Horizontal grid line at z = cz + i, one metre segment.
            let (z, xa, xb) = ((cz + i) as f32 + phase.1, (cx + k) as f32 + phase.0, (cx + k + 1) as f32 + phase.0);
            append_beam(verts, indices, pt(xa, z), pt(xb, z), w, col);
        }
    }

    // Footprints of the army's structures inside the grid, so edges can be aligned to them.
    let lo = ((cx - R) * scale, (cz - R) * scale);
    let hi = ((cx + R) * scale, (cz + R) * scale);
    for id in world.units_in_rect(army, lo, hi) {
        let Some(u) = world.unit(id) else { continue };
        if !u.alive || !u.role.is_structure() {
            continue;
        }
        append_box_outline(verts, indices, scmap, u.footprint_box(), 0.05, 0.12, [0.35, 1.0, 0.62, 0.55]);
    }
}

/// Phase 160: the build grid while a structure is being placed with a cursor, and (owner
/// playtest) a patch of it around every structure of the player that is under construction.
pub(crate) fn append_build_grid_for_session(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    zoom_boost: f32,
) {
    let placing = match (&session.build_mode, session.hover_world, session.ui.build_drag) {
        (Some(_), Some(hover), None) => Some(hover),
        _ => None,
    };
    if let (Some(hover), Some(btype)) = (placing, &session.build_mode) {
        // The grid is laid from the edges of the footprint under the cursor, so the building
        // always covers whole squares (owner playtest: never half ones).
        let world = &session.world;
        let (sx, sz) = session.snap_single_build_pos(btype, world_f32_to_milli(hover));
        let (hx, hz) = world.catalog().get(btype).map_or((0, 0), |t| t.box_half());
        let frac = |v: i64| v.rem_euclid(SCALE) as f32 / SCALE as f32;
        let phase = (frac(sx - hx), frac(sz - hz));
        let anchor = (hover[0].round() + phase.0, hover[2].round() + phase.1);
        append_build_grid(verts, indices, scmap, world, session.human_army, anchor, zoom_boost);
    }
    let mut cache = session.hud_cache.borrow_mut();
    let sites = cache.site_boxes(&session.world, session.human_army);
    append_site_grids(verts, indices, scmap, sites, placing, zoom_boost);
}

/// Sites that keep their grid at once; beyond this the nearest-to-first rule would cost more
/// lines than it helps (a grid patch is about 200 short beams).
const SITE_GRID_MAX: usize = 24;
/// Metres of grid drawn around a site's footprint.
const SITE_GRID_MARGIN: i64 = 2;

/// Owner playtest: the build grid stays around every structure the player's builders are
/// laying, until it is finished, so the next placement can still be lined up with it. The same
/// 1 m lines as [`append_build_grid`], fainter, on a patch of the footprint plus
/// [`SITE_GRID_MARGIN`] metres, with the footprint outlined. `skip_near` is the cursor cell while
/// a structure is being placed: a site inside the cursor grid is already covered by it.
pub(crate) fn append_site_grids(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    scmap: &ScMap,
    sites: &[crate::skirmish::RectBox],
    skip_near: Option<[f32; 3]>,
    zoom_boost: f32,
) {
    // Thinner and fainter than the cursor grid: many sites at once must not shout.
    let w = (0.018 * zoom_boost.sqrt()).clamp(0.015, 0.05);
    // Drawn through the alpha-blended overlay mesh, so this really is 11 % opacity.
    let col = [0.60, 0.88, 1.0, 0.11];
    let pt = |x: f32, z: f32| [x, sample_terrain_y(scmap, x, z) + 0.10, z];
    for rect in sites.iter().take(SITE_GRID_MAX) {
        // Lines start at the footprint's own edges, so the building always covers whole
        // squares (owner playtest: never half ones), whatever metre it was placed on.
        let m = SITE_GRID_MARGIN;
        let (ox, oz) = (rect.x0 as f32 / SCALE as f32, rect.z0 as f32 / SCALE as f32);
        let nx = -(-(rect.x1 - rect.x0)).div_euclid(SCALE) + m;
        let nz = -(-(rect.z1 - rect.z0)).div_euclid(SCALE) + m;
        let covered = skip_near.is_some_and(|h| {
            let (cx, cz) = (h[0], h[2]);
            ox - m as f32 >= cx - 14.0
                && ox + nx as f32 <= cx + 14.0
                && oz - m as f32 >= cz - 14.0
                && oz + nz as f32 <= cz + 14.0
        });
        if !covered {
            for i in -m..=nx {
                for k in -m..nz {
                    let (x, z) = (ox + i as f32, oz + k as f32);
                    append_beam(verts, indices, pt(x, z), pt(x, z + 1.0), w, col);
                }
            }
            for k in -m..=nz {
                for i in -m..nx {
                    let (x, z) = (ox + i as f32, oz + k as f32);
                    append_beam(verts, indices, pt(x, z), pt(x + 1.0, z), w, col);
                }
            }
        }
        append_box_outline(verts, indices, scmap, *rect, 0.03, 0.12, [0.45, 0.95, 0.8, 0.30]);
    }
}

pub(crate) fn append_build_placement_ghost(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    zoom_boost: f32,
) {
    let world = &session.world;
    if let (Some(btype), Some(hover), None) = (&session.build_mode, session.hover_world, session.ui.build_drag) {
        let hx = world_f32_to_milli(hover);
        let role = world.catalog().get(btype).map(|t| t.role);
        if role == Some(Role::Extractor) {
            let (pos, ok) = match world.snap_extractor(hx.0, hx.1) {
                Some((_, p)) => (p, true),
                None => (world.snap_build_pos(btype, hx.0, hx.1), false),
            };
            if let Some(mut grid) = world.site_cell_grid(btype, pos.0, pos.1) {
                grid.cells.fill(ok);
                append_build_box_ghost(verts, indices, scmap, &grid, zoom_boost, false);
            }
        } else if role == Some(Role::Hydro) {
            let (pos, ok) = match world.snap_hydro(hx.0, hx.1) {
                Some((_, p)) => (p, true),
                None => (world.snap_build_pos(btype, hx.0, hx.1), false),
            };
            if let Some(mut grid) = world.site_cell_grid(btype, pos.0, pos.1) {
                grid.cells.fill(ok);
                append_build_box_ghost(verts, indices, scmap, &grid, zoom_boost, false);
            }
        } else if let Some(anchor_id) = session.adjacency_hover_anchor(hx, btype) {
            if let Some(anchor) = world.unit(anchor_id) {
                append_box_outline(
                    verts,
                    indices,
                    scmap,
                    anchor.footprint_box(),
                    (0.11 * zoom_boost.sqrt()).clamp(0.08, 0.38),
                    0.34,
                    [0.35, 0.92, 1.0, 0.35],
                );
            }
            for ((sx, sz), ok) in session.adjacency_ring_preview(anchor_id, btype) {
                if let Some(mut grid) = world.site_cell_grid(btype, sx, sz) {
                    if !ok && grid.all_free() {
                        grid.cells.fill(false);
                    }
                    append_build_box_ghost(verts, indices, scmap, &grid, zoom_boost, true);
                }
            }
        } else {
            let (sx, sz) = session.snap_single_build_pos(btype, hx);
            if let Some(grid) = world.site_cell_grid(btype, sx, sz) {
                append_build_box_ghost(verts, indices, scmap, &grid, zoom_boost, false);
            }
        }
    }
    // SEB-12: template ghost — one placement box per mapped site, exactly what a
    // click at the cursor would queue (blocked cells draw red, as for one building).
    if session.build_mode.is_none()
        && let Some(hover) = session.hover_world.filter(|_| session.ui.template_mode.is_some())
    {
        let at = world_f32_to_milli(hover);
        for (ty, (x, y)) in session.template_preview_sites(at) {
            if let Some(grid) = world.site_cell_grid(&ty, x, y) {
                append_build_box_ghost(verts, indices, scmap, &grid, zoom_boost, false);
            }
        }
    }
}

/// Phase 60: terrain-draped rectangular outline for `rect` (subdivided per metre so edges
/// follow uneven ground cleanly).
pub(crate) fn append_box_outline(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    scmap: &ScMap,
    rect: crate::skirmish::RectBox,
    half_width: f32,
    y_bias: f32,
    color: [f32; 4],
) {
    let scale = SCALE as f32;
    let x0 = rect.x0 as f32 / scale;
    let z0 = rect.z0 as f32 / scale;
    let x1 = rect.x1 as f32 / scale;
    let z1 = rect.z1 as f32 / scale;
    let sx = ((x1 - x0).round() as u32).max(1);
    let sz = ((z1 - z0).round() as u32).max(1);
    let pt = |x: f32, z: f32| [x, sample_terrain_y(scmap, x, z) + y_bias, z];

    for i in 0..sx {
        let a = x0 + (x1 - x0) * (i as f32 / sx as f32);
        let b = x0 + (x1 - x0) * ((i + 1) as f32 / sx as f32);
        append_beam(verts, indices, pt(a, z0), pt(b, z0), half_width, color);
        append_beam(verts, indices, pt(a, z1), pt(b, z1), half_width, color);
    }
    for i in 0..sz {
        let a = z0 + (z1 - z0) * (i as f32 / sz as f32);
        let b = z0 + (z1 - z0) * ((i + 1) as f32 / sz as f32);
        append_beam(verts, indices, pt(x0, a), pt(x0, b), half_width, color);
        append_beam(verts, indices, pt(x1, a), pt(x1, b), half_width, color);
    }
}

/// Phase 60: terrain-draped rectangular placement ghost showing every 1 m cell of `grid`
/// in green (free) or red with an X cross (blocked), framed by a bold perimeter box.
pub(crate) fn append_build_box_ghost(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    scmap: &ScMap,
    grid: &crate::skirmish::SiteCellGrid,
    zoom_boost: f32,
    highlight_ring: bool,
) {
    let scale = SCALE as f32;
    let base_x = grid.rect.x0 as f32 / scale;
    let base_z = grid.rect.z0 as f32 / scale;
    let all_ok = grid.all_free();
    // SEB-24: with a mesh ghost on top the filled cells only tint the floor.
    let fill = crate::build_ghosts::cell_fill_scale();
    let free_col = if highlight_ring { [0.16, 0.98, 0.64, 0.35 * fill] } else { [0.20, 0.92, 0.40, 0.30 * fill] };
    let blocked_col = [0.98, 0.16, 0.16, 0.35];
    let cross_col = [1.0, 0.32, 0.24, 0.40];
    let border_col = if all_ok {
        if highlight_ring { [0.24, 1.0, 0.76, 0.40] } else { [0.26, 1.0, 0.48, 0.35] }
    } else {
        [1.0, 0.20, 0.18, 0.40]
    };

    let n = [0.0, 1.0, 0.0];
    let cross_w = (0.07 * zoom_boost.sqrt()).clamp(0.05, 0.24);
    for iz in 0..grid.nz {
        let cz0 = base_z + iz as f32;
        for ix in 0..grid.nx {
            let cx0 = base_x + ix as f32;
            let ok = grid.cell_free(ix, iz);
            let inset = if ok { 0.18 } else { 0.08 };
            let x0 = cx0 + inset;
            let x1 = cx0 + 1.0 - inset;
            let z0 = cz0 + inset;
            let z1 = cz0 + 1.0 - inset;
            let col = if ok { free_col } else { blocked_col };
            let y_off = if ok { 0.22 } else { 0.25 };
            let p00 = [x0, sample_terrain_y(scmap, x0, z0) + y_off, z0];
            let p10 = [x1, sample_terrain_y(scmap, x1, z0) + y_off, z0];
            let p11 = [x1, sample_terrain_y(scmap, x1, z1) + y_off, z1];
            let p01 = [x0, sample_terrain_y(scmap, x0, z1) + y_off, z1];
            let b = verts.len() as u32;
            verts.extend_from_slice(&[
                GpuVertex { position: p00, normal: n, uv: [0.5, 0.5], color: col },
                GpuVertex { position: p10, normal: n, uv: [0.5, 0.5], color: col },
                GpuVertex { position: p11, normal: n, uv: [0.5, 0.5], color: col },
                GpuVertex { position: p01, normal: n, uv: [0.5, 0.5], color: col },
            ]);
            indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);

            if !ok {
                let c00 = [x0, p00[1] + 0.08, z0];
                let c10 = [x1, p10[1] + 0.08, z0];
                let c11 = [x1, p11[1] + 0.08, z1];
                let c01 = [x0, p01[1] + 0.08, z1];
                append_beam(verts, indices, c00, c11, cross_w, cross_col);
                append_beam(verts, indices, c10, c01, cross_w, cross_col);
            }
        }
    }

    let edge_w = (0.09 * zoom_boost.sqrt()).clamp(0.06, 0.34);
    append_box_outline(verts, indices, scmap, grid.rect, edge_w, 0.30, border_col);
}

fn normalize_or_up(v: [f32; 3]) -> [f32; 3] {
    let l2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if l2.is_finite() && l2 > 1e-12 {
        let inv = 1.0 / l2.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        [0.0, 1.0, 0.0]
    }
}

// ---------------------------------------------------------------------------
// GPU Upload Helpers, Scene, and Camera
// ---------------------------------------------------------------------------

pub fn initial_army_camera(world: &Skirmish, scmap: &ScMap, army: ArmyId, aspect: f32) -> OrbitCamera {
    let scale = SCALE as f32;
    let focus_xz = world
        .commander_of(army)
        .map(|u| (u.pos.x as f32 / scale, u.pos.y as f32 / scale))
        .or_else(|| world.army(army).map(|a| (a.start.0 as f32 / scale, a.start.1 as f32 / scale)))
        .unwrap_or((scmap.map_width * 0.5, scmap.map_height * 0.5));
    let fy = sample_terrain_y(scmap, focus_xz.0, focus_xz.1);
    let span = scmap.map_width.max(scmap.map_height).max(128.0);
    let mut cam = OrbitCamera::for_map(scmap.map_width, scmap.map_height, fy, aspect);
    cam.target = [focus_xz.0, fy, focus_xz.1];
    cam.yaw = 0.55;
    cam.pitch = 0.95;
    cam.distance = 220.0_f32.clamp(12.0, span * 1.2);
    cam.max_distance = span * 3.5;
    // Phase 141: FA's strategic zoom tilts towards top-down as the camera zooms out.
    cam.strategic_tilt = true;
    cam
}

pub fn battle_snapshot_camera(world: &Skirmish, scmap: &ScMap, aspect: f32) -> OrbitCamera {
    let scale = SCALE as f32;
    let water_y = if scmap.water.has_water { scmap.water.elevation } else { f32::NEG_INFINITY };
    let units: Vec<_> = world.units().collect();

    // Pick a unit on dry land right in the thickest active battle cluster.
    let focus = units
        .iter()
        .filter_map(|u| {
            let ux = u.pos.x as f32 / scale;
            let uz = u.pos.y as f32 / scale;
            if sample_terrain_y(scmap, ux, uz) < water_y + 0.5 {
                return None;
            }
            let recent_shot = u.last_shot.is_some_and(|(_, tick)| tick + 80 >= world.tick());
            let mut min_enemy_d2 = f32::MAX;
            let mut enemies_near = 0u64;
            let mut allies_near = 0u64;
            for o in &units {
                let dx = o.pos.x as f32 / scale - ux;
                let dz = o.pos.y as f32 / scale - uz;
                let d2 = dx * dx + dz * dz;
                if o.army != u.army {
                    if d2 < min_enemy_d2 {
                        min_enemy_d2 = d2;
                    }
                    if d2 <= 36.0 * 36.0 {
                        enemies_near += 1;
                    }
                } else if d2 <= 28.0 * 28.0 {
                    allies_near += 1;
                }
            }
            // Also check active combat near this unit vs nearest enemy distance.
            let closeness = 5000 - (min_enemy_d2.sqrt() as u64).min(5000);
            let score =
                (u64::from(recent_shot) << 44) | (enemies_near.min(63) << 36) | (allies_near.min(63) << 28) | closeness;
            Some((score, (ux, uz)))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, c)| c);

    let Some((cx, cz)) = focus else {
        return OrbitCamera::for_map(scmap.map_width, scmap.map_height, 20.0, aspect);
    };
    let cy = sample_terrain_y(scmap, cx, cz).max(water_y);

    let span = scmap.map_width.max(scmap.map_height).max(256.0);
    let mut cam = OrbitCamera::for_map(scmap.map_width, scmap.map_height, cy, aspect);
    cam.target = [cx, cy, cz];
    cam.yaw = 0.50;
    cam.pitch = 0.44;
    cam.distance = 44.0_f32.clamp(28.0, span * 0.25);
    cam
}

pub(crate) fn build_terrain_loaded_scene(
    game_dir: Option<&Path>,
    map: &MapContext,
    camera: OrbitCamera,
) -> (LoadedScene, Option<RgbaImage>) {
    let terrain_splat = game_dir.and_then(|d| scene::load_terrain_splat_data(d, &map.scmap));
    let water = game_dir.and_then(|d| scene::load_water_gpu_data(d, &map.scmap));
    let sky_cube = game_dir.and_then(|d| scene::load_sky_cubemap(d, &map.scmap));
    let sky_dome = crate::atmosphere::load_sky_dome(game_dir, &map.scmap);
    let prop_batches = game_dir.map(|d| scene::load_map_props(d, &map.scmap)).unwrap_or_default();
    let decal_batches = game_dir.map(|d| scene::load_map_decals(d, &map.scmap)).unwrap_or_default();

    let baked = if terrain_splat.is_some() {
        None
    } else {
        game_dir.and_then(|d| scene::bake_terrain_albedo(d, &map.scmap, 1024))
    };
    let textured = terrain_splat.is_some() || baked.is_some();
    let (vertices, indices, overlay_vertices, overlay_indices) =
        scene::build_terrain_and_overlay_meshes_opts(&map.scmap, None, textured, water.is_none());
    let minimap_img = decode_dds_rgba8(&map.scmap.preview_dds).ok().or_else(|| baked.clone());
    let albedo = baked.unwrap_or_else(|| RgbaImage { width: 1, height: 1, pixels: vec![255, 255, 255, 255] });
    let fc = map.scmap.lighting.fog_color;
    let scene = LoadedScene {
        title: format!("{} ({})", map.map_name, map.map_id),
        vertices,
        indices,
        overlay_vertices,
        overlay_indices,
        albedo,
        spec_glow: None,
        initial_camera: camera,
        clear_color: [
            f64::from(fc[0].clamp(0.05, 1.0)),
            f64::from(fc[1].clamp(0.05, 1.0)),
            f64::from(fc[2].clamp(0.05, 1.0)),
            1.0,
        ],
        terrain_splat,
        water,
        sky_cube,
        sky_dome,
        prop_batches,
        decal_batches,
    };
    (scene, minimap_img)
}

pub(crate) fn upload_unit_templates(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    resources: &GpuSceneResources,
    meshes: &UnitMeshCache,
) -> BTreeMap<String, GpuMeshTemplate> {
    let mut templates = BTreeMap::new();
    for (id, nm) in &meshes.by_type {
        let verts: Vec<GpuVertex> = nm
            .positions
            .iter()
            .zip(nm.normals.iter())
            .zip(nm.uvs.iter())
            .enumerate()
            .map(|(vi, ((&p, &n), &uv))| GpuVertex {
                position: p,
                normal: n,
                uv,
                color: [1.0, 1.0, 1.0, meshes.living.vertex_bone(id, vi)],
            })
            .collect();
        let tpl = resources.create_mesh_template(
            device,
            queue,
            &verts,
            &nm.indices,
            nm.albedo.as_ref(),
            nm.spec_glow.as_ref(),
            id,
        );
        templates.insert(id.clone(), tpl);
    }
    meshes.living.create_lod_templates(device, queue, resources, &mut templates);
    templates
}

/// Phase 219: FA's tarmac pads — loads the textures this map's structures can draw (on first
/// use; the rest when a pad first needs one: in the match window on a thread of its own, see
/// [`crate::tarmacs::LateTextures`]), resolves new pads against the map and rebuilds
/// the geometry when the pads or their camera-distance fade change.
pub(crate) fn sync_tarmacs(
    device: &wgpu::Device,
    resources: &mut GpuSceneResources,
    pads: &mut crate::tarmacs::PadTracker,
    world: &crate::skirmish::Skirmish,
    scmap: &crate::scmap::ScMap,
    eye: [f32; 3],
) {
    let Some(rules) = pads.rules().cloned() else { return };
    if !crate::tarmacs::enabled() || rules.book.is_empty() {
        return;
    }
    let threads = crate::jobs::default_thread_count();
    if !resources.tarmac_preloaded {
        resources.tarmac_preloaded = true;
        let factions: std::collections::BTreeSet<usize> = world
            .armies()
            .iter()
            .filter_map(|a| world.faction(a.id))
            .filter_map(|f| crate::tarmacs::faction_index(&f.commander))
            .collect();
        let wanted: Vec<String> = rules.textures_for_map(scmap, &factions).into_iter().collect();
        resources.add_tarmac_textures(device, crate::tarmacs::decode_textures(&rules, &wanted, threads));
    }
    if let Some(done) = resources.tarmac_late.as_mut().and_then(|l| l.take_ready()) {
        resources.add_tarmac_textures(device, vec![done]);
    }
    pads.resolve(scmap);
    let list = pads.pads();
    let missing: Vec<String> = list
        .iter()
        .map(|(p, _)| p.texture.clone())
        .filter(|t| !resources.tarmac_textures().contains(t))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if !missing.is_empty() {
        if let Some(late) = resources.tarmac_late.as_mut() {
            late.request(&rules, missing);
        } else {
            resources.add_tarmac_textures(device, crate::tarmacs::decode_textures(&rules, &missing, threads));
        }
    }
    let key = (pads.revision, crate::tarmacs::fade_signature(&list, eye));
    if key != resources.tarmac_key {
        let meshes = crate::tarmacs::geometry(&list, resources.tarmac_textures(), scmap, eye);
        resources.set_tarmac_geometry(device, &meshes);
        resources.tarmac_key = key;
    }
}

/// Phase 194: frame interval (ms) of the wall-clock surface animation while nothing else
/// asks for frames (paused game, speed 0, idle camera).
const AMBIENT_FRAME_MS: u64 = 33;

#[allow(clippy::too_many_arguments)] // established render entry point: device, resources and per-frame inputs
pub(crate) fn upload_frame_resources(
    device: &wgpu::Device,
    resources: &mut GpuSceneResources,
    templates: &BTreeMap<String, GpuMeshTemplate>,
    session: &PlaySession,
    map: &MapContext,
    meshes: &UnitMeshCache,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
) {
    let _p = crate::profiler::scope("render.prep_upload");
    VIEWPORT_H.store(height.max(1), std::sync::atomic::Ordering::Relaxed);
    crate::content_look::set_frame_ground(resources.ground_luma());
    // Phase 41: dynamic terrain marks (rebuilt only when the tracker's revision moves).
    {
        let _p = crate::profiler::scope("render.decals");
        let mut t = session.decals.borrow_mut();
        t.pads.set_rules(meshes.living.tarmac_rules());
        {
            let _o = crate::profiler::scope("render.decals.observe");
            t.observe(&session.world);
        }
        // Only the kinds that changed since their last upload are rebuilt.
        let _g = crate::profiler::scope("render.decals.geometry");
        for k in 0..crate::decals::KINDS {
            if resources.dyn_decal_rev[k] != t.kind_rev[k] {
                let (v, i) = t.geometry(k, &map.scmap);
                resources.set_dynamic_decals(device, k, &v, &i);
                resources.dyn_decal_rev[k] = t.kind_rev[k];
            }
        }
        drop(_g);
        let _q = crate::profiler::scope("render.tarmacs");
        sync_tarmacs(device, resources, &mut t.pads, &session.world, &map.scmap, camera.eye_position());
    }
    {
        // Phase 153: trees knocked over / set on fire by what the world shows (render only).
        // SEB-10: sim-destroyed props fell exactly (the echo still covers decorative trees).
        let _p = crate::profiler::scope("render.trees");
        let sites = resources.tree_sites();
        if !sites.is_empty() {
            let mut t = session.trees.borrow_mut();
            t.observe(&session.world, &sites);
            let now = session.world.tick() as f32 + session.interp.borrow().alpha();
            let anim = t.animating(now);
            if t.revision != resources.trees_rev || anim || t.was_animating {
                resources.set_felled_trees(device, &t.poses(now));
                resources.trees_rev = t.revision;
            }
            t.was_animating = anim;
            let fires = t.take_fires();
            if !fires.is_empty() {
                meshes.living.spawn_tree_fires(&fires);
            }
        }
    }
    // Phase 153: with shadows off, soft contact blobs ground land units and nearby trees.
    {
        let _p = crate::profiler::scope("render.contact_shadows");
        let (fade, _) = crate::mesh_lod::icon_fade(crate::mesh_lod::lod_distance(camera));
        if resources.shadow_quality().enabled() || fade <= 0.0 {
            resources.set_contact_shadows(device, &[], &[]);
        } else {
            let world = &session.world;
            let viewer = session.fog_viewer();
            let s = SCALE as f32;
            let units: Vec<crate::contact_shadows::Blob> = world
                .units()
                .filter(|u| {
                    u.alive
                        && u.carried_by.is_none()
                        && !u.role.is_structure()
                        && matches!(
                            u.domain,
                            crate::flowfield::NavDomain::Land | crate::flowfield::NavDomain::Amphibious
                        )
                        && viewer
                            .is_none_or(|a| world.intel_visibility(a, u) == crate::skirmish::IntelVisibility::Visible)
                })
                .map(|u| {
                    let (x, z) = session.unit_visual_xz(u);
                    // The drawn footprint (blueprint SizeX / SizeZ at the 1.15 mobile render
                    // scale), a little wider so the soft rim shows around the hull.
                    let r = u.radius as f32 / s;
                    let (sx, sy, sz) = world.catalog().get(&u.type_id).map_or((r, r, r), |t| {
                        (t.size[0] as f32 / s * 0.5, t.size[1] as f32 / s, t.size[2] as f32 / s * 0.5)
                    });
                    // Twice the drawn half footprint (1.15 mobile render scale), so the soft
                    // rim shows around the hull, leaning the way the map's sun casts.
                    let k = 1.15 * 2.0;
                    let (rx, rz) = ((sx.max(r * 0.8) * k).clamp(0.6, 16.0), (sz.max(r * 0.8) * k).clamp(0.6, 16.0));
                    let o = crate::contact_shadows::sun_offset(map.scmap.lighting.sun_direction, sy * 1.15);
                    let yaw = u.heading_mrad as f32 / 1000.0;
                    let alpha = crate::contact_shadows::UNIT_ALPHA * fade;
                    crate::contact_shadows::Blob { x: x + o[0], z: z + o[1], rx, rz, yaw, alpha }
                })
                .collect();
            let blobs = crate::contact_shadows::with_trees(
                units,
                &resources.tree_sites(),
                [camera.target[0], camera.target[2]],
                map.scmap.lighting.sun_direction,
            );
            let (v, i) = crate::contact_shadows::geometry(&blobs, &map.scmap);
            resources.set_contact_shadows(device, &v, &i);
        }
    }
    // Phase 77: every view applies the mesh → icon fade of this camera distance.
    let (mesh_fade, _) = crate::mesh_lod::icon_fade(crate::mesh_lod::lod_distance(camera));
    resources.set_unit_mesh_fade(mesh_fade);
    let shadow_views: Vec<crate::gpu_cull::CullView> =
        resources.shadow_cull_views(camera).into_iter().map(|v| v.with_mesh_fade(mesh_fade)).collect();
    // Phase 76: the water reflection is one more cull view (units posed for it too).
    let refl_view = resources.reflection_cull_view(camera).map(|v| v.with_mesh_fade(mesh_fade));
    let pose_views: Vec<crate::gpu_cull::CullView> = shadow_views.iter().copied().chain(refl_view).collect();
    meshes.living.set_ribbon_wakes(resources.water2_active());
    let (batches, dyn_mesh) = build_skirmish_render_frame_ex(session, &map.scmap, meshes, camera, &pose_views);
    if resources.water2_active() {
        let _p = crate::profiler::scope("render.wakes");
        let alpha = session.interp.borrow().alpha();
        let alpha_bits = alpha.to_bits();
        let mut w = session.wakes.borrow_mut();
        w.observe(&session.world, session.fog_viewer());
        if w.revision != resources.wake_rev || (!w.is_empty() && w.last_alpha_bits != alpha_bits) {
            let (v, i) = w.geometry_at(map.scmap.water.elevation, alpha);
            resources.set_wakes(device, &v, &i);
            resources.wake_rev = w.revision;
            w.last_alpha_bits = alpha_bits;
        }
        drop(w);
        resources.update_shore_waves(device, camera);
    }
    {
        let _p = crate::profiler::scope("render.upload_units");
        let view = crate::gpu_cull::CullView::new(&camera.view_proj_matrix(), crate::mesh_lod::lod_eye(camera))
            .with_lod(crate::mesh_lod::lod_bias(), true)
            .with_mesh_fade(mesh_fade);
        let pool = Some(meshes.living.render_pool());
        resources.set_unit_draw_list(device, &batches, templates, &view, &shadow_views, refl_view.as_ref(), pool);
        let segs: Vec<(&[GpuVertex], &[u32])> =
            dyn_mesh.segs.iter().map(|(v, i)| (v.as_slice(), i.as_slice())).collect();
        resources.set_dynamic_segments(device, &segs, pool);
        resources.set_soft_overlay(device, &dyn_mesh.soft.0, &dyn_mesh.soft.1);
    }
    let fow_viewer = session.fog_viewer();
    {
        let _p = crate::profiler::scope("render.upload_living");
        let interp = session.interp.borrow();
        meshes.living.upload(device, resources, &session.world, &interp, &map.scmap, fow_viewer, camera, width, height);
    }

    let _p = crate::profiler::scope("render.hud");
    let mut g = hud::build_hud_geometry_split(session, map, camera, width, height, crate::settings::ui_theme());
    // SEB-47: debug overlays follow the UI scale like the rest of the HUD.
    let ui_k = crate::settings::ui_scale_for(width, height);
    crate::profiler::append_overlay(
        &mut g.bg_v,
        &mut g.bg_i,
        &mut g.fg_v,
        &mut g.fg_i,
        width as f32,
        height as f32,
        ui_k,
    );
    // Phase 82: adaptive AI level / measured lead above the F12 overlay.
    if crate::profiler::overlay_visible() {
        let mut y = 50.0 * ui_k;
        for (ai, st) in session.ais.iter().filter_map(|ai| ai.adaptive_status().map(|st| (ai, st))) {
            let line = format!("AI {} ADAPTIVE LEVEL {} / 1000  LEAD {:+}", ai.army, st.level, st.lead);
            let (fw, fh) = (width as f32, height as f32);
            crate::hud::draw_text(
                &mut g.fg_v,
                &mut g.fg_i,
                12.0 * ui_k,
                y,
                1.4 * ui_k,
                &line,
                [0.95, 0.85, 0.5, 1.0],
                fw,
                fh,
            );
            y -= 12.0 * ui_k;
        }
    }
    session.latency_probe.append_hud_overlay(
        &mut g.bg_v,
        &mut g.bg_i,
        &mut g.fg_v,
        &mut g.fg_i,
        session.selected.len(),
        width as f32,
        height as f32,
        ui_k,
    );
    let _hu = crate::profiler::scope("render.hud_upload");
    resources.set_hud(device, &g.mm_v, &g.mm_i, &g.bg_v, &g.bg_i, &g.ic_v, &g.ic_i, &g.fg_v, &g.fg_i);
    resources.set_hud_blur(device, &g.blur_v, &g.blur_i);
    resources.set_hud_dots(device, &g.dots);
    resources.set_hud_ttf(device, &g.ttf_v, &g.ttf_i);
    // U-35: fallback-font glyphs (CJK, ...) and the glyph cache they sample.
    if !g.gl_i.is_empty() {
        resources.sync_hud_glyph_texture(device, &hud::hud_glyph_fonts());
    }
    resources.set_hud_glyphs(device, &g.gl_v, &g.gl_i);
}

pub(crate) fn upload_hud_icons(
    game_dir: Option<&Path>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    resources: &mut GpuSceneResources,
    session: &PlaySession,
    meshes: &UnitMeshCache,
) {
    // Phase 23/37: grid atlas of every catalog unit icon, TrueType HUD font atlas, and FA localization tables.
    if let Some(dir) = game_dir {
        // SEB-117: the adjacency link styles come from `effects.scd`; build the table now so
        // the first frame that draws a link does not stall inside `render.ui_overlays`.
        crate::adjacency_view::warm_link_style(dir);
        crate::loc::init(dir);
        let hud_fonts = std::sync::Arc::new(crate::ui_kit::Fonts::load(dir));
        if hud_fonts.has_faces() {
            resources.set_hud_font_texture(device, queue, &hud_fonts.atlas);
        }
        // U-35: published with or without TrueType faces: their fallback chain draws the
        // HUD characters the primary font (or the 3x5 font) lacks.
        hud::set_hud_fonts(Some(hud_fonts));
    } else {
        hud::set_hud_fonts(None);
    }
    // Phase 142b: FA build icons where the install has them; a distinct
    // mesh-silhouette icon for every other unit (content factions, missing
    // DDS, no install), plus FA order icons / original pictograms. The HUD
    // is therefore complete with no install and no blank slot anywhere.
    let cat = session.world.catalog();
    let ids = crate::command_card::atlas_icon_ids(cat);
    let base = game_dir.and_then(|dir| crate::command_card::load_icon_atlas(dir, &ids)).unwrap_or_else(|| {
        (crate::dds_decode::RgbaImage { width: 1024, height: 64, pixels: vec![0u8; 1024 * 64 * 4] }, Vec::new())
    });
    let found: std::collections::HashSet<&str> = base.1.iter().map(String::as_str).collect();
    crate::hud_alerts::load_fa_top_bar_metrics(game_dir);
    let mut extra = crate::command_card::order_icons(game_dir);
    extra.extend(crate::command_card::hud_top_icons(game_dir));
    // Phase 198: enhancement pictograms (and FA's enhancement buttons when installed).
    extra.extend(crate::upgrades::enhancement_icons(game_dir));
    // Phase 149: symbol tiles for content factions (and for every faction
    // with the panel-symbols option); the pale mesh silhouettes are gone.
    // FA unit pictures stay for FA factions by default, even where the
    // install has no icon (the mesh fallback below covers those).
    let panel_symbols = crate::settings::panel_symbols();
    let human_rgb = army_rgb(&session.world, session.human_army);
    let sym_types: Vec<&crate::skirmish::UnitType> = ids
        .iter()
        .filter(|id| !found.contains(id.as_str()))
        .filter_map(|id| cat.get(id))
        .filter(|t| crate::command_card::uses_symbol_tile(t, panel_symbols))
        .collect();
    let callsigns = crate::strategic_icons::assign_callsigns(&sym_types);
    // Faction key per type id (for the tile tint), from the roster lists.
    let faction_of = |id: &str| -> &str {
        cat.factions
            .iter()
            .find(|f| {
                f.commander == id
                    || f.factory == id
                    || f.land_units.iter().any(|u| u == id)
                    || f.t2_land_units.iter().any(|u| u == id)
                    || f.t3_land_units.iter().any(|u| u == id)
                    || f.air_units.iter().any(|u| u == id)
            })
            .map(|f| f.key.as_str())
            .unwrap_or("")
    };
    for id in &ids {
        if found.contains(id.as_str()) {
            continue;
        }
        let Some(t) = cat.get(id) else { continue };
        if crate::command_card::uses_symbol_tile(t, panel_symbols) {
            let cs = callsigns.get(&t.id).cloned().unwrap_or_else(|| crate::strategic_icons::callsign(&t.name, &t.id));
            extra.push((
                id.clone(),
                crate::command_card::symbol_icon(
                    t,
                    human_rgb,
                    crate::command_card::faction_tile_bg(faction_of(id)),
                    &cs,
                ),
            ));
            continue;
        }
        let Some(m) = meshes.mesh(id) else { continue };
        let spec = crate::strategic_icons::classify(t, None);
        extra.push((
            id.clone(),
            crate::command_card::mesh_icon(
                &m.positions,
                &m.indices,
                [0.62, 0.68, 0.75, 1.0],
                spec,
                (t.size[0] as f32 / crate::sim::SCALE as f32, t.size[2] as f32 / crate::sim::SCALE as f32),
                t.weapons.len().min(255) as u8,
                crate::command_card::icon_variant(&t.id),
            ),
        ));
    }
    let (atlas, all_ids) = crate::command_card::extend_atlas(base, extra);
    resources.set_hud_icons_texture(device, queue, &atlas);
    crate::command_card::set_atlas_ids(Some(all_ids));
}

// ---------------------------------------------------------------------------
// Offscreen PNG snapshot renderer
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)] // established offscreen render entry point used by several CLI commands
pub fn render_skirmish_snapshot(
    game_dir: Option<&Path>,
    session: &PlaySession,
    map: &MapContext,
    meshes: &UnitMeshCache,
    width: u32,
    height: u32,
    out_path: &Path,
    camera_override: Option<OrbitCamera>,
) -> Result<String, String> {
    render_skirmish_snapshot_fixed(game_dir, session, map, meshes, width, height, out_path, camera_override, None)
}

/// Phase 147: [`render_skirmish_snapshot`] with the shader clock pinned
/// (`Some(1.0)` in the playtest reproducer, like `FARUST_FIXED_TIME`).
#[allow(clippy::too_many_arguments)]
pub fn render_skirmish_snapshot_fixed(
    game_dir: Option<&Path>,
    session: &PlaySession,
    map: &MapContext,
    meshes: &UnitMeshCache,
    width: u32,
    height: u32,
    out_path: &Path,
    camera_override: Option<OrbitCamera>,
    fixed_time: Option<f32>,
) -> Result<String, String> {
    if width == 0 || height == 0 {
        return Err("render dimensions must be non-zero".to_string());
    }
    let aspect = width as f32 / height as f32;
    let scripted_camera = camera_override.is_none();
    let mut camera =
        camera_override.unwrap_or_else(|| initial_army_camera(&session.world, &map.scmap, session.human_army, aspect));
    camera.set_aspect(width, height);
    // Phase 101: a snapshot taken during a scripted cinematic frames the camera track (eased
    // between the previous key and the current one), like the live camera.
    if scripted_camera
        && let Some(rt) = session.world.mission()
        && rt.nis_active(session.world.tick())
        && let Some((i, f)) = crate::mission::camera_track_at(&rt.camera_track, session.world.tick())
    {
        let k = rt.camera_track[i];
        let to = (k.at.0 as f32 / 1000.0, k.at.1 as f32 / 1000.0);
        let (from, from_d) = match i.checked_sub(1).map(|j| rt.camera_track[j]) {
            Some(p) => ((p.at.0 as f32 / 1000.0, p.at.1 as f32 / 1000.0), p.zoom.map_or(camera.distance, |z| z as f32)),
            None => ((camera.target[0], camera.target[2]), camera.distance),
        };
        let (x, z) = (from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
        camera.target = [x, sample_terrain_y(&map.scmap, x, z), z];
        if let Some(zm) = k.zoom {
            camera.distance = from_d + (zm as f32 - from_d) * f;
        }
    }
    // Test hook: `FARUST_SNAPSHOT_SELECT=1` pre-selects the human army so selection overlays
    // (range rings, stats card) appear in offscreen snapshots. Phase 23: `=acu`, `=engineer`,
    // `=factory` (with a queue) or `=enhance` (ACU mid-enhancement) select one unit class for
    // the command card / queue / enhancement panels; `FARUST_SNAPSHOT_HOVER=card` hovers the
    // first card entry (tooltip), `FARUST_SNAPSHOT_TAB=N` picks the card tech tab.
    if let Some(dir) = game_dir {
        crate::loc::init(dir);
    }
    // Phase 101: mission snapshots show the line being said (the cinematic subtitle).
    let talking;
    let session = if session.world.mission().is_some_and(|rt| !rt.log.is_empty())
        && session.ui.transmissions.subtitle().is_none()
    {
        let mut s = session.clone();
        s.pump_transmissions();
        s.ui.transmissions.update(0.5, None);
        s.ui.transmissions.update(0.5, None);
        talking = s;
        &talking
    } else {
        session
    };
    let preselected;
    let session = if let Ok(sel) = std::env::var("FARUST_SNAPSHOT_SELECT") {
        let mut s = session.clone();
        if !crate::command_card::snapshot_select(&mut s, sel.trim()) {
            s.preselect_army_for_snapshot();
        }
        if let Some(t) = std::env::var("FARUST_SNAPSHOT_TAB").ok().and_then(|v| v.trim().parse::<u8>().ok()) {
            s.set_card_tab(t);
        }
        if let Ok(hov) = std::env::var("FARUST_SNAPSHOT_HOVER") {
            let layout = HudLayout::compute(&s, width, height);
            let hspec = hov.trim().to_ascii_lowercase();
            let (kind, idx) = match hspec.split_once(':') {
                Some((k, n)) => (k, n.parse::<usize>().unwrap_or(0)),
                None => (hspec.as_str(), 0),
            };
            let target_rect = match kind {
                "card" => layout.card.slots.get(idx).copied(),
                "order" => layout.buttons.get(idx).map(|b| [b.x, b.y, b.w, b.h]),
                "enhance" => layout.enh.as_ref().and_then(|e| e.rows.get(idx).map(|(r, _, _)| *r)),
                "group" => layout.card.groups.get(idx).map(|(r, _)| *r),
                "tab" => layout.card.tabs.get(idx).map(|(r, _)| *r),
                _ => None,
            };
            if let Some(r) = target_rect {
                // Layout rects are logical; the cursor is in physical pixels.
                let (cx, cy) = ((r[0] + r[2] * 0.5) * layout.scale, (r[1] + r[3] * 0.5) * layout.scale);
                s.ui.cursor_px = Some((cx, cy));
                s.ui.hud_hover = layout.hit_test_button(cx, cy);
            }
        }
        // Phase 100: `FARUST_SNAPSHOT_WHEEL=1` opens the ping wheel mid-screen (MOVE hovered).
        if std::env::var("FARUST_SNAPSHOT_WHEEL").is_ok() {
            let layout = HudLayout::compute(&s, width, height);
            let c = (layout.width * 0.5, layout.height * 0.42);
            s.open_ping_wheel(c, (map.size.0 / 2, map.size.1 / 2));
            if let Some(w) = s.ui.ping_wheel.as_mut() {
                w.hover = Some(crate::ui_parity::WheelItem::Move);
            }
            s.send_ping_kind(crate::chat::PingKind::Marker, map.size.0 / 3, map.size.1 / 3);
        }
        let scale = SCALE as f32;
        let pts: Vec<(f32, f32)> = s
            .selected
            .iter()
            .filter_map(|id| s.world.unit(*id))
            .map(|u| (u.pos.x as f32 / scale, u.pos.y as f32 / scale))
            .collect();
        if !pts.is_empty() {
            let n = pts.len() as f32;
            let cx = pts.iter().map(|p| p.0).sum::<f32>() / n;
            let cz = pts.iter().map(|p| p.1).sum::<f32>() / n;
            camera.target = [cx, sample_terrain_y(&map.scmap, cx, cz), cz];
            camera.distance = camera.distance.max(110.0);
        }
        preselected = s;
        &preselected
    } else {
        session
    };
    // Phase 174: `FARUST_SNAPSHOT_HELP=overlay` opens the F1 hotkey overlay, `=hint:<id>`
    // shows a first-time hint card (`adjacency`, `overflow`, `stall`, ...).
    let helped;
    let session = if let Ok(spec) = std::env::var("FARUST_SNAPSHOT_HELP") {
        let mut s = session.clone();
        let spec = spec.trim().to_ascii_lowercase();
        if spec == "overlay" {
            s.ui.hotkey_overlay = Some(crate::help::HotkeyOverlay::default());
        } else if let Some(h) = spec.strip_prefix("hint:").and_then(crate::hints::HintId::from_id) {
            s.ui.hints.load(true, "");
            s.ui.hints.current = Some((h, 0.0));
        }
        helped = s;
        &helped
    } else {
        session
    };
    // Phase 111: `FARUST_SNAPSHOT_PAD=radial|orders|overlay[,shapes]` — pad prompts, the
    // build / order radial menu or the gamepad controls overlay.
    let padded;
    let session = if let Ok(spec) = std::env::var("FARUST_SNAPSHOT_PAD") {
        let mut s = session.clone();
        let spec = spec.trim().to_ascii_lowercase();
        let style = if spec.contains("shapes") {
            crate::pad_input::GlyphStyle::Shapes
        } else {
            crate::pad_input::GlyphStyle::Letters
        };
        crate::pad_input::note_pad(style);
        s.ui.pad.style = style;
        if spec.contains("radial") || spec.contains("orders") {
            s.select_commander();
            let kind = if spec.contains("orders") {
                crate::pad_match::RadialKind::Order
            } else {
                crate::pad_match::RadialKind::Build
            };
            s.pad_open_radial(kind, None);
            if let Some(r) = s.ui.pad.radial.as_mut() {
                r.hover = Some(0);
            }
        }
        if spec.contains("overlay") {
            s.ui.hotkey_overlay = Some(crate::help::HotkeyOverlay::default());
        }
        padded = s;
        &padded
    } else {
        session
    };
    // Phase 266: `FARUST_SNAPSHOT_ALLY=1` makes army 1 an ally who stalls and asks, so
    // stills show the ally strip; `=pop` also opens its popover.
    let allied;
    let session = if let Ok(spec) = std::env::var("FARUST_SNAPSHOT_ALLY") {
        let mut s = session.clone();
        if s.world.armies().len() > 1 {
            s.world.set_alliance(0, 1, crate::skirmish::ALLIANCE_ALLY);
            s.world.issue(1, crate::skirmish::Command::Ask { resource: 0, amount: 1_200_000 });
            for _ in 0..3 {
                s.step_sim();
            }
            s.world.armies_mut()[1].eff_mass_ppm = 620_000;
            if spec.trim() == "pop" {
                s.ally_popover = Some(1);
            }
        }
        allied = s;
        &allied
    } else {
        session
    };
    // Phase 267: `FARUST_SNAPSHOT_NOTIF=1` shows a stack of three notifications
    // (an ask with its Give button on top); `=history` also opens the history.
    let notified;
    let session = if let Ok(spec) = std::env::var("FARUST_SNAPSHOT_NOTIF") {
        let mut s = session.clone();
        if s.world.armies().len() > 1 {
            s.world.set_alliance(0, 1, crate::skirmish::ALLIANCE_ALLY);
            s.world.issue(1, crate::skirmish::Command::Ask { resource: 0, amount: 1_200_000 });
            for _ in 0..3 {
                s.step_sim();
            }
            let tick = s.world.tick();
            s.notifications.push(
                crate::notifications::NotifKind::BuildDone,
                tick,
                "Land factory".into(),
                None,
                None,
                0,
                0,
            );
            s.notifications.push(
                crate::notifications::NotifKind::GiftReceived,
                tick,
                "Bob".into(),
                None,
                Some(1),
                0,
                0,
            );
            if spec.trim() == "history" {
                s.notif_history_open = true;
            }
        }
        notified = s;
        &notified
    } else {
        session
    };
    let (scene, minimap_img) = build_terrain_loaded_scene(game_dir, map, camera.clone());

    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no compatible Vulkan/GPU adapter found".to_string())?;
    let adapter_info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let msaa4_ok = viewer::hdr_msaa4_supported(&adapter);
    crate::settings::set_panel_blur_supported(viewer::panel_blur_supported(&adapter, format));
    let mut resources = GpuSceneResources::new(&device, &queue, &scene, format, width, height, msaa4_ok, &camera);
    if fixed_time.is_some() {
        resources.set_fixed_time(fixed_time);
    }
    resources.enable_gpu_culling(&adapter, &device);
    if let Some(ref mm) = minimap_img {
        resources.set_minimap_texture(&device, &queue, mm);
    }
    resources.set_dynamic_decal_textures(&device, &queue, &scene::load_dynamic_decal_textures(game_dir));
    upload_hud_icons(game_dir, &device, &queue, &mut resources, session, meshes);
    let templates = upload_unit_templates(&device, &queue, &resources, meshes);
    upload_frame_resources(&device, &mut resources, &templates, session, map, meshes, &camera, width, height);

    let pixels = render_to_rgba(&device, &queue, &mut resources, width, height, scene.clear_color)?;
    write_rgba_png(out_path, width, height, &pixels)?;

    Ok(format!("{} ({:?})", adapter_info.name, adapter_info.backend))
}

/// Phase 140: draws one frame of `resources` offscreen (sRGB RGBA8, `width × height`) and
/// reads it back (tightly packed rows).
pub(crate) fn render_to_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    resources: &mut GpuSceneResources,
    width: u32,
    height: u32,
    clear_color: [f64; 4],
) -> Result<Vec<u8>, String> {
    let (resolve_tex, resolve_view) = viewer::create_attachment(
        device,
        width,
        height,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        "play_snap_resolve",
    );

    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let unpadded_bpr = width * 4;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("play_snap_readback"),
        size: u64::from(padded_bpr) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("play_snap_encoder") });
    resources.encode_draw(&mut encoder, &resolve_view, clear_color);
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &resolve_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit(Some(encoder.finish()));

    let slice = readback_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv()
        .map_err(|e| format!("readback channel failed: {e}"))?
        .map_err(|e| format!("GPU buffer map failed: {e}"))?;

    let mapped = slice.get_mapped_range();
    let mut pixels = Vec::with_capacity((unpadded_bpr * height) as usize);
    for row in 0..height as usize {
        let start = row * padded_bpr as usize;
        pixels.extend_from_slice(&mapped[start..start + unpadded_bpr as usize]);
    }
    drop(mapped);
    readback_buf.unmap();
    Ok(pixels)
}

/// Phase 140: writes tightly packed RGBA8 pixels as a PNG (parent directories created).
pub(crate) fn write_rgba_png(out_path: &Path, width: u32, height: u32, pixels: &[u8]) -> Result<(), String> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let file = File::create(out_path).map_err(|e| format!("failed to create {}: {e}", out_path.display()))?;
    let mut png_enc = png::Encoder::new(BufWriter::new(file), width, height);
    png_enc.set_color(png::ColorType::Rgba);
    png_enc.set_depth(png::BitDepth::Eight);
    let mut writer = png_enc.write_header().map_err(|e| format!("png header error: {e}"))?;
    writer.write_image_data(pixels).map_err(|e| format!("png write error: {e}"))
}

// ---------------------------------------------------------------------------
// Interactive playable window (`winit` + `wgpu`)
// ---------------------------------------------------------------------------

pub fn run_play_window(
    game_dir: Option<&Path>,
    session: PlaySession,
    map: MapContext,
    meshes: UnitMeshCache,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let event_loop = EventLoop::new().map_err(|e| format!("failed to create event loop: {e}"))?;
    let mut app = PlayApp::new(game_dir, session, map, meshes, width, height);
    event_loop.run_app(&mut app).map_err(|e| format!("event loop error: {e}"))?;
    if let Some(err) = app.init_err.take() {
        return Err(err);
    }
    Ok(())
}

/// SEB-40: [`run_play_window`] that hands the final world back: the session must set
/// `exit_at_match_end`, and the window then closes itself at match end with the frozen
/// final world. A window closed by hand (or never reaching match end) is an error.
pub fn run_play_window_handoff(
    game_dir: Option<&Path>,
    session: PlaySession,
    map: MapContext,
    meshes: UnitMeshCache,
    width: u32,
    height: u32,
) -> Result<Skirmish, String> {
    let event_loop = EventLoop::new().map_err(|e| format!("failed to create event loop: {e}"))?;
    let mut app = PlayApp::new(game_dir, session, map, meshes, width, height);
    event_loop.run_app(&mut app).map_err(|e| format!("event loop error: {e}"))?;
    if let Some(err) = app.init_err.take() {
        return Err(err);
    }
    app.handed_world.take().ok_or_else(|| "the match window closed before the match ended".to_string())
}

struct PlayGpuState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    resources: GpuSceneResources,
    templates: BTreeMap<String, GpuMeshTemplate>,
    camera: OrbitCamera,
    /// Phase 62: smooth pan/zoom/orbit controller for `camera`.
    smooth_cam: crate::camera::SmoothCamera,
    /// Phase 144: which armies still had a commander last frame (ACU-death shake).
    fx_prev_acu: Vec<bool>,
    /// Phase 62: monotonically increasing presented-frame counter for `--latency-probe`.
    frame_index: u64,
    /// Phase 62: cached `HudLayout` for high-rate `CursorMoved` hit-testing without hitching.
    cached_hud: Option<(u32, u32, u64, usize, HudLayout)>,
    clear_color: [f64; 4],
    modifiers: ModifiersState,
    cursor_px: Option<(f64, f64)>,
    /// Last cursor position inside the window. Kept when the cursor leaves the window, so
    /// edge scrolling continues toward the edge the cursor left through.
    edge_px: Option<(f64, f64)>,
    lmb_down_px: Option<(f64, f64)>,
    rmb_down_px: Option<(f64, f64)>,
    rmb_last_px: Option<(f64, f64)>,
    rmb_dragged: bool,
    mmb_drag: bool,
    mmb_last_px: Option<(f64, f64)>,
    /// Phase 154: hidden / minimised windows present nothing (the sim keeps running).
    occluded: bool,
    minimized: bool,
    /// Phase 154: swapchain acquire failures other than outdated / lost / timeout.
    surface_errors: u64,
    last_step: Instant,
    sim_clock: crate::interp::SimClock,
    net_pause_accum: f64,
    dirty_dynamic: bool,
    /// Phase 194: last frame asked for only because water / sky animate on the wall clock.
    last_ambient_frame: Instant,
    /// Phase 23: window focus (edge scrolling) and the OS cursor currently shown.
    focused: bool,
    cursor_icon: winit::window::CursorIcon,
    /// Phase 34: every map prop batch as loaded, and how many reclaimed props the uploaded
    /// batches already hide (re-filtered at most once a second).
    props_hidden: usize,
    props_filtered_at: Instant,
}

/// Phase 60: re-projects the current window cursor into world terrain coordinates so the
/// build ghost stays locked to the cursor even while the camera pans/zooms/orbits or when
/// entering build mode via hotkey without moving the mouse.
fn sync_hover_world(session: &mut PlaySession, st: &PlayGpuState, scmap: &ScMap) -> bool {
    let Some((cx, cy)) = st.cursor_px else {
        return session.hover_world.take().is_some();
    };
    let hud_layout = HudLayout::compute(session, st.config.width, st.config.height);
    let new_hit = if hud_layout.over_hud(cx as f32, cy as f32) {
        None
    } else {
        pick_terrain_point(&st.camera, scmap, cx as f32, cy as f32, st.config.width, st.config.height)
    };
    let changed = session.hover_world != new_hit;
    session.hover_world = new_hit;
    changed
}

/// Phase 111: the window's camera as a [`crate::pad_match::PadView`] (logical px).
struct WindowPadView<'a> {
    camera: &'a crate::camera::OrbitCamera,
    scmap: &'a ScMap,
    w: u32,
    h: u32,
    scale: f32,
}

impl crate::pad_match::PadView for WindowPadView<'_> {
    fn size(&self) -> (f32, f32) {
        (self.w as f32 / self.scale, self.h as f32 / self.scale)
    }

    fn to_world(&self, p: (f32, f32)) -> Option<(i64, i64)> {
        pick_terrain_point(self.camera, self.scmap, p.0 * self.scale, p.1 * self.scale, self.w, self.h)
            .map(world_f32_to_milli)
    }

    fn to_screen(&self, wp: (i64, i64)) -> Option<(f32, f32)> {
        let (x, z) = (wp.0 as f32 / SCALE as f32, wp.1 as f32 / SCALE as f32);
        let p = [x, sample_terrain_y(self.scmap, x, z), z];
        crate::controls::project_to_screen(self.camera, p, self.w as f32, self.h as f32)
            .map(|(sx, sy)| (sx / self.scale, sy / self.scale))
    }
}

/// How the player asked to leave a running match (pause menu / end-of-game screen).
/// A host shell (main menu, lobby) polls [`PlayApp::take_exit`] after each event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum PlayExit {
    /// Return to the main menu / lobby (standalone windows simply exit).
    ToMenu,
    /// Phase 105: return to the menu's post-game Analysis screen for this match's replay.
    ToAnalysis,
    /// Quit the program.
    Quit,
}

pub(crate) struct PlayApp {
    game_dir: Option<std::path::PathBuf>,
    session: PlaySession,
    map: MapContext,
    meshes: UnitMeshCache,
    init_size: (u32, u32),
    state: Option<PlayGpuState>,
    init_err: Option<String>,
    /// Set when the player asked to leave the match; see [`PlayExit`].
    pub(crate) exit: Option<PlayExit>,
    /// SEB-40: the frozen final world, cloned out when `exit_at_match_end` closes the
    /// window ([`run_play_window_handoff`]).
    handed_world: Option<Skirmish>,
    /// Phase 105: replay handed off to the Analysis screen on [`PlayExit::ToAnalysis`].
    pub(crate) analysis_replay: Option<(Replay, Option<ArmyId>)>,
    /// Issue #66: why the automatic replay could not be written when the match was left.
    replay_error: Option<String>,
    /// True when hosted inside another app (menu/lobby) on the same event loop: a
    /// `PlayExit::ToMenu` request must then NOT call `event_loop.exit()`.
    pub(crate) embedded: bool,
    /// Phase 90: gamepad camera / cursor and its settings (re-read every 2 s).
    pads: crate::gamepad::Gamepads,
    pad_cfg: Option<(Instant, crate::gamepad::PadConfig)>,
    /// Phase 111: the pad is dispatching synthetic clicks (they do not count as mouse input).
    pad_dispatching: bool,
    /// Owner playtest: the newest cursor position not handled yet. A fast mouse reports far more
    /// often than a frame is drawn, and each move costs a unit pick; only the last one of a
    /// batch is worked through (before any other input, and before the frame).
    pending_cursor: Option<(WindowId, winit::dpi::PhysicalPosition<f64>)>,
    cursor_flushing: bool,
    /// Phase 147: background playtest report writers (file IO off the render thread).
    playtest_jobs: Vec<std::thread::JoinHandle<Result<crate::playtest::Report, String>>>,
    /// Phase 117: opt-in per-session telemetry collector (no-op when telemetry is off).
    telemetry: Option<crate::telemetry::SessionCollector>,
    telemetry_last_frame: Option<Instant>,
}

impl Drop for PlayApp {
    fn drop(&mut self) {
        if let Some(col) = self.telemetry.take() {
            crate::telemetry::finish_session_background(col);
        }
    }
}

impl PlayApp {
    /// Works through the newest cursor position of a batch of mouse reports (see
    /// `pending_cursor`).
    fn flush_pending_cursor(&mut self, event_loop: &ActiveEventLoop) {
        let Some((window_id, position)) = self.pending_cursor.take() else { return };
        self.cursor_flushing = true;
        self.window_event(
            event_loop,
            window_id,
            WindowEvent::CursorMoved { device_id: winit::event::DeviceId::dummy(), position },
        );
        self.cursor_flushing = false;
    }

    /// Builds the windowed play app (window is created on `resumed`); also used by the
    /// in-window lobby (`lobby.rs`) to switch into the game on the same event loop.
    pub(crate) fn new(
        game_dir: Option<&Path>,
        session: PlaySession,
        map: MapContext,
        meshes: UnitMeshCache,
        width: u32,
        height: u32,
    ) -> Self {
        // Phase 93: Options -> Graphics -> Performance overlay shows F12 from the start.
        crate::profiler::apply_settings();
        PlayApp {
            game_dir: game_dir.map(Path::to_path_buf),
            session,
            map,
            meshes,
            init_size: (width.max(480), height.max(360)),
            state: None,
            init_err: None,
            exit: None,
            handed_world: None,
            analysis_replay: None,
            replay_error: None,
            embedded: false,
            pads: crate::gamepad::Gamepads::new(),
            pad_cfg: None,
            pad_dispatching: false,
            pending_cursor: None,
            cursor_flushing: false,
            playtest_jobs: Vec::new(),
            telemetry: Some(crate::telemetry::SessionCollector::new("match")),
            telemetry_last_frame: None,
        }
    }

    /// Phase 90: polls the gamepad and applies it: left stick pans, triggers zoom, the right
    /// stick moves the cursor (dispatched as ordinary cursor events, so hover, tooltips and
    /// box-select work unchanged), `select` / `command` buttons act as left / right clicks
    /// and every other binding runs its key-map action (held for pan / orbit actions).
    /// Phase 111: everything goes through [`PlaySession::pad_apply`] first (radial build /
    /// order menus, cursor snap, group cycling); the window applies its [`PadOutcome`].
    ///
    /// [`PadOutcome`]: crate::pad_match::PadOutcome
    fn pump_gamepad(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if self.pad_cfg.as_ref().is_none_or(|(t, _)| now.duration_since(*t) > Duration::from_secs(2)) {
            let cfg = crate::gamepad::PadConfig::from_settings(&crate::settings::input_settings());
            self.pad_cfg = Some((now, cfg));
        }
        let Some((_, cfg)) = self.pad_cfg.as_ref() else {
            return;
        };
        let Some(frame) = self.pads.poll(cfg) else {
            return;
        };
        if frame.is_active() {
            let style = crate::pad_input::GlyphStyle::for_pad_name(self.pads.name.as_deref());
            crate::pad_input::note_pad(style);
            self.session.ui.pad.style = style;
        }
        if frame.is_idle() || self.session.chat.is_typing() || self.session.nis_letterbox() {
            return;
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        if !st.focused {
            return;
        }
        let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
        let window_id = st.window.id();
        let (w, h) = (st.config.width, st.config.height);
        let s = crate::settings::ui_scale_for(w, h);
        let cur_phys = st.cursor_px.unwrap_or((f64::from(w) * 0.5, f64::from(h) * 0.5));
        let cursor = (cur_phys.0 as f32 / s, cur_phys.1 as f32 / s);
        let out = {
            let view = WindowPadView { camera: &st.camera, scmap: &self.map.scmap, w, h, scale: s };
            self.session.pad_apply(&frame, &view, cursor)
        };
        let Some(st) = self.state.as_mut() else {
            return;
        };
        if !self.session.menu.is_open() && !out.sticks_taken {
            if frame.pan != (0.0, 0.0) {
                self.session.caster.follow = None;
                st.smooth_cam.pan_smooth(&st.camera, frame.pan.0, frame.pan.1, bounds);
            }
            if (frame.zoom - 1.0).abs() > 1e-6 {
                st.smooth_cam.add_zoom(&mut st.camera, frame.zoom.ln() / 0.85f32.ln());
                st.resources.update_camera(&st.queue, &st.camera);
            }
        }
        if let Some(c) = out.center_on {
            let wx = (c.0 as f32 / SCALE as f32).clamp(0.0, self.map.scmap.map_width);
            let wz = (c.1 as f32 / SCALE as f32).clamp(0.0, self.map.scmap.map_height);
            let wy = sample_terrain_y(&self.map.scmap, wx, wz);
            self.session.caster.follow = None;
            st.smooth_cam.glide_to(&st.camera, [wx, wy, wz], None, None, bounds);
        }
        st.dirty_dynamic = true;
        st.window.request_redraw();
        if let Some(p) = out.cursor.filter(|_| !out.sticks_taken) {
            let nx = f64::from(p.0 * s).clamp(0.0, f64::from(w.max(1) - 1));
            let ny = f64::from(p.1 * s).clamp(0.0, f64::from(h.max(1) - 1));
            let pos = winit::dpi::PhysicalPosition::new(nx, ny);
            // Moves the OS cursor where supported (X11, Windows, macOS); Wayland keeps the
            // virtual cursor only.
            let _ = st.window.set_cursor_position(pos);
            self.window_event(
                event_loop,
                window_id,
                WindowEvent::CursorMoved { device_id: winit::event::DeviceId::dummy(), position: pos },
            );
        }
        let swap = crate::settings::mouse_swap();
        self.pad_dispatching = true;
        for (left, pressed) in out.clicks {
            // The mouse handler applies `mouse_swap`; pre-swap so select stays select.
            let button = if left != swap { MouseButton::Left } else { MouseButton::Right };
            let state = if pressed { ElementState::Pressed } else { ElementState::Released };
            self.window_event(
                event_loop,
                window_id,
                WindowEvent::MouseInput { device_id: winit::event::DeviceId::dummy(), state, button },
            );
            if self.exit.is_some() {
                self.pad_dispatching = false;
                return;
            }
        }
        for (action, pressed) in out.keys {
            use crate::camera::CameraKey as CK;
            use crate::keymap::Action as KA;
            let ck = match action {
                KA::PanUp => Some(CK::PanUp),
                KA::PanDown => Some(CK::PanDown),
                KA::PanLeft => Some(CK::PanLeft),
                KA::PanRight => Some(CK::PanRight),
                KA::OrbitLeft => Some(CK::OrbitLeft),
                KA::OrbitRight => Some(CK::OrbitRight),
                _ => None,
            };
            match (ck, pressed) {
                (Some(k), _) => {
                    if let Some(st) = self.state.as_mut() {
                        st.smooth_cam.set_key(k, pressed, &mut st.camera, bounds);
                        st.window.request_redraw();
                    }
                }
                (None, true) => self.run_key_action(action, false),
                (None, false) => {}
            }
            if self.exit.is_some() {
                break;
            }
        }
        self.pad_dispatching = false;
    }

    /// Takes the pending exit request, if the player asked to leave the match.
    #[allow(dead_code)]
    pub(crate) fn take_exit(&mut self) -> Option<PlayExit> {
        self.exit.take()
    }

    /// Issue #66: the text for the menu when the automatic replay could not be written.
    pub(crate) fn take_replay_error(&mut self) -> Option<String> {
        self.replay_error.take()
    }

    /// Phase 105: replay handed off to the post-game Analysis screen.
    pub(crate) fn take_analysis_replay(&mut self) -> Option<(Replay, Option<ArmyId>)> {
        self.analysis_replay.take()
    }

    /// Phase 137: see [`PlaySession::nemesis_handoff`].
    pub(crate) fn nemesis_handoff(&self) -> Option<(Replay, ArmyId, Option<crate::nemesis::bandit::Outcome>)> {
        self.session.nemesis_handoff(&self.map.map_id)
    }

    /// Phase 67: the running session (the shell builds the campaign debrief from it).
    pub(crate) fn session(&self) -> &PlaySession {
        &self.session
    }

    /// Phase 248: the sign-off host runs its row's timed scene actions and reads the verdict.
    pub(crate) fn session_mut(&mut self) -> &mut PlaySession {
        &mut self.session
    }

    pub(crate) fn take_init_err(&mut self) -> Option<String> {
        self.init_err.take()
    }

    fn init_window(&mut self, event_loop: &ActiveEventLoop) -> Result<PlayGpuState, String> {
        // Issue #39: the window loop runs sim ticks on the sim worker.
        self.session.sim_async.enabled = crate::sim_async::off_thread_enabled();
        let title = self.session.window_title(&self.map.map_name);
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(PhysicalSize::new(self.init_size.0, self.init_size.1));
        let attrs = crate::branding::apply_window_attrs(crate::settings::apply_window_attrs(attrs));
        let window = Arc::new(event_loop.create_window(attrs).map_err(|e| format!("failed to create window: {e}"))?);
        crate::settings::set_ui_dpi(window.scale_factor());

        let instance = crate::gpu_ctx::instance();
        let surface =
            instance.create_surface(window.clone()).map_err(|e| format!("failed to create wgpu surface: {e}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| "no compatible GPU adapter for window surface".to_string())?;

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                ..wgpu::DeviceDescriptor::default()
            },
            None,
        ))
        .map_err(|e| format!("failed to request GPU device: {e}"))?;

        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);
        if let Some(col) = self.telemetry.as_mut() {
            col.set_adapter(&adapter.get_info(), width, height);
        }
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: crate::settings::present_mode(),
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            // Phase 62: keep at most 1 swapchain frame queued for <= 1-frame input->screen latency.
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &config);

        let aspect = width as f32 / height as f32;
        let mut camera = initial_army_camera(&self.session.world, &self.map.scmap, self.session.human_army, aspect);
        // Phase 248: a sign-off row frames its scene (centre, distance, pitch).
        if let Some(view) = self.session.signoff.as_ref().and_then(|o| o.camera) {
            crate::signoff::apply_camera(&mut camera, &self.map.scmap, view);
        }
        let (terrain_scene, minimap_img) =
            build_terrain_loaded_scene(self.game_dir.as_deref(), &self.map, camera.clone());
        let clear_color = terrain_scene.clear_color;

        let msaa4_ok = viewer::hdr_msaa4_supported(&adapter);
        crate::settings::set_panel_blur_supported(viewer::panel_blur_supported(&adapter, format));
        let mut resources =
            GpuSceneResources::new(&device, &queue, &terrain_scene, format, width, height, msaa4_ok, &camera);
        resources.enable_gpu_timer(&device, &queue);
        resources.load_late_tarmacs_in_background();
        resources.enable_gpu_culling(&adapter, &device);
        if let Some(ref mm) = minimap_img {
            resources.set_minimap_texture(&device, &queue, mm);
        }
        resources.set_dynamic_decal_textures(
            &device,
            &queue,
            &scene::load_dynamic_decal_textures(self.game_dir.as_deref()),
        );
        upload_hud_icons(self.game_dir.as_deref(), &device, &queue, &mut resources, &self.session, &self.meshes);
        let templates = upload_unit_templates(&device, &queue, &resources, &self.meshes);
        // The window's GPU state is built once per match: the textures now live on the GPU.
        self.meshes.release_cpu_textures();
        upload_frame_resources(
            &device,
            &mut resources,
            &templates,
            &self.session,
            &self.map,
            &self.meshes,
            &camera,
            width,
            height,
        );
        resources.warm_up(&device, &queue, clear_color);

        let smooth_cam = crate::camera::SmoothCamera::new(&camera);

        Ok(PlayGpuState {
            window,
            surface,
            device,
            queue,
            config,
            resources,
            templates,
            camera,
            smooth_cam,
            fx_prev_acu: Vec::new(),
            frame_index: 0,
            cached_hud: None,
            clear_color,
            modifiers: ModifiersState::empty(),
            cursor_px: None,
            edge_px: None,
            lmb_down_px: None,
            rmb_down_px: None,
            rmb_last_px: None,
            rmb_dragged: false,
            mmb_drag: false,
            mmb_last_px: None,
            occluded: false,
            minimized: false,
            surface_errors: 0,
            last_step: Instant::now(),
            sim_clock: crate::interp::SimClock::new(),
            net_pause_accum: 0.0,
            dirty_dynamic: false,
            last_ambient_frame: Instant::now(),
            focused: true,
            cursor_icon: winit::window::CursorIcon::Default,
            props_hidden: 0,
            props_filtered_at: Instant::now(),
        })
    }

    fn center_on_selection_or_commander(&mut self) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let sel: Vec<(f32, f32)> = self
            .session
            .selected
            .iter()
            .filter_map(|id| self.session.world.unit(*id))
            .map(|u| self.session.unit_visual_xz(u))
            .collect();
        let pos = if sel.is_empty() {
            self.session.world.commander_of(self.session.human_army).map(|u| self.session.unit_visual_xz(u))
        } else {
            let n = sel.len() as f32;
            Some((sel.iter().map(|p| p.0).sum::<f32>() / n, sel.iter().map(|p| p.1).sum::<f32>() / n))
        };
        if let Some((wx, wz)) = pos {
            let wy = sample_terrain_y(&self.map.scmap, wx, wz);
            let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
            st.smooth_cam.glide_to(&st.camera, [wx, wy, wz], None, None, bounds);
            st.smooth_cam.step(&mut st.camera, 1.0 / 60.0, bounds, |x, z| sample_terrain_y(&self.map.scmap, x, z));
            st.resources.update_camera(&st.queue, &st.camera);
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
    }

    fn leave_match(&mut self, event_loop: &ActiveEventLoop, target: PlayExit) {
        if self.session.latency_probe.enabled() {
            println!("{}", self.session.latency_probe.format_summary());
        }
        if let Err(e) = self.session.write_auto_replay(&self.map.map_id) {
            let msg = crate::savegame::replay_not_saved_text(&e);
            eprintln!("{msg}");
            // Back in the menu, which shows it; nobody reads it when the program ends.
            self.replay_error = Some(msg);
        }
        self.session.finish_achievements(&self.map);
        self.exit = Some(target);
        if !self.embedded || target == PlayExit::Quit {
            event_loop.exit();
        }
    }

    fn quick_save(&mut self) {
        let path = crate::savegame::data_dir("saves").join(crate::savegame::QUICKSAVE_FILE);
        match self.session.save_game(&self.map.map_id, &self.map.map_name, &path) {
            Ok(_) => {
                let msg = format!("SAVED QUICKSAVE ({})", crate::controls::fmt_ticks(self.session.world.tick()));
                self.session.status_banner = msg.clone();
                self.session.chat.system(&msg);
            }
            Err(e) => {
                let msg = format!("SAVE FAILED: {e}");
                self.session.status_banner = msg.clone();
                self.session.chat.system(&msg);
            }
        }
    }

    /// Phase 147: files the typed playtest note: renders the current frame
    /// (HUD included) offscreen, builds the report from the session and hands
    /// all file IO to a background thread. Never touches the sim.
    /// The capture itself, split out so the keyboard handler (which already
    /// borrows the GPU state) can call it on disjoint fields.
    fn capture_playtest(
        st: &mut PlayGpuState,
        session: &mut PlaySession,
        map: &MapContext,
        meshes: &UnitMeshCache,
        jobs: &mut Vec<std::thread::JoinHandle<Result<crate::playtest::Report, String>>>,
        note: String,
    ) {
        let (w, h) = (st.config.width, st.config.height);
        upload_frame_resources(&st.device, &mut st.resources, &st.templates, session, map, meshes, &st.camera, w, h);
        let shot = render_to_rgba(&st.device, &st.queue, &mut st.resources, w, h, st.clear_color)
            .and_then(|px| crate::playtest::encode_png(w, h, &px));
        let png = match shot {
            Ok(p) => p,
            Err(e) => {
                session.toasts.push(crate::achievements::Toast {
                    name: crate::loc::tr("playtest.failed", "REPORT FAILED"),
                    description: e,
                    born: Instant::now(),
                });
                return;
            }
        };
        let input = crate::playtest::CaptureInput {
            note,
            camera: crate::playtest::CameraState::from(&st.camera),
            window: (w, h),
            cursor: st.cursor_px.map(|(x, y)| (x as f32, y as f32)),
            map_name: map.map_name.clone(),
        };
        match crate::playtest::build_report(session, &map.map_id, &input) {
            Ok((report, replay)) => {
                jobs.push(crate::playtest::spawn_save(crate::playtest::playtest_dir(), report, replay, png));
            }
            Err(e) => {
                session.toasts.push(crate::achievements::Toast {
                    name: crate::loc::tr("playtest.failed", "REPORT FAILED"),
                    description: e,
                    born: Instant::now(),
                });
            }
        }
    }

    /// Phase 147: collects finished background report writers into toasts.
    fn poll_playtest_jobs(&mut self) {
        let jobs = std::mem::take(&mut self.playtest_jobs);
        let mut pending = Vec::new();
        for job in jobs {
            if job.is_finished() {
                match job.join() {
                    Ok(Ok(report)) => {
                        self.session.playtest.match_reports.push(report.id.clone());
                        let n = self.session.playtest.match_reports.len();
                        self.session.toasts.push(crate::achievements::Toast {
                            name: crate::loc::tr("playtest.saved", "REPORT SAVED"),
                            description: format!("Report {n} saved ({})", report.id),
                            born: Instant::now(),
                        });
                    }
                    Ok(Err(e)) => {
                        self.session.toasts.push(crate::achievements::Toast {
                            name: crate::loc::tr("playtest.failed", "REPORT FAILED"),
                            description: e,
                            born: Instant::now(),
                        });
                    }
                    Err(_) => {
                        self.session.toasts.push(crate::achievements::Toast {
                            name: crate::loc::tr("playtest.failed", "REPORT FAILED"),
                            description: "report writer thread panicked".to_string(),
                            born: Instant::now(),
                        });
                    }
                }
            } else {
                pending.push(job);
            }
        }
        self.playtest_jobs = pending;
    }

    fn load_save_file(&mut self, path: &Path) {
        if self.session.net.is_some() {
            self.session.status_banner = "LOAD DISABLED IN NETWORKED MATCHES".to_string();
            return;
        }
        match crate::savegame::SaveGame::read(path).and_then(|save| {
            let origin = crate::savegame::origin_world(self.session.world.catalog().clone(), &self.map, &save.replay)?;
            save.into_session(origin)
        }) {
            Ok(mut loaded) => {
                loaded.muted = self.session.muted;
                loaded.auto_record = self.session.auto_record;
                loaded.sim_async.enabled = self.session.sim_async.enabled;
                self.session = loaded;
                if let Some(st) = self.state.as_mut() {
                    st.sim_clock.reset();
                    st.net_pause_accum = 0.0;
                }
            }
            Err(e) => {
                let msg = format!("LOAD FAILED: {e}");
                self.session.status_banner = msg.clone();
                self.session.chat.system(&msg);
            }
        }
    }

    fn switch_to_replay(&mut self, path: &Path) {
        match Replay::load(path).and_then(|rep| {
            let origin = crate::savegame::origin_world(self.session.world.catalog().clone(), &self.map, &rep)?;
            Ok((origin, rep))
        }) {
            Ok((origin, rep)) => {
                let muted = self.session.muted;
                let mut sess = PlaySession::new_replay(origin, rep, 1);
                sess.muted = muted;
                sess.sim_async.enabled = self.session.sim_async.enabled;
                self.session = sess;
                if let Some(st) = self.state.as_mut() {
                    st.sim_clock.reset();
                    st.net_pause_accum = 0.0;
                }
            }
            Err(e) => {
                self.session.status_banner = format!("REPLAY ERROR: {e}");
            }
        }
    }

    fn handle_match_menu_action(&mut self, event_loop: &ActiveEventLoop, act: hud::MatchMenuAction) {
        match act {
            hud::MatchMenuAction::Resume => {
                self.session.menu = hud::MatchMenu::None;
            }
            hud::MatchMenuAction::QuickSave => {
                self.quick_save();
                self.session.menu = hud::MatchMenu::None;
            }
            hud::MatchMenuAction::OpenLoadList => {
                let entries = crate::savegame::list_saves(Some(&self.map.map_id), 24);
                self.session.menu = hud::MatchMenu::LoadList { entries, selected: 0 };
            }
            hud::MatchMenuAction::OpenScore => {
                self.session.menu = hud::MatchMenu::Score { series: crate::stats::Series::MassIncome };
            }
            hud::MatchMenuAction::OpenOptions => self.session.open_options(),
            hud::MatchMenuAction::OptionsTab(t) => {
                if let hud::MatchMenu::Options(o) = &mut self.session.menu {
                    o.tab = t;
                }
            }
            hud::MatchMenuAction::OptionsActivate(row) => self.session.options_activate(row),
            hud::MatchMenuAction::OptionsSlider(row, v) => self.session.options_set_slider(row, v),
            hud::MatchMenuAction::OptionsSave => self.session.options_save(),
            hud::MatchMenuAction::OptionsBack => self.session.options_cancel(),
            hud::MatchMenuAction::SelectLoad(idx) => {
                if let hud::MatchMenu::LoadList { selected, .. } = &mut self.session.menu {
                    *selected = idx;
                }
            }
            hud::MatchMenuAction::LoadSelected(path) => {
                self.load_save_file(&path);
            }
            hud::MatchMenuAction::SwitchScoreSeries(series) => {
                // Phase 142: picking a series tab is the explicit opt-in that
                // shows statistics graphs during normal play.
                self.session.ui.score_graphs = true;
                if let hud::MatchMenu::Score { series: s } = &mut self.session.menu {
                    *s = series;
                }
            }
            hud::MatchMenuAction::WatchReplay => match self.session.write_auto_replay(&self.map.map_id) {
                Ok(Some(p)) => self.switch_to_replay(&p),
                Ok(None) => {
                    if let Some(p) = self.session.recorder.as_ref().and_then(|r| r.replay_path.clone()) {
                        self.switch_to_replay(&p);
                    } else {
                        self.session.status_banner = "NO REPLAY RECORDED".to_string();
                    }
                }
                Err(e) => self.session.status_banner = format!("REPLAY ERROR: {e}"),
            },
            // Standalone `farust play` has no menu to return to: keep the match open, save the
            // replay and point at the headless coach instead of quitting the program.
            hud::MatchMenuAction::OpenAnalysis if !self.embedded => {
                let saved = match self.session.write_auto_replay(&self.map.map_id) {
                    Ok(Some(p)) => Some(p),
                    Ok(None) => self.session.recorder.as_ref().and_then(|r| r.replay_path.clone()),
                    Err(e) => {
                        self.session.status_banner = crate::savegame::replay_not_saved_text(&e);
                        return;
                    }
                };
                self.session.status_banner = match saved {
                    Some(p) => {
                        println!("analysis: farust coach {}", p.display());
                        crate::coach::fmt_loc(
                            &crate::loc::tr("coach.standalone", "ANALYSIS: run 'farust coach {p}'"),
                            &[("p", &p.display().to_string())],
                        )
                    }
                    None => crate::loc::tr("coach.no_replay_recorded", "NO REPLAY RECORDED FOR ANALYSIS"),
                };
            }
            hud::MatchMenuAction::OpenAnalysis => {
                let rep = self
                    .session
                    .replay
                    .as_ref()
                    .map(|(r, _)| r.clone())
                    .or_else(|| self.session.match_replay(&self.map.map_id));
                match rep {
                    Some(r) => {
                        let focus = (!self.session.spectate).then_some(self.session.human_army);
                        self.analysis_replay = Some((r, focus));
                        self.leave_match(event_loop, PlayExit::ToAnalysis);
                    }
                    None => {
                        self.session.status_banner =
                            crate::loc::tr("coach.no_replay_recorded", "NO REPLAY RECORDED FOR ANALYSIS");
                    }
                }
            }
            hud::MatchMenuAction::ContinueWatching => {
                self.session.end_shown = true;
                self.session.menu = hud::MatchMenu::None;
            }
            hud::MatchMenuAction::SetShare { to, resource, pct } => self.session.set_share(to, resource, pct),
            hud::MatchMenuAction::ShareGift { to, resource, amount } => {
                let a = if resource == 0 { [amount, 0] } else { [0, amount] };
                self.session.share_gift(to, a);
            }
            hud::MatchMenuAction::ShareAsk { resource, amount } => self.session.share_ask(resource, amount),
            hud::MatchMenuAction::ShareUnits { to } => self.session.share_units(to),
            hud::MatchMenuAction::FocusShare(k) => {
                if let hud::MatchMenu::TeamShare(p) = &mut self.session.menu {
                    p.focus = k;
                    p.typed = Some(String::new());
                }
            }
            hud::MatchMenuAction::ReportArmy(army) => self.session.start_player_report(army),
            hud::MatchMenuAction::QuitToMenu => self.leave_match(event_loop, PlayExit::ToMenu),
            hud::MatchMenuAction::QuitGame => self.leave_match(event_loop, PlayExit::Quit),
        }
    }
    /// Phase 90: runs one key-map action (keyboard press or a gamepad button bound to it).
    fn run_key_action(&mut self, action: crate::keymap::Action, shift: bool) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let mut cam_changed = false;
        let mut ui_changed = false;
        use crate::command_card::OrderKind as OK;
        use crate::keymap::Action as KA;
        match action {
            KA::CancelOrMenu if self.session.ui.ping_wheel.is_some() => {
                self.session.close_ping_wheel(None);
                ui_changed = true;
            }
            // Phase 174: Esc closes the hotkey overlay first.
            KA::CancelOrMenu if self.session.ui.hotkey_overlay.is_some() => {
                self.session.ui.hotkey_overlay = None;
                ui_changed = true;
            }
            // Phase 198: Esc closes the upgrades panel first.
            KA::CancelOrMenu if self.session.ui.enh_open && self.session.upgrades_unit().is_some() => {
                self.session.toggle_upgrades();
                ui_changed = true;
            }
            // Phase 101: Esc closes the transmission log first.
            KA::CancelOrMenu if self.session.ui.transmission_log.is_some() => {
                self.session.toggle_transmission_log();
                ui_changed = true;
            }
            KA::CancelOrMenu => {
                if self.session.build_mode.is_some()
                    || self.session.current_order_mode().is_some()
                    || self.session.ui.template_mode.is_some()
                {
                    self.session.build_mode = None;
                    self.session.clear_order_mode();
                    self.session.ui.build_drag = None;
                    self.session.status_banner = "Cancelled active mode".to_string();
                    ui_changed = true;
                } else if self.session.ui.formation_drag.is_some() || self.session.ui.area_drag.is_some() {
                    self.session.ui.formation_drag = None;
                    self.session.ui.formation_preview.clear();
                    self.session.ui.area_drag = None;
                    self.session.ui.rmb_drag = Some(crate::controls::RmbDrag::Pan);
                    ui_changed = true;
                } else if matches!(self.session.menu, hud::MatchMenu::Options(_)) {
                    // SEB-50: Esc backs out of the options like BACK (unsaved edits dropped).
                    self.session.options_cancel();
                    self.session.ui_sound(crate::ui_parity::UiSound::MenuClose);
                    ui_changed = true;
                } else {
                    self.session.menu = match &self.session.menu {
                        hud::MatchMenu::None => hud::MatchMenu::Pause,
                        hud::MatchMenu::LoadList { .. } => hud::MatchMenu::Pause,
                        hud::MatchMenu::Score { .. } => {
                            self.session.end_shown = true;
                            hud::MatchMenu::None
                        }
                        hud::MatchMenu::Pause => hud::MatchMenu::None,
                        // Phase 195: Esc ends typed entry first, then closes the panel.
                        hud::MatchMenu::TeamShare(p) if p.typed.is_some() => {
                            hud::MatchMenu::TeamShare(hud::MatchMenu::share_without_typing(p))
                        }
                        hud::MatchMenu::TeamShare(_) => hud::MatchMenu::None,
                        // SEB-50: handled by the branch above (needs `&mut`, not a value).
                        hud::MatchMenu::Options(_) => unreachable!("options handled above"),
                    };
                    self.session.ui_sound(if self.session.menu.is_open() {
                        crate::ui_parity::UiSound::MenuOpen
                    } else {
                        crate::ui_parity::UiSound::MenuClose
                    });
                    ui_changed = true;
                }
            }
            KA::ChatAll | KA::ChatAllies if !self.session.menu.is_open() => {
                st.smooth_cam.clear_keys();
                self.session.chat.open(action == KA::ChatAllies);
                ui_changed = true;
            }
            KA::ChatAll | KA::ChatAllies => {}
            KA::ScoreScreen => {
                let open = matches!(self.session.menu, hud::MatchMenu::Score { .. });
                self.session.menu = if open {
                    hud::MatchMenu::None
                } else {
                    hud::MatchMenu::Score { series: crate::stats::Series::MassIncome }
                };
                self.session.ui_sound(if open {
                    crate::ui_parity::UiSound::ScoreClose
                } else {
                    crate::ui_parity::UiSound::ScoreOpen
                });
                ui_changed = true;
            }
            KA::QuickSave => {
                self.quick_save();
                if let Some(st) = self.state.as_mut() {
                    st.dirty_dynamic = true;
                    st.window.set_title(&self.session.window_title(&self.map.map_name));
                    st.window.request_redraw();
                }
                return;
            }
            KA::QuickLoad => {
                let path = crate::savegame::data_dir("saves").join(crate::savegame::QUICKSAVE_FILE);
                if path.is_file() {
                    self.load_save_file(&path);
                } else {
                    let entries = crate::savegame::list_saves(Some(&self.map.map_id), 24);
                    self.session.menu = hud::MatchMenu::LoadList { entries, selected: 0 };
                }
                if let Some(st) = self.state.as_mut() {
                    st.dirty_dynamic = true;
                    st.window.set_title(&self.session.window_title(&self.map.map_name));
                    st.window.request_redraw();
                }
                return;
            }
            KA::Group(digit) => {
                let slot = crate::controls::digit_slot(digit);
                if st.modifiers.control_key() {
                    self.session.assign_control_group(slot, shift);
                } else {
                    let now = self.session.ui.now_secs();
                    if self.session.recall_control_group(slot, shift, now) {
                        self.center_on_selection_or_commander();
                    }
                }
                let Some(st) = self.state.as_mut() else {
                    return;
                };
                st.dirty_dynamic = true;
                st.window.set_title(&self.session.window_title(&self.map.map_name));
                st.window.request_redraw();
                return;
            }
            KA::FactoryGroup(digit) => {
                self.session.factory_group_press(crate::controls::digit_slot(digit));
                ui_changed = true;
            }
            KA::CopyQueue => {
                if crate::settings::faf_copy_paste() {
                    self.session.copy_queue();
                } else {
                    self.session.status_banner = crate::loc::tr("ui.opt.faf_copy", "FAF Queue Copy/Paste");
                }
                ui_changed = true;
            }
            KA::PasteQueue => {
                if crate::settings::faf_copy_paste() {
                    self.session.paste_queue();
                } else {
                    self.session.status_banner = crate::loc::tr("ui.opt.faf_copy", "FAF Queue Copy/Paste");
                }
                ui_changed = true;
            }
            KA::SelectAcu => {
                self.session.select_commander();
                ui_changed = true;
            }
            KA::SelectFactories => {
                self.session.select_factories();
                ui_changed = true;
            }
            KA::SelectArmy => {
                self.session.select_army();
                ui_changed = true;
            }
            // Phase 143: FA selection keys.
            KA::SelectEngineers => {
                self.session.select_engineers(shift);
                ui_changed = true;
            }
            KA::SelectAllUnits => {
                self.session.select_all_units(shift);
                ui_changed = true;
            }
            KA::SelectSameTypeMap => {
                let seed = self.session.selected.first().copied().or(self.session.ui.hover_unit);
                if let Some(id) = seed {
                    self.session.select_same_type_map(id, shift);
                }
                ui_changed = true;
            }
            KA::SelectAir => {
                self.session.select_class(crate::flowfield::NavDomain::Air, shift);
                ui_changed = true;
            }
            KA::SelectNaval => {
                self.session.select_class(crate::flowfield::NavDomain::Naval, shift);
                ui_changed = true;
            }
            KA::SelectLand => {
                self.session.select_class(crate::flowfield::NavDomain::Land, shift);
                ui_changed = true;
            }
            KA::SelectIdleAll => {
                self.session.select_idle_engineers(shift);
                ui_changed = true;
            }
            KA::GotoCommander => {
                self.session.select_commander();
                self.center_on_selection_or_commander();
                return;
            }
            KA::NotificationHistory => {
                self.session.notif_history_open = !self.session.notif_history_open;
                ui_changed = true;
            }
            KA::JumpLastAlert => {
                if let Some(pos) =
                    self.session.notifications.last_jump_target().or_else(|| self.session.alerts.last_jump_target())
                {
                    self.session.top_bar.pending_camera_jump = Some(pos);
                    if let Some(st) = self.state.as_mut() {
                        let wx = (pos.0 as f32 / SCALE as f32).clamp(0.0, self.map.scmap.map_width);
                        let wz = (pos.1 as f32 / SCALE as f32).clamp(0.0, self.map.scmap.map_height);
                        let wy = sample_terrain_y(&self.map.scmap, wx, wz);
                        let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
                        self.session.top_bar.pending_camera_jump = None;
                        self.session.caster.follow = None;
                        st.smooth_cam.glide_to(&st.camera, [wx, wy, wz], None, None, bounds);
                        st.smooth_cam
                            .step(&mut st.camera, 1.0 / 60.0, bounds, |x, z| sample_terrain_y(&self.map.scmap, x, z));
                        st.resources.update_camera(&st.queue, &st.camera);
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                    }
                }
                return;
            }
            KA::IdleEngineer => {
                if self.session.cycle_idle_engineer().is_some() {
                    self.center_on_selection_or_commander();
                }
                let Some(st) = self.state.as_mut() else {
                    return;
                };
                st.dirty_dynamic = true;
                st.window.request_redraw();
                return;
            }
            KA::ReplayPerspective => {
                self.session.cycle_perspective();
                ui_changed = true;
            }
            KA::CasterGraphs => {
                self.session.toggle_caster_graphs();
                ui_changed = true;
            }
            KA::CasterGraphSeries => {
                self.session.caster.graphs = true;
                self.session.caster.series = crate::caster::next_series(self.session.caster.series);
                ui_changed = true;
            }
            KA::CasterPip => {
                self.session.toggle_caster_pip();
                ui_changed = true;
            }
            KA::CasterFollow => {
                self.session.toggle_follow();
                ui_changed = true;
            }
            KA::CasterPreset => {
                self.session.cycle_caster_preset();
                ui_changed = true;
            }
            KA::CasterPresetSave => {
                self.session.save_caster_preset();
                ui_changed = true;
            }
            KA::CasterFollowNext => {
                self.session.follow_next_commander();
                ui_changed = true;
            }
            // Phase 100 interface parity.
            KA::CycleSubgroup => {
                self.session.cycle_subgroup(shift);
                ui_changed = true;
            }
            KA::TransmissionLog => {
                self.session.toggle_transmission_log();
                ui_changed = true;
            }
            // Phase 174: hotkey overlay (FA's F1 key bindings), generated from the key map.
            KA::HotkeyOverlay => {
                self.session.toggle_hotkey_overlay();
                ui_changed = true;
            }
            KA::RangeOverlay => {
                self.session.ui.range_overlay = !self.session.ui.range_overlay;
                self.session.status_banner = format!(
                    "Range rings: {}",
                    if self.session.ui.range_overlay { "all units" } else { "selected units" }
                );
                ui_changed = true;
            }
            KA::EconomyOverlay => {
                self.session.ui.econ_overlay = !self.session.ui.econ_overlay;
                self.session.status_banner =
                    format!("Economy overlay {}", if self.session.ui.econ_overlay { "ON" } else { "OFF" });
                self.session.ui_sound(crate::ui_parity::UiSound::Economy);
                ui_changed = true;
            }
            KA::PingWheel => {
                if self.session.ui.ping_wheel.is_some() {
                    let hover = self.session.ui.ping_wheel.and_then(|w| w.hover);
                    self.session.close_ping_wheel(hover);
                } else if !self.session.is_replay() {
                    let (w, h) = (st.config.width, st.config.height);
                    let cur = st.cursor_px.unwrap_or((f64::from(w) * 0.5, f64::from(h) * 0.5));
                    let layout = hud::HudLayout::compute(&self.session, w, h);
                    let (px, py) = (cur.0 as f32, cur.1 as f32);
                    let target = if let Some((u, v)) = layout.hit_test_minimap(px, py) {
                        Some(((u as f64 * self.map.size.0 as f64) as i64, (v as f64 * self.map.size.1 as f64) as i64))
                    } else {
                        pick_terrain_point(&st.camera, &self.map.scmap, px, py, w, h).map(world_f32_to_milli)
                    };
                    match target {
                        Some(t) => self.session.open_ping_wheel(layout.to_logical(px, py), t),
                        None => self.session.ui_error("Point the cursor at the map to ping"),
                    }
                }
                ui_changed = true;
            }
            KA::ReplayBack | KA::ReplayForward | KA::ReplayStart if self.session.is_replay() => {
                let cur = self.session.world.tick();
                let jump = 30 * TICK_HZ;
                let target = match action {
                    KA::ReplayBack => cur.saturating_sub(jump),
                    KA::ReplayForward => cur + jump,
                    _ => 0,
                };
                self.session.request_seek_tick(target);
                ui_changed = true;
            }
            KA::ReplayBack | KA::ReplayForward | KA::ReplayStart => {}
            KA::CenterSelection => {
                self.center_on_selection_or_commander();
                return;
            }
            KA::ToggleRepeat => {
                self.session.trigger_hud_action(HudAction::ToggleRepeat, shift);
                ui_changed = true;
            }
            KA::ResetCamera => {
                let aspect = st.camera.aspect;
                let (_, _, avg_h) = self.map.scmap.height_stats();
                let fy = if self.map.scmap.water.has_water { self.map.scmap.water.elevation } else { avg_h };
                st.camera = OrbitCamera::for_map(self.map.scmap.map_width, self.map.scmap.map_height, fy, aspect);
                st.smooth_cam.sync_from(&st.camera);
                cam_changed = true;
            }
            KA::PanUp | KA::PanDown | KA::PanLeft | KA::PanRight | KA::OrbitLeft | KA::OrbitRight => {
                use crate::camera::CameraKey as CK;
                // Phase 72: panning by hand ends the follow camera (orbiting keeps it).
                if !matches!(action, KA::OrbitLeft | KA::OrbitRight) {
                    self.session.caster.follow = None;
                }
                let ck = match action {
                    KA::PanUp => CK::PanUp,
                    KA::PanDown => CK::PanDown,
                    KA::PanLeft => CK::PanLeft,
                    KA::PanRight => CK::PanRight,
                    KA::OrbitLeft => CK::OrbitLeft,
                    _ => CK::OrbitRight,
                };
                let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
                self.session.latency_probe.begin_input(crate::pending_orders::ProbeKind::CameraPan, st.frame_index);
                let moved = st.smooth_cam.set_key(ck, true, &mut st.camera, bounds);
                self.session.latency_probe.end_input(self.session.selected.len());
                if moved {
                    cam_changed = true;
                }
            }
            KA::AttackMove => {
                self.session.trigger_hud_action(HudAction::AttackMove, shift);
                ui_changed = true;
            }
            KA::Stop => {
                self.session.trigger_hud_action(HudAction::Stop, shift);
                ui_changed = true;
            }
            KA::BuildFactory => {
                self.session.trigger_hud_action(HudAction::BuildFactory, shift);
                ui_changed = true;
            }
            KA::BuildExtractor => {
                self.session.trigger_hud_action(HudAction::BuildExtractor, shift);
                ui_changed = true;
            }
            KA::BuildGenerator => {
                self.session.trigger_hud_action(HudAction::BuildGenerator, shift);
                ui_changed = true;
            }
            KA::BuildPointDefense => {
                self.session.trigger_hud_action(HudAction::BuildPointDefense, shift);
                ui_changed = true;
            }
            KA::BuildRadar => {
                self.session.trigger_hud_action(HudAction::BuildRadar, shift);
                ui_changed = true;
            }
            KA::ProduceEngineer => {
                self.session.trigger_hud_action(HudAction::ProduceEngineer, shift);
                ui_changed = true;
            }
            KA::ProduceTank => {
                self.session.trigger_hud_action(HudAction::ProduceTank, shift);
                ui_changed = true;
            }
            KA::ProduceBot => {
                self.session.trigger_hud_action(HudAction::ProduceBot, shift);
                ui_changed = true;
            }
            KA::ProduceArtillery => {
                self.session.trigger_hud_action(HudAction::ProduceArtillery, shift);
                ui_changed = true;
            }
            KA::OverchargeNearest => {
                self.session.trigger_overcharge_nearest();
                ui_changed = true;
            }
            KA::UnloadMode => {
                self.session.trigger_hud_action(HudAction::UnloadTransport, shift);
                ui_changed = true;
            }
            KA::Enhance | KA::EnhanceCycle => {
                self.session.trigger_hud_action(HudAction::EnhanceNext, action == KA::EnhanceCycle);
                ui_changed = true;
            }
            KA::ToggleShield => {
                self.session.trigger_hud_action(HudAction::ToggleShield, shift);
                ui_changed = true;
            }
            KA::GiveToAlly => {
                self.session.trigger_give_to_ally();
                ui_changed = true;
            }
            KA::TeamShare => {
                self.session.toggle_share_panel();
                ui_changed = true;
            }
            KA::Pause => {
                self.session.trigger_hud_action(HudAction::TogglePause, shift);
                ui_changed = true;
            }
            KA::SpeedUp | KA::SpeedDown => {
                self.session.change_speed(action == KA::SpeedUp);
                ui_changed = true;
            }
            KA::ToggleAi => {
                self.session.trigger_hud_action(HudAction::ToggleAi, false);
                ui_changed = true;
            }
            KA::ToggleFog => {
                self.session.trigger_hud_action(HudAction::ToggleFog, false);
                ui_changed = true;
            }
            KA::ToggleProfiler => {
                crate::profiler::toggle_overlay();
                ui_changed = true;
            }
            KA::OrderMove
            | KA::OrderPatrol
            | KA::OrderAssist
            | KA::OrderGuard
            | KA::OrderRepair
            | KA::OrderReclaim
            | KA::OrderLoad
            | KA::OrderOvercharge
            | KA::OrderLaunchMissile => {
                let kind = match action {
                    KA::OrderMove => OK::Move,
                    KA::OrderPatrol => OK::Patrol,
                    KA::OrderAssist => OK::Assist,
                    KA::OrderGuard => OK::Guard,
                    KA::OrderRepair => OK::Repair,
                    KA::OrderReclaim => OK::Reclaim,
                    KA::OrderLoad => OK::Load,
                    KA::OrderOvercharge => OK::Overcharge,
                    _ => OK::LaunchMissile,
                };
                if !self.session.is_replay() {
                    self.session.trigger_order(kind);
                }
                ui_changed = true;
            }
            KA::CardNextTab => {
                self.session.cycle_card_tab();
                ui_changed = true;
            }
            KA::HotbuildFactory | KA::HotbuildDefense | KA::HotbuildEconomy | KA::HotbuildIntel => {
                use crate::roster::BuildGroup as G;
                let g = match action {
                    KA::HotbuildFactory => G::Factory,
                    KA::HotbuildDefense => G::Defense,
                    KA::HotbuildEconomy => G::Economy,
                    _ => G::Intel,
                };
                if !self.session.is_replay() {
                    self.session.hotbuild(g);
                }
                ui_changed = true;
            }
            KA::TemplateSave => {
                self.session.save_template_from_selection();
                ui_changed = true;
            }
            KA::TemplateCycle => {
                if !self.session.is_replay() {
                    self.session.cycle_template();
                }
                ui_changed = true;
            }
            KA::PlaytestCapture => {
                if !self.session.is_replay() && !self.session.loading() && !self.session.chat.is_typing() {
                    self.session.playtest.open();
                }
                ui_changed = true;
            }
            KA::CardSlot(i) => {
                self.session.trigger_card_item(i as usize, shift, false);
                ui_changed = true;
            }
            KA::BookmarkSave(i) | KA::BookmarkRecall(i) => {
                let save = matches!(action, KA::BookmarkSave(_));
                self.session.ui_sound(if save {
                    crate::ui_parity::UiSound::CameraSave
                } else {
                    crate::ui_parity::UiSound::CameraRecall
                });
                let mut target_cam = st.camera.clone();
                if self.session.apply_bookmark(i as usize, save, &mut target_cam) {
                    let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
                    st.smooth_cam.glide_to(
                        &st.camera,
                        target_cam.target,
                        Some(target_cam.distance),
                        Some((target_cam.yaw, target_cam.pitch)),
                        bounds,
                    );
                    st.smooth_cam
                        .step(&mut st.camera, 1.0 / 60.0, bounds, |x, z| sample_terrain_y(&self.map.scmap, x, z));
                    cam_changed = true;
                }
                ui_changed = true;
            }
        }
        if cam_changed {
            st.resources.update_camera(&st.queue, &st.camera);
            sync_hover_world(&mut self.session, st, &self.map.scmap);
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        if ui_changed {
            crate::audio_play::pump_immediate_acks(&mut self.session);
            if self.session.build_mode.is_some() {
                sync_hover_world(&mut self.session, st, &self.map.scmap);
            }
            st.dirty_dynamic = true;
            st.window.set_title(&self.session.window_title(&self.map.map_name));
            st.window.request_redraw();
        }
    }
}

impl ApplicationHandler for PlayApp {
    /// Drops the window and every GPU object while the event loop (and so the Wayland
    /// connection) is still alive; dropping them after `run_app` returned let driver teardown
    /// write through a closed connection (see `gpu_ctx`).
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.state = None;
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_none() {
            match self.init_window(event_loop) {
                Ok(st) => {
                    st.window.request_redraw();
                    self.state = Some(st);
                }
                Err(e) => {
                    self.init_err = Some(e);
                    event_loop.exit();
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.flush_pending_cursor(event_loop);
        // Phase 147: background playtest writers finish into toasts.
        self.poll_playtest_jobs();
        // Phase 170: notices posted to the shared toast queue show on the match HUD too.
        if let Ok(q) = crate::ui_kit::toasts().lock() {
            for t in q.since(&mut self.session.toast_seen) {
                self.session.toasts.push(crate::achievements::Toast {
                    name: t.text,
                    description: String::new(),
                    born: Instant::now(),
                });
            }
        }
        // Phase 100: queued enhancements go out when the unit is free.
        self.session.pump_enh_queue();
        if let Some(st) = self.state.as_ref() {
            let _p = crate::profiler::scope("audio.frame");
            crate::audio_play::frame(&mut self.session, Some(&self.map.scmap), self.game_dir.as_deref(), &st.camera);
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let now = Instant::now();
        let dt = now.duration_since(st.last_step).as_secs_f64().min(0.25);
        st.last_step = now;

        if self.session.loading() {
            self.session.pump_load(Duration::from_millis(24));
            st.sim_clock.reset();
            st.net_pause_accum = 0.0;
            self.session.interp.borrow_mut().reset();
            st.dirty_dynamic = true;
            st.window.set_title(&self.session.window_title(&self.map.map_name));
            st.window.request_redraw();
            event_loop.set_control_flow(ControlFlow::Poll);
            return;
        }

        if self.session.seeking() {
            self.session.pump_replay_seek(Duration::from_millis(24));
            if !self.session.seeking()
                && let Some((mx, mz)) = self.session.ui.replay.as_mut().and_then(|r| r.camera_jump.take())
            {
                let wx = mx as f32 / SCALE as f32;
                let wz = mz as f32 / SCALE as f32;
                let wy = sample_terrain_y(&self.map.scmap, wx, wz);
                st.camera.target = [wx, wy, wz];
                st.smooth_cam.sync_from(&st.camera);
                st.resources.update_camera(&st.queue, &st.camera);
            }
            st.sim_clock.reset();
            st.net_pause_accum = 0.0;
            self.session.interp.borrow_mut().reset();
            st.dirty_dynamic = true;
            st.window.set_title(&self.session.window_title(&self.map.map_name));
            st.window.request_redraw();
            event_loop.set_control_flow(ControlFlow::Poll);
            return;
        }
        if let Some((mx, mz)) = self
            .session
            .ui
            .replay
            .as_mut()
            .and_then(|r| r.camera_jump.take())
            .or_else(|| self.session.top_bar.pending_camera_jump.take())
        {
            self.session.caster.follow = None;
            let wx = (mx as f32 / SCALE as f32).clamp(0.0, self.map.scmap.map_width);
            let wz = (mz as f32 / SCALE as f32).clamp(0.0, self.map.scmap.map_height);
            let wy = sample_terrain_y(&self.map.scmap, wx, wz);
            let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
            st.smooth_cam.glide_to(&st.camera, [wx, wy, wz], None, None, bounds);
            st.smooth_cam.step(&mut st.camera, 1.0 / 60.0, bounds, |x, z| sample_terrain_y(&self.map.scmap, x, z));
            st.resources.update_camera(&st.queue, &st.camera);
            st.dirty_dynamic = true;
        }

        let sim_active = self.session.sim_active();
        let net_paused = sim_active && self.session.net.as_ref().is_some_and(|n| n.is_paused());
        let mut animating_sim = false;
        // Issue #39: ticks run on the sim worker (single player, replays, lockstep); a job
        // that is still running finishes (and installs) even while the game is paused.
        let job_running = self.session.sim_async.in_flight();
        if (sim_active && !net_paused) || job_running {
            if sim_active && !net_paused {
                st.net_pause_accum = 0.0;
            }
            let telemetry = &mut self.telemetry;
            let adv = self.session.drive_sim(&mut st.sim_clock, dt, sim_active && !net_paused, |ms| {
                if let Some(col) = telemetry.as_mut() {
                    col.record_sim_tick(ms);
                }
            });
            if adv.discontinuity {
                self.session.interp.borrow_mut().reset();
            } else {
                self.session.interp.borrow_mut().set_alpha(st.sim_clock.alpha());
            }
            if adv.steps > 0 {
                if self.session.end_of_game_due() {
                    self.session.end_shown = true;
                    self.session.menu = hud::MatchMenu::Score { series: crate::stats::Series::MassIncome };
                    self.session.keep_auto_replay(&self.map.map_id, false);
                    self.session.finish_achievements(&self.map);
                }
                st.window.set_title(&self.session.window_title(&self.map.map_name));
            }
            st.dirty_dynamic = true;
            st.window.request_redraw();
            animating_sim = true;
        } else if net_paused {
            // Synchronized multiplayer pause: keep `sim_clock` / `alpha` frozen at the exact
            // sub-tick instant while still polling the lockstep network core at 10 Hz for unpause.
            st.net_pause_accum += dt;
            let step_interval = 1.0 / TICK_HZ as f64;
            let mut stepped = false;
            while st.net_pause_accum >= step_interval {
                st.net_pause_accum -= step_interval;
                let _p = crate::profiler::scope("sim.step_sim");
                self.session.step_sim();
                stepped = true;
            }
            if stepped {
                st.dirty_dynamic = true;
                st.window.set_title(&self.session.window_title(&self.map.map_name));
                st.window.request_redraw();
            }
        } else if self.session.world.result().is_some() && !self.session.paused && !self.session.menu.blocks_sim() {
            // Match finished: keep death clips & victory explosion advancing smoothly.
            self.session.interp.borrow_mut().advance_post_sim(dt as f32);
            st.dirty_dynamic = true;
            st.window.request_redraw();
            animating_sim = true;
        }
        // SEB-40: ranked `--play` leaves at once (the report must go out while the
        // other seats still wait for it); the frozen final world is handed back.
        // Inlined from `leave_match` (`st` still borrows `self.state` here).
        if self.session.exit_at_match_end && self.session.end_of_game_due() {
            self.session.keep_auto_replay(&self.map.map_id, true);
            self.session.finish_achievements(&self.map);
            self.handed_world = Some(self.session.world.clone());
            self.exit = Some(PlayExit::Quit);
            event_loop.exit();
            return;
        }
        if self.session.end_of_game_due() {
            self.session.end_shown = true;
            self.session.menu = hud::MatchMenu::Score { series: crate::stats::Series::MassIncome };
            self.session.keep_auto_replay(&self.map.map_id, false);
            self.session.finish_achievements(&self.map);
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        // SEB-67: `/report` / `/block` typed on the post-game score screen (the
        // lockstep pump is stopped, so nothing else drains them; no-op otherwise).
        crate::net::drain_postgame_moderation(&mut self.session);
        // Phase 23: animated map pings keep redrawing until they expire.
        if !self.session.chat.pings.is_empty() {
            self.session.chat.prune_pings(now);
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        // Phase 100: subtitles appear / advance on real time; markers expire.
        if self.session.ui.transmissions.current.is_some() || self.session.ui.transmissions.pending_len() > 0 {
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        // Phase 62: keep animated order confirmation markers redrawing cleanly until expired.
        let ui_now = self.session.ui.now_secs();
        let is_net = self.session.net.is_some();
        self.session.pending.reconcile(&self.session.world, is_net, ui_now);
        let markers_active = self.session.pending.has_active_markers(ui_now);
        if markers_active {
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        // Phase 174: contextual first-time hints (shown once per profile, stored in settings).
        let hint_before = self.session.ui.hints.shown(ui_now);
        self.session.update_hints(ui_now);
        self.session.persist_hints();
        if self.session.ui.hints.shown(ui_now) != hint_before {
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        // Phase 90: gamepad camera / cursor / buttons.
        self.pump_gamepad(event_loop);
        let Some(st) = self.state.as_mut() else {
            return;
        };
        // Phase 23/62: smooth edge scrolling (Options -> Edge Scroll).
        let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
        if st.focused
            && !self.session.menu.is_open()
            && !self.session.chat.is_typing()
            && !st.mmb_drag
            && st.rmb_down_px.is_none()
            && crate::settings::edge_scroll_enabled()
            && let Some((cx, cy)) = st.edge_px
        {
            let (dx, dy) = crate::command_card::edge_scroll_dir(
                cx as f32,
                cy as f32,
                st.config.width as f32,
                st.config.height as f32,
                EDGE_SCROLL_MARGIN_PX,
            );
            if dx != 0.0 || dy != 0.0 {
                self.session.caster.follow = None;
                let speed = 1.1 * dt as f32 * crate::settings::camera_speeds().0;
                st.smooth_cam.pan_smooth(&st.camera, dx * speed, dy * speed, bounds);
            }
        }
        // Phase 67: scripted camera track (`camera … over m:ss`) and NIS letterbox redraws.
        let mut nis_anim = self.session.nis_letterbox();
        if let Some(rt) = self.session.world.mission() {
            let ui = &mut self.session.ui;
            if ui.mission_track_done > rt.camera_track.len() {
                // Replay seek back to before some keys were queued.
                ui.mission_track_done = rt.camera_track.len();
                ui.mission_track = None;
            }
            if let Some((i, f)) = crate::mission::camera_track_at(&rt.camera_track, self.session.world.tick())
                && i >= ui.mission_track_done
            {
                let k = rt.camera_track[i];
                if ui.mission_track.map(|t| t.0) != Some(i) {
                    ui.mission_track = Some((i, (st.camera.target[0], st.camera.target[2]), st.camera.distance));
                }
                let (_, from, from_d) = ui.mission_track.expect("just set");
                let to = (k.at.0 as f32 / 1000.0, k.at.1 as f32 / 1000.0);
                let (x, z) = (from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
                let d = k.zoom.map(|zm| from_d + (zm as f32 - from_d) * f);
                st.smooth_cam.glide_to(&st.camera, [x, sample_terrain_y(&self.map.scmap, x, z), z], d, None, bounds);
                if f >= 1.0 {
                    ui.mission_track_done = i + 1;
                    ui.mission_track = None;
                }
                nis_anim = true;
            }
        }
        if nis_anim {
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        // Phase 72: follow camera keeps gliding onto the followed unit.
        if let Some((x, z)) = crate::caster::follow_point(&mut self.session) {
            st.smooth_cam.follow(&st.camera, [x, sample_terrain_y(&self.map.scmap, x, z), z], bounds);
        }
        // Phase 144: a commander vanishing kicks the camera shake (render-only; the
        // amplitude is a fixed fraction of the view distance so it reads at any zoom).
        {
            let w = &self.session.world;
            let n = w.armies().len();
            if st.fx_prev_acu.len() != n {
                st.fx_prev_acu = (0..n).map(|a| w.commander_of(a as crate::skirmish::ArmyId).is_some()).collect();
            } else {
                for a in 0..n {
                    let alive = w.commander_of(a as crate::skirmish::ArmyId).is_some();
                    if st.fx_prev_acu[a] && !alive {
                        st.smooth_cam.kick_shake((st.camera.distance * 0.006).clamp(0.4, 5.0));
                    }
                    st.fx_prev_acu[a] = alive;
                }
            }
        }
        // Phase 207: FA's `ShakeCamera` calls of the nuke stages that fired this frame: FA's
        // falloff from the epicenter to `radius` around the camera's focus, held for FA's
        // interval. FA's magnitude has no world unit; 10 maps to ~1 % of the view distance.
        for sh in self.meshes.living.take_nuke_shakes() {
            let s = sh.strength_at([st.camera.target[0], st.camera.target[2]]);
            if s > 0.0 {
                let amp = s * 0.1 * (st.camera.distance * 0.012).clamp(0.6, 6.0);
                st.smooth_cam.hold_shake(amp, sh.secs);
            }
        }
        // Phase 62: step smooth camera pan / zoom / orbit interpolation.
        let cam_anim =
            st.smooth_cam.step(&mut st.camera, dt as f32, bounds, |x, z| sample_terrain_y(&self.map.scmap, x, z));
        if cam_anim {
            st.resources.update_camera(&st.queue, &st.camera);
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }

        // Phase 194: water, wakes, shore surf and sky cirrus run on the wall clock, so a paused
        // game (or speed 0) still asks for frames while they are on screen, at 30 Hz. Reduced
        // motion keeps a still screen instead.
        if !animating_sim
            && !st.occluded
            && !st.minimized
            && !crate::settings::reduced_motion()
            && st.resources.surface_animating()
            && now.duration_since(st.last_ambient_frame) >= Duration::from_millis(AMBIENT_FRAME_MS)
        {
            st.last_ambient_frame = now;
            st.window.request_redraw();
        }
        // Issue #50: a paused game too shows a pad as soon as its texture is decoded.
        if st.resources.tarmac_pending() && !st.occluded && !st.minimized {
            st.dirty_dynamic = true;
            st.window.request_redraw();
        }
        let wake_ms = if animating_sim || cam_anim || markers_active || nis_anim { 4 } else { 16 };
        event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(wake_ms)));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        if !self.cursor_flushing {
            if let WindowEvent::CursorMoved { position, .. } = &event {
                self.pending_cursor = Some((window_id, *position));
                return;
            }
            // Every other event sees the cursor where it really is.
            self.flush_pending_cursor(event_loop);
        }
        crate::audio_play::window_event(&mut self.session, &event);
        // Phase 111: real keyboard / mouse input switches prompts back from pad glyphs.
        if !self.pad_dispatching
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
            )
        {
            crate::pad_input::note_keyboard_mouse();
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        if st.window.id() != window_id {
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                self.leave_match(event_loop, PlayExit::Quit);
            }
            WindowEvent::ModifiersChanged(mods) => {
                st.modifiers = mods.state();
                self.session.ui.ctrl_held = st.modifiers.control_key();
                self.session.ui.alt_held = st.modifiers.alt_key();
                let shift = st.modifiers.shift_key();
                if self.session.ui.shift_held != shift {
                    self.session.ui.shift_held = shift;
                    if self.session.ui.build_drag.is_some() {
                        self.session.ui.build_drag_shift = shift;
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(f) => {
                st.focused = f;
                if !f {
                    st.smooth_cam.clear_keys();
                    // Phase 154: mouse buttons released in another window never come back.
                    st.lmb_down_px = None;
                    st.rmb_down_px = None;
                    st.rmb_last_px = None;
                    st.rmb_dragged = false;
                    st.mmb_drag = false;
                    st.mmb_last_px = None;
                    st.modifiers = ModifiersState::empty();
                    self.session.release_input_on_focus_loss();
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }
            }
            WindowEvent::Occluded(o) => {
                // Phase 154: fully hidden (X11, Windows, macOS): stop presenting; the sim keeps
                // running in `about_to_wait`. Visible again: one fresh frame.
                st.occluded = o;
                if !o {
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                st.cursor_px = None;
                self.session.ui.cursor_px = None;
                let had_hover = self.session.hover_world.take().is_some();
                if self.session.ui.hud_hover.take().is_some() || (had_hover && self.session.build_mode.is_some()) {
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // Phase 90: `ui_scale=auto` follows the display's DPI factor.
                crate::settings::set_ui_dpi(scale_factor);
                st.cached_hud = None;
                st.dirty_dynamic = true;
                st.window.request_redraw();
            }
            WindowEvent::Resized(_) => {
                // Issue #50: the size the window has now, not the event's. Events queued while the
                // match loaded name sizes it no longer has, and each cost a rebuild of the targets.
                let new_size = st.window.inner_size();
                // Phase 154: minimised windows report 0×0; nothing is presented until restored.
                let restored = std::mem::replace(&mut st.minimized, new_size.width == 0 || new_size.height == 0);
                if !st.minimized {
                    if restored || (st.config.width, st.config.height) != (new_size.width, new_size.height) {
                        st.config.width = new_size.width;
                        st.config.height = new_size.height;
                        st.surface.configure(&st.device, &st.config);
                        st.resources.resize(&st.device, new_size.width, new_size.height);
                    }
                    st.camera.set_aspect(new_size.width, new_size.height);
                    // Window re-config: apply active shadow & HDR post settings live.
                    st.resources.set_shadow_quality(&st.device, crate::settings::shadow_quality());
                    st.resources.set_water_quality(&st.device, crate::settings::water_quality());
                    st.resources.sync_render_settings(&st.device, &st.queue);
                    st.resources.update_camera(&st.queue, &st.camera);
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let cur = (position.x, position.y);
                st.cursor_px = Some(cur);
                st.edge_px = Some(cur);
                // Phase 100: the ping wheel follows the cursor and swallows world hover.
                if let Some(mut wheel) = self.session.ui.ping_wheel {
                    let s = crate::settings::ui_scale_for(st.config.width, st.config.height);
                    let item = wheel.item_at(cur.0 as f32 / s, cur.1 as f32 / s);
                    if item != wheel.hover {
                        wheel.hover = item;
                        self.session.ui.ping_wheel = Some(wheel);
                        if item.is_some() {
                            self.session.ui_sound(crate::ui_parity::UiSound::Rollover);
                        }
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                    }
                    return;
                }
                let hit = pick_terrain_point(
                    &st.camera,
                    &self.map.scmap,
                    cur.0 as f32,
                    cur.1 as f32,
                    st.config.width,
                    st.config.height,
                );
                let hud_key =
                    (st.config.width, st.config.height, self.session.world.tick(), self.session.selected.len());
                let hud_layout = match &st.cached_hud {
                    Some((w, h, t, sel, layout)) if !st.dirty_dynamic && (*w, *h, *t, *sel) == hud_key => {
                        layout.clone()
                    }
                    _ => {
                        let layout = HudLayout::compute(&self.session, st.config.width, st.config.height);
                        st.cached_hud = Some((hud_key.0, hud_key.1, hud_key.2, hud_key.3, layout.clone()));
                        layout
                    }
                };
                if let Some(ref mut rui) = self.session.ui.replay
                    && rui.dragging
                    && let Some(frac) = hud_layout.timeline_frac(cur.0 as f32)
                {
                    let fin = self.session.replay_progress().map(|p| p.1).unwrap_or(0);
                    if let Some(ref mut rui) = self.session.ui.replay {
                        rui.drag_tick = Some(crate::controls::seek_target_tick(frac, fin));
                    }
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                    return;
                }
                let over_hud = hud_layout.over_hud(cur.0 as f32, cur.1 as f32);
                // Phase 23: tooltips / cursor-mode label follow the cursor.
                self.session.ui.cursor_px = Some((cur.0 as f32, cur.1 as f32));
                let hud_hover = hud_layout.hit_test_button(cur.0 as f32, cur.1 as f32);
                if hud_hover != self.session.ui.hud_hover
                    || self.session.current_order_mode().is_some()
                    || self.session.build_mode.is_some()
                {
                    self.session.ui.hud_hover = hud_hover;
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }
                let world_hit = if over_hud { None } else { hit };
                // Phase 60: keep `hover_world` live on every cursor move so entering build
                // mode via hotkey shows the ghost immediately under the cursor.
                self.session.hover_world = world_hit;
                // Phase 143: hover = the screen-space pick a click would make.
                if self.session.update_hover_screen(
                    &st.camera,
                    &self.map.scmap,
                    if over_hud { None } else { Some((cur.0 as f32, cur.1 as f32)) },
                    st.config.width as f32,
                    st.config.height as f32,
                ) {
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }
                if self.session.build_mode.is_some() || st.lmb_down_px.is_some() {
                    if let (Some(start_px), Some(cur_w)) = (st.lmb_down_px, hit) {
                        let d = (cur.0 - start_px.0).hypot(cur.1 - start_px.1);
                        if d > 6.0
                            && self.session.build_mode.is_some()
                            && let Some(start_xz) = self.session.ui.lmb_down_world
                        {
                            self.session.ui.build_drag = Some((start_xz, world_f32_to_milli(cur_w)));
                            self.session.ui.build_drag_shift = st.modifiers.shift_key();
                        }
                        if d > 6.0
                            && self.session.build_mode.is_none()
                            && !self.session.attack_move_mode
                            && let Some(start_w) = pick_terrain_point(
                                &st.camera,
                                &self.map.scmap,
                                start_px.0 as f32,
                                start_px.1 as f32,
                                st.config.width,
                                st.config.height,
                            )
                        {
                            self.session.drag_box_world = Some((start_w, cur_w));
                        }
                    }
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }

                if let Some(down) = st.rmb_down_px {
                    if (cur.0 - down.0).hypot(cur.1 - down.1) > 6.0 {
                        st.rmb_dragged = true;
                        if self.session.ui.rmb_drag.is_none() {
                            let free_mode = self.session.build_mode.is_none()
                                && !self.session.attack_move_mode
                                && !self.session.is_replay()
                                && !st.modifiers.alt_key()
                                && self.session.ui.rmb_down_world.is_some();
                            let has_builder = self.session.selected.iter().any(|id| {
                                self.session
                                    .world
                                    .unit(*id)
                                    .is_some_and(|u| u.army == self.session.human_army && u.role.is_builder())
                            });
                            self.session.ui.rmb_drag =
                                Some(if free_mode && st.modifiers.control_key() && has_builder {
                                    crate::controls::RmbDrag::Area
                                } else if free_mode && self.session.has_mobile_selection() {
                                    crate::controls::RmbDrag::Formation
                                } else {
                                    crate::controls::RmbDrag::Pan
                                });
                        }
                    }
                    let drag_mode = self.session.ui.rmb_drag;
                    if matches!(drag_mode, Some(crate::controls::RmbDrag::Formation | crate::controls::RmbDrag::Area)) {
                        if let (Some(a), Some(cur_w)) = (self.session.ui.rmb_down_world, hit) {
                            let b = world_f32_to_milli(cur_w);
                            if drag_mode == Some(crate::controls::RmbDrag::Formation) {
                                self.session.update_formation_drag(a, b);
                            } else {
                                self.session.ui.area_drag = Some((a, b));
                            }
                            st.dirty_dynamic = true;
                            st.window.request_redraw();
                        }
                    } else if st.rmb_dragged
                        && let Some((px, py)) = st.rmb_last_px
                    {
                        let dx = (cur.0 - px) as f32;
                        let dy = (cur.1 - py) as f32;
                        let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
                        st.smooth_cam.pan_immediate(&mut st.camera, -dx * 0.0018, dy * 0.0018, bounds);
                        self.session.caster.follow = None;
                        st.resources.update_camera(&st.queue, &st.camera);
                        sync_hover_world(&mut self.session, st, &self.map.scmap);
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                    }
                    st.rmb_last_px = Some(cur);
                }

                if st.mmb_drag {
                    if let Some((px, py)) = st.mmb_last_px {
                        let dx = (cur.0 - px) as f32;
                        let dy = (cur.1 - py) as f32;
                        st.smooth_cam.orbit_immediate(&mut st.camera, -dx * 0.006, dy * 0.006);
                        st.resources.update_camera(&st.queue, &st.camera);
                        sync_hover_world(&mut self.session, st, &self.map.scmap);
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                    }
                    st.mmb_last_px = Some(cur);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // Phase 39: optional left/right swap.
                let button = match button {
                    MouseButton::Left if crate::settings::mouse_swap() => MouseButton::Right,
                    MouseButton::Right if crate::settings::mouse_swap() => MouseButton::Left,
                    b => b,
                };
                let pressed = state == ElementState::Pressed;
                // Phase 67: scripted cinematics lock player input (releases still pass).
                if pressed && self.session.nis_letterbox() {
                    return;
                }
                // Phase 100: an open ping wheel takes the click (LMB sends, other buttons cancel).
                if let Some(wheel) = self.session.ui.ping_wheel {
                    if pressed {
                        let item = if button == MouseButton::Left { wheel.hover } else { None };
                        self.session.close_ping_wheel(item);
                        crate::audio_play::pump_immediate_acks(&mut self.session);
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                    }
                    return;
                }
                let cur = st.cursor_px.unwrap_or((st.config.width as f64 * 0.5, st.config.height as f64 * 0.5));
                let shift = st.modifiers.shift_key();
                let hud_layout = HudLayout::compute(&self.session, st.config.width, st.config.height);
                if self.session.loading() {
                    return;
                }
                if pressed
                    && button == MouseButton::Left
                    && let Some(ml) = hud::MatchMenuLayout::compute(&self.session, st.config.width, st.config.height)
                {
                    if let Some(act) = ml.hit(cur.0 as f32, cur.1 as f32) {
                        self.handle_match_menu_action(event_loop, act);
                    }
                    if let Some(st) = self.state.as_mut() {
                        st.dirty_dynamic = true;
                        st.window.set_title(&self.session.window_title(&self.map.map_name));
                        st.window.request_redraw();
                    }
                    return;
                }

                // Phase 23 map pings: Alt+LMB alert, Alt+Shift+LMB attack, Alt+RMB move.
                if pressed
                    && st.modifiers.alt_key()
                    && matches!(button, MouseButton::Left | MouseButton::Right)
                    && !self.session.is_replay()
                {
                    let (px, py) = (cur.0 as f32, cur.1 as f32);
                    let target = if let Some((u, v)) = hud_layout.hit_test_minimap(px, py) {
                        Some(((u as f64 * self.map.size.0 as f64) as i64, (v as f64 * self.map.size.1 as f64) as i64))
                    } else if hud_layout.over_hud(px, py) {
                        None
                    } else {
                        pick_terrain_point(&st.camera, &self.map.scmap, px, py, st.config.width, st.config.height)
                            .map(world_f32_to_milli)
                    };
                    if let Some((x, z)) = target {
                        let kind = match (button, shift) {
                            (MouseButton::Right, _) => crate::chat::PingKind::Move,
                            (_, true) => crate::chat::PingKind::Attack,
                            _ => crate::chat::PingKind::Alert,
                        };
                        self.session.send_ping_kind(kind, x, z);
                        crate::audio_play::pump_immediate_acks(&mut self.session);
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                        return;
                    }
                }

                match button {
                    MouseButton::Left => {
                        if !pressed
                            && let Some(ref mut rui) = self.session.ui.replay
                            && rui.dragging
                        {
                            rui.dragging = false;
                            if let Some(t) = rui.drag_tick.take() {
                                self.session.request_seek_tick(t);
                            }
                            st.dirty_dynamic = true;
                            st.window.request_redraw();
                            return;
                        }
                        if pressed && let Some(th) = hud_layout.timeline_hit(cur.0 as f32, cur.1 as f32) {
                            let max_speed = self.session.max_speed();
                            match th {
                                hud::TimelineHit::Seek(frac) => {
                                    let fin = self.session.replay_progress().map(|p| p.1).unwrap_or(0);
                                    if let Some(ref mut rui) = self.session.ui.replay {
                                        rui.dragging = true;
                                        rui.drag_tick = Some(crate::controls::seek_target_tick(frac, fin));
                                    }
                                }
                                hud::TimelineHit::TogglePause => self.session.paused = !self.session.paused,
                                hud::TimelineHit::Slower => {
                                    self.session.speed = (self.session.speed / 2).clamp(1, max_speed)
                                }
                                hud::TimelineHit::Faster => {
                                    self.session.speed = (self.session.speed * 2).clamp(1, max_speed)
                                }
                                hud::TimelineHit::Perspective => self.session.cycle_replay_perspective(),
                                hud::TimelineHit::PrevBookmark => {
                                    self.session.jump_adjacent_bookmark(false);
                                }
                                hud::TimelineHit::NextBookmark => {
                                    self.session.jump_adjacent_bookmark(true);
                                }
                                hud::TimelineHit::Bookmark(idx) => {
                                    self.session.jump_to_bookmark(idx);
                                }
                            }
                            st.dirty_dynamic = true;
                            st.window.request_redraw();
                            return;
                        }
                        if pressed {
                            if let Some(series) = hud_layout.hit_test_caster_tab(cur.0 as f32, cur.1 as f32) {
                                self.session.caster.series = series;
                                st.dirty_dynamic = true;
                                st.window.request_redraw();
                                return;
                            }
                            if let Some(act) = hud_layout.hit_test_button(cur.0 as f32, cur.1 as f32) {
                                self.session.ui_sound(crate::ui_parity::UiSound::click_for(act));
                                self.session.trigger_hud_action(act, shift);
                                st.dirty_dynamic = true;
                                st.window.request_redraw();
                                return;
                            }
                            if let Some((u, v)) = hud_layout.hit_test_minimap(cur.0 as f32, cur.1 as f32) {
                                self.session.caster.follow = None;
                                let wx = u * self.map.scmap.map_width;
                                let wz = v * self.map.scmap.map_height;
                                let wy = sample_terrain_y(&self.map.scmap, wx, wz);
                                let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
                                st.smooth_cam.glide_to(&st.camera, [wx, wy, wz], None, None, bounds);
                                st.smooth_cam.step(&mut st.camera, 1.0 / 60.0, bounds, |x, z| {
                                    sample_terrain_y(&self.map.scmap, x, z)
                                });
                                st.resources.update_camera(&st.queue, &st.camera);
                                st.dirty_dynamic = true;
                                st.window.request_redraw();
                                return;
                            }
                            if hud_layout.over_hud(cur.0 as f32, cur.1 as f32) {
                                return;
                            }
                            st.lmb_down_px = Some(cur);
                            self.session.ui.lmb_down_world = pick_terrain_point(
                                &st.camera,
                                &self.map.scmap,
                                cur.0 as f32,
                                cur.1 as f32,
                                st.config.width,
                                st.config.height,
                            )
                            .map(world_f32_to_milli);
                        } else if let Some(down) = st.lmb_down_px.take() {
                            self.session.drag_box_world = None;
                            self.session.ui.lmb_down_world = None;
                            let drag_dist = (cur.0 - down.0).hypot(cur.1 - down.1);
                            if self.session.ui.build_drag.is_some() {
                                self.session
                                    .latency_probe
                                    .begin_input(crate::pending_orders::ProbeKind::OrderBuild, st.frame_index);
                                if !self.session.finish_build_drag(shift)
                                    && let Some(hit) = pick_terrain_point(
                                        &st.camera,
                                        &self.map.scmap,
                                        cur.0 as f32,
                                        cur.1 as f32,
                                        st.config.width,
                                        st.config.height,
                                    )
                                {
                                    let pick_r = pick_radius_for_camera(&st.camera);
                                    self.session.issue_left_click_action(world_f32_to_milli(hit), shift, pick_r);
                                }
                                self.session.latency_probe.end_input(self.session.selected.len());
                                crate::audio_play::pump_immediate_acks(&mut self.session);
                                st.dirty_dynamic = true;
                                st.window.request_redraw();
                                return;
                            }
                            if let Some(hit) = pick_terrain_point(
                                &st.camera,
                                &self.map.scmap,
                                cur.0 as f32,
                                cur.1 as f32,
                                st.config.width,
                                st.config.height,
                            ) {
                                let pick_r = pick_radius_for_camera(&st.camera);
                                let world_xz = world_f32_to_milli(hit);
                                if drag_dist <= 6.0
                                    || self.session.build_mode.is_some()
                                    || self.session.attack_move_mode
                                {
                                    let pkind = if self.session.build_mode.is_some() {
                                        crate::pending_orders::ProbeKind::OrderBuild
                                    } else if self.session.attack_move_mode {
                                        crate::pending_orders::ProbeKind::OrderAttack
                                    } else {
                                        crate::pending_orders::ProbeKind::Select
                                    };
                                    self.session.latency_probe.begin_input(pkind, st.frame_index);
                                    if !self.session.issue_left_click_action_screen(
                                        (cur.0 as f32, cur.1 as f32),
                                        world_xz,
                                        shift,
                                        pick_r,
                                        &st.camera,
                                        &self.map.scmap,
                                        st.config.width as f32,
                                        st.config.height as f32,
                                    ) {
                                        let now = self.session.ui.now_secs();
                                        self.session.click_select(
                                            (cur.0 as f32, cur.1 as f32),
                                            shift,
                                            st.modifiers.control_key(),
                                            now,
                                            &st.camera,
                                            &self.map.scmap,
                                            st.config.width as f32,
                                            st.config.height as f32,
                                        );
                                    }
                                    self.session.latency_probe.end_input(self.session.selected.len());
                                    crate::audio_play::pump_immediate_acks(&mut self.session);
                                } else if let Some(start_hit) = pick_terrain_point(
                                    &st.camera,
                                    &self.map.scmap,
                                    down.0 as f32,
                                    down.1 as f32,
                                    st.config.width,
                                    st.config.height,
                                ) {
                                    self.session
                                        .latency_probe
                                        .begin_input(crate::pending_orders::ProbeKind::Select, st.frame_index);
                                    if !self.session.finish_waypoint_drag(
                                        world_f32_to_milli(start_hit),
                                        world_xz,
                                        pick_r,
                                    ) {
                                        self.session.select_box_ex(
                                            world_f32_to_milli(start_hit),
                                            world_xz,
                                            shift,
                                            st.modifiers.alt_key(),
                                        );
                                    }
                                    self.session.latency_probe.end_input(self.session.selected.len());
                                    crate::audio_play::pump_immediate_acks(&mut self.session);
                                }
                            }
                            st.dirty_dynamic = true;
                            st.window.set_title(&self.session.window_title(&self.map.map_name));
                            st.window.request_redraw();
                        }
                    }
                    MouseButton::Right => {
                        if pressed {
                            if let Some(act) = hud_layout.hit_test_button(cur.0 as f32, cur.1 as f32) {
                                self.session.trigger_hud_secondary(act, shift);
                                st.dirty_dynamic = true;
                                st.window.request_redraw();
                                return;
                            }
                            if let Some((u, v)) = hud_layout.hit_test_minimap(cur.0 as f32, cur.1 as f32) {
                                let wx = (u as f64 * self.map.size.0 as f64).round() as i64;
                                let wz = (v as f64 * self.map.size.1 as f64).round() as i64;
                                let pkind = if shift {
                                    crate::pending_orders::ProbeKind::OrderQueue
                                } else {
                                    crate::pending_orders::ProbeKind::OrderMove
                                };
                                self.session.latency_probe.begin_input(pkind, st.frame_index);
                                self.session.issue_right_click((wx, wz), shift, 4 * SCALE);
                                self.session.latency_probe.end_input(self.session.selected.len());
                                crate::audio_play::pump_immediate_acks(&mut self.session);
                                st.dirty_dynamic = true;
                                st.window.request_redraw();
                                return;
                            }
                            if hud_layout.over_hud(cur.0 as f32, cur.1 as f32) {
                                return;
                            }
                            st.rmb_down_px = Some(cur);
                            st.rmb_last_px = Some(cur);
                            st.rmb_dragged = false;
                            self.session.ui.rmb_drag = None;
                            self.session.ui.rmb_down_world = pick_terrain_point(
                                &st.camera,
                                &self.map.scmap,
                                cur.0 as f32,
                                cur.1 as f32,
                                st.config.width,
                                st.config.height,
                            )
                            .map(world_f32_to_milli);
                        } else {
                            let was_drag = st.rmb_dragged;
                            // A release without a world press (HUD / minimap) issues nothing.
                            if st.rmb_down_px.take().is_none() {
                                return;
                            }
                            st.rmb_last_px = None;
                            st.rmb_dragged = false;
                            self.session.ui.rmb_down_world = None;
                            match self.session.ui.rmb_drag.take() {
                                Some(crate::controls::RmbDrag::Formation) => {
                                    self.session
                                        .latency_probe
                                        .begin_input(crate::pending_orders::ProbeKind::OrderMove, st.frame_index);
                                    self.session.finish_formation_drag(shift);
                                    self.session.latency_probe.end_input(self.session.selected.len());
                                    crate::audio_play::pump_immediate_acks(&mut self.session);
                                    st.dirty_dynamic = true;
                                    st.window.request_redraw();
                                    return;
                                }
                                Some(crate::controls::RmbDrag::Area) => {
                                    if let Some((c, e)) = self.session.ui.area_drag.take() {
                                        self.session
                                            .latency_probe
                                            .begin_input(crate::pending_orders::ProbeKind::Other, st.frame_index);
                                        // Phase 173: FAF area attack/move in attack/move mode.
                                        let mode = self.session.current_order_mode();
                                        if crate::settings::faf_area_orders()
                                            && (self.session.attack_move_mode
                                                || matches!(
                                                    mode,
                                                    Some(
                                                        crate::command_card::OrderKind::Attack
                                                            | crate::command_card::OrderKind::Move
                                                    )
                                                ))
                                        {
                                            let attack = self.session.attack_move_mode
                                                || mode == Some(crate::command_card::OrderKind::Attack);
                                            self.session.issue_area_attack_move(c, e, attack, shift);
                                        } else {
                                            self.session.issue_area_command(c, e, shift);
                                        }
                                        self.session.latency_probe.end_input(self.session.selected.len());
                                        crate::audio_play::pump_immediate_acks(&mut self.session);
                                    }
                                    st.dirty_dynamic = true;
                                    st.window.request_redraw();
                                    return;
                                }
                                _ => {}
                            }
                            if !was_drag
                                && let Some(hit) = pick_terrain_point(
                                    &st.camera,
                                    &self.map.scmap,
                                    cur.0 as f32,
                                    cur.1 as f32,
                                    st.config.width,
                                    st.config.height,
                                )
                            {
                                let pick_r = pick_radius_for_camera(&st.camera);
                                let pkind = if shift {
                                    crate::pending_orders::ProbeKind::OrderQueue
                                } else {
                                    crate::pending_orders::ProbeKind::OrderMove
                                };
                                self.session.latency_probe.begin_input(pkind, st.frame_index);
                                // Phase 173: Shift+RMB on a waypoint = delete (split out).
                                if shift && self.session.waypoint_at(world_f32_to_milli(hit), pick_r).is_some() {
                                    self.session.try_delete_waypoint(world_f32_to_milli(hit));
                                    self.session.latency_probe.end_input(self.session.selected.len());
                                    st.dirty_dynamic = true;
                                    st.window.request_redraw();
                                    return;
                                }
                                // Phase 143: unit targets resolve on screen first.
                                if !self.session.issue_right_click_screen(
                                    &st.camera,
                                    &self.map.scmap,
                                    (cur.0 as f32, cur.1 as f32),
                                    st.config.width as f32,
                                    st.config.height as f32,
                                    shift,
                                ) {
                                    self.session.issue_right_click(world_f32_to_milli(hit), shift, pick_r);
                                }
                                self.session.latency_probe.end_input(self.session.selected.len());
                                crate::audio_play::pump_immediate_acks(&mut self.session);
                                st.dirty_dynamic = true;
                                st.window.set_title(&self.session.window_title(&self.map.map_name));
                                st.window.request_redraw();
                            }
                        }
                    }
                    MouseButton::Middle => {
                        st.mmb_drag = pressed;
                        st.mmb_last_px = if pressed { Some(cur) } else { None };
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 40.0) as f32,
                };
                // Phase 174: the open hotkey overlay takes the wheel (one column per notch).
                if steps.abs() > 0.0 && self.session.ui.hotkey_overlay.is_some() {
                    let s = crate::settings::ui_scale_for(st.config.width, st.config.height);
                    let (lw, lh) = (st.config.width as f32 / s, st.config.height as f32 / s);
                    let rows = crate::help::overlay_grid(lw, lh).1 as i32;
                    let k = crate::help::OverlayKey::Scroll(if steps > 0.0 { -rows } else { rows });
                    self.session.hotkey_overlay_key(k, lw, lh);
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                } else if steps.abs() > 0.0 && self.session.ui.transmission_log.is_some() {
                    self.session.scroll_transmission_log(if steps > 0.0 { 2 } else { -2 });
                    st.window.request_redraw();
                } else if steps.abs() > 0.0 && !self.session.nis_letterbox() {
                    self.session
                        .latency_probe
                        .begin_input(crate::pending_orders::ProbeKind::CameraZoom, st.frame_index);
                    // Phase 93: Options -> Camera -> Zoom speed. Phase 141: anchored on the
                    // ground point under the cursor (FA's zoom-to-cursor).
                    let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
                    let anchor = self.session.hover_world;
                    st.smooth_cam.add_zoom_at(
                        &mut st.camera,
                        steps * crate::settings::camera_speeds().1,
                        anchor,
                        bounds,
                    );
                    self.session.latency_probe.end_input(self.session.selected.len());
                    st.resources.update_camera(&st.queue, &st.camera);
                    sync_hover_world(&mut self.session, st, &self.map.scmap);
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Released => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let keymap = crate::keymap::active();
                    let card_active = crate::settings::card_hotkeys_enabled() && self.session.card_active();
                    let bounds = (self.map.scmap.map_width, self.map.scmap.map_height);
                    // Check without modifiers too so releasing Shift/Ctrl mid-pan never leaves a key stuck.
                    for mods in [
                        (st.modifiers.control_key(), st.modifiers.shift_key(), st.modifiers.alt_key()),
                        (false, false, false),
                    ] {
                        if let Some(action) = keymap.lookup(code, mods.0, mods.1, mods.2, card_active) {
                            use crate::camera::CameraKey as CK;
                            use crate::keymap::Action as KA;
                            let ck = match action {
                                KA::PanUp => Some(CK::PanUp),
                                KA::PanDown => Some(CK::PanDown),
                                KA::PanLeft => Some(CK::PanLeft),
                                KA::PanRight => Some(CK::PanRight),
                                KA::OrbitLeft => Some(CK::OrbitLeft),
                                KA::OrbitRight => Some(CK::OrbitRight),
                                _ => None,
                            };
                            if let Some(k) = ck {
                                st.smooth_cam.set_key(k, false, &mut st.camera, bounds);
                            }
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let shift = st.modifiers.shift_key();
                let ctrl = st.modifiers.control_key();
                // Phase 147: the playtest note box takes the keyboard first.
                if self.session.playtest.typing() {
                    match event.physical_key {
                        PhysicalKey::Code(KeyCode::Escape) => {
                            self.session.playtest.cancel();
                            // Phase 248: Esc in the note drops a pending sign-off verdict.
                            if let Some(so) = self.session.signoff.as_mut() {
                                so.note_cancelled();
                            }
                        }
                        PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => {
                            if let Some(note) = self.session.playtest.submit() {
                                // Phase 248: the note completes a pending sign-off verdict; the
                                // report keeps the row id in front of the note.
                                let note = match self.session.signoff.as_mut() {
                                    Some(so) => so.note_filed(note),
                                    None => note,
                                };
                                Self::capture_playtest(
                                    st,
                                    &mut self.session,
                                    &self.map,
                                    &self.meshes,
                                    &mut self.playtest_jobs,
                                    note,
                                );
                            }
                        }
                        PhysicalKey::Code(KeyCode::Backspace) => {
                            self.session.playtest.backspace();
                        }
                        _ => {
                            if let Some(text) = &event.text {
                                self.session.playtest.type_text(text.as_str());
                            }
                        }
                    }
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                    return;
                }
                // Phase 248: in sign-off mode the panel keys (F5-F8, Page Up / Down, Home) come
                // first; every other key plays the match as usual.
                if !self.session.chat.is_typing()
                    && let PhysicalKey::Code(code) = event.physical_key
                    && let Some(so) = self.session.signoff.as_mut()
                    && so.key(code, &mut self.session.playtest)
                {
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                    return;
                }
                if self.session.chat.is_typing() {
                    match event.physical_key {
                        PhysicalKey::Code(KeyCode::Escape) => {
                            self.session.chat.input = None;
                        }
                        PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => {
                            self.session.chat.submit();
                            self.session.flush_local_chat();
                        }
                        PhysicalKey::Code(KeyCode::Backspace) => {
                            self.session.chat.backspace();
                        }
                        _ => {
                            if let Some(text) = &event.text {
                                self.session.chat.type_text(text.as_str());
                            }
                        }
                    }
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                    return;
                }
                // Phase 174: the open hotkey overlay takes the keyboard (typing searches).
                if self.session.ui.hotkey_overlay.is_some() {
                    let s = crate::settings::ui_scale_for(st.config.width, st.config.height);
                    let (lw, lh) = (st.config.width as f32 / s, st.config.height as f32 / s);
                    let (cols, rows) = crate::help::overlay_grid(lw, lh);
                    let rows_i = rows as i32;
                    let alt = st.modifiers.alt_key();
                    use crate::help::OverlayKey as OK2;
                    let k = match event.physical_key {
                        PhysicalKey::Code(KeyCode::Escape) => OK2::Close,
                        PhysicalKey::Code(code)
                            if crate::keymap::active().lookup(code, ctrl, shift, alt, false)
                                == Some(crate::keymap::Action::HotkeyOverlay) =>
                        {
                            OK2::Close
                        }
                        PhysicalKey::Code(KeyCode::Backspace) => OK2::Backspace,
                        PhysicalKey::Code(KeyCode::ArrowDown) => OK2::Scroll(rows_i),
                        PhysicalKey::Code(KeyCode::ArrowUp) => OK2::Scroll(-rows_i),
                        PhysicalKey::Code(KeyCode::PageDown) => OK2::Scroll(rows_i * cols as i32),
                        PhysicalKey::Code(KeyCode::PageUp) => OK2::Scroll(-rows_i * cols as i32),
                        PhysicalKey::Code(KeyCode::Home) => OK2::Home,
                        _ if ctrl || alt => OK2::Ignore,
                        _ => event.text.as_ref().map_or(OK2::Ignore, |t| OK2::Type(t.to_string())),
                    };
                    self.session.hotkey_overlay_key(k, lw, lh);
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                    return;
                }
                // Phase 67: during a NIS only Esc / Space (skip) are handled.
                if self.session.nis_letterbox() {
                    if matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape | KeyCode::Space))
                        && let Some((at, zoom)) = self.session.skip_nis()
                    {
                        let (wx, wz) = (at.0 as f32 / 1000.0, at.1 as f32 / 1000.0);
                        st.camera.target = [wx, sample_terrain_y(&self.map.scmap, wx, wz), wz];
                        if let Some(z) = zoom {
                            st.camera.distance = z as f32;
                        }
                        st.smooth_cam.sync_from(&st.camera);
                        st.resources.update_camera(&st.queue, &st.camera);
                    }
                    st.dirty_dynamic = true;
                    st.window.request_redraw();
                    return;
                }
                // Phase 195: the open team-share panel takes arrows, digits, Backspace and Enter.
                if matches!(self.session.menu, hud::MatchMenu::TeamShare(_)) {
                    use crate::team_share_ui::ShareKey as SK;
                    let key = match event.physical_key {
                        PhysicalKey::Code(KeyCode::ArrowUp) => Some(SK::Up),
                        PhysicalKey::Code(KeyCode::ArrowDown | KeyCode::Tab) => Some(SK::Down),
                        PhysicalKey::Code(KeyCode::ArrowLeft) => Some(SK::Step { up: false, fine: shift }),
                        PhysicalKey::Code(KeyCode::ArrowRight) => Some(SK::Step { up: true, fine: shift }),
                        PhysicalKey::Code(KeyCode::Backspace) => Some(SK::Backspace),
                        PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => Some(SK::Enter),
                        _ if ctrl || st.modifiers.alt_key() => None,
                        // Phase 260: give, ask, give units.
                        PhysicalKey::Code(KeyCode::KeyG) if !shift => Some(SK::Gift),
                        PhysicalKey::Code(KeyCode::KeyA) if !shift => Some(SK::Ask),
                        PhysicalKey::Code(KeyCode::KeyU) if !shift => Some(SK::Units),
                        _ => event
                            .text
                            .as_ref()
                            .and_then(|t| t.chars().next())
                            .and_then(|c| c.to_digit(10))
                            .map(|d| SK::Digit(d as u8)),
                    };
                    if let Some(k) = key
                        && self.session.share_panel_key(k)
                    {
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                        return;
                    }
                }
                // Phase 23: every binding goes through the (remappable) key map.
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                let keymap = crate::keymap::active();
                let card_active = crate::settings::card_hotkeys_enabled() && self.session.card_active();
                let Some(action) = keymap.lookup(code, ctrl, shift, st.modifiers.alt_key(), card_active) else {
                    return;
                };
                self.run_key_action(action, shift);
            }
            WindowEvent::RedrawRequested => {
                if st.occluded || st.minimized {
                    return;
                }
                // Phase 94: battery frame cap (no-op on mains / cap off).
                crate::low_end::pace_frame();
                // Phase 23: OS cursor follows the targeting mode.
                use crate::command_card::OrderKind as OK;
                use winit::window::CursorIcon as CI;
                let want = match (self.session.current_order_mode(), self.session.build_mode.is_some()) {
                    (Some(OK::Attack | OK::Overcharge | OK::LaunchMissile), _) => CI::Crosshair,
                    (Some(OK::Move | OK::Patrol | OK::Load | OK::Unload), _) => CI::Move,
                    (Some(OK::Assist | OK::Guard | OK::Repair), _) => CI::Copy,
                    (Some(OK::Reclaim), _) => CI::Grab,
                    (None, true) => CI::Cell,
                    (Some(_), _) => CI::Default,
                    // Phase 143 + 173: hovered target / reclaimable wreck or prop.
                    (None, false) => match self.session.hover_context() {
                        crate::controls::HoverContext::Attack => CI::Crosshair,
                        crate::controls::HoverContext::Repair | crate::controls::HoverContext::Assist => CI::Copy,
                        crate::controls::HoverContext::None => {
                            let reclaim = self.session.hover_world.is_some_and(|h| {
                                self.session
                                    .reclaim_hover_at((
                                        (h[0] as f64 * SCALE as f64).round() as i64,
                                        (h[2] as f64 * SCALE as f64).round() as i64,
                                    ))
                                    .is_some()
                            });
                            if reclaim { CI::Grab } else { CI::Default }
                        }
                    },
                };
                if want != st.cursor_icon {
                    st.cursor_icon = want;
                    st.window.set_cursor(want);
                }
                st.device.poll(wgpu::Maintain::Poll);
                let gpu_ms = st.resources.poll_gpu_timer().map(|(s, m)| s + m).unwrap_or(0.0);
                // Phase 48: mission messages / objective changes → banner, camera requests.
                if let Some(rt) = self.session.world.mission() {
                    // Phase 100: `say` lines are transmissions (subtitle box + voice), not banners.
                    let mut banner = None;
                    let mut sounds = Vec::new();
                    let states: Vec<crate::mission::ObjectiveState> =
                        rt.mission.objectives.iter().map(|o| rt.objectives[&o.id]).collect();
                    for (i, o) in rt.mission.objectives.iter().enumerate() {
                        if self.session.ui.mission_objectives.get(i).is_some_and(|s| *s != states[i]) {
                            banner = Some(format!(
                                "Objective {:?}: {}",
                                states[i],
                                crate::help::expand_key_placeholders(&o.text)
                            ));
                            sounds.push(match states[i] {
                                crate::mission::ObjectiveState::Complete => {
                                    crate::ui_parity::UiSound::ObjectiveComplete
                                }
                                crate::mission::ObjectiveState::Failed => crate::ui_parity::UiSound::ObjectiveFailed,
                                crate::mission::ObjectiveState::Active => crate::ui_parity::UiSound::ObjectiveNew,
                            });
                        }
                    }
                    if rt.phase_log.len() > self.session.ui.mission_phases.max(1)
                        && let Some(p) = rt.phase_log.last().and_then(|(_, p)| rt.mission.phases.get(*p))
                    {
                        banner = Some(format!("New phase: {}", p.title));
                        sounds.push(crate::ui_parity::UiSound::ObjectiveNew);
                    }
                    self.session.ui.mission_phases = rt.phase_log.len();
                    let cam = rt.camera;
                    self.session.ui.mission_said = rt.log.len();
                    self.session.ui.mission_objectives = states;
                    if let Some(b) = banner {
                        self.session.status_banner = b;
                    }
                    for snd in sounds {
                        self.session.ui_sound(snd);
                    }
                    if let Some((t, at, zoom)) = cam
                        && self.session.ui.mission_camera != Some(t)
                    {
                        self.session.ui.mission_camera = Some(t);
                        let (wx, wz) = (at.0 as f32 / 1000.0, at.1 as f32 / 1000.0);
                        st.camera.target = [wx, sample_terrain_y(&self.map.scmap, wx, wz), wz];
                        if let Some(z) = zoom {
                            st.camera.distance = z as f32;
                        }
                        st.smooth_cam.sync_from(&st.camera);
                        st.resources.update_camera(&st.queue, &st.camera);
                        st.dirty_dynamic = true;
                    }
                }
                // Phase 99: custom map-script announcements and unsupported-call / disable notices.
                if let Some(ms) = self.session.world.map_script() {
                    let anns = ms.announcements();
                    if anns.len() > self.session.ui.script_announced {
                        if let Some((_, text)) = anns.last() {
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                self.session.status_banner = trimmed.to_string();
                            }
                        }
                        self.session.ui.script_announced = anns.len();
                    }
                    let rep = ms.report();
                    if let Some(ref reason) = rep.disabled_reason
                        && !self.session.ui.script_warned_disabled
                    {
                        self.session.ui.script_warned_disabled = true;
                        let msg = format!("Map script disabled: {reason}");
                        eprintln!("[mapscript] {msg}");
                        self.session.status_banner = msg;
                    } else if rep.unsupported_calls.len() > self.session.ui.script_warned_unsup {
                        self.session.ui.script_warned_unsup = rep.unsupported_calls.len();
                        let names: Vec<&str> = rep.unsupported_calls.keys().take(4).map(String::as_str).collect();
                        eprintln!(
                            "[mapscript] {} unsupported script call(s): {}",
                            rep.unsupported_calls.len(),
                            names.join(", ")
                        );
                    }
                }
                // Phase 34: hide reclaimed trees / rocks (also restores them after a seek back).
                let gone = self.session.world.props_gone();
                if gone.len() != st.props_hidden && st.props_filtered_at.elapsed().as_secs_f32() >= 1.0 {
                    // Phase 154: dead record slots instead of rebuilding every prop template.
                    st.resources.hide_reclaimed_props(&st.queue, gone);
                    st.props_hidden = gone.len();
                    st.props_filtered_at = Instant::now();
                }
                if crate::profiler::overlay_visible() || self.session.latency_probe.enabled() {
                    st.dirty_dynamic = true;
                }
                // Phase 60: re-project cursor every frame while placing so the ghost stays
                // locked to the pointer even across camera moves or window resizes.
                if self.session.build_mode.is_some() && sync_hover_world(&mut self.session, st, &self.map.scmap) {
                    st.dirty_dynamic = true;
                }
                let mut prep_ms = 0.0;
                if st.dirty_dynamic {
                    let t_prep = Instant::now();
                    upload_frame_resources(
                        &st.device,
                        &mut st.resources,
                        &st.templates,
                        &self.session,
                        &self.map,
                        &self.meshes,
                        &st.camera,
                        st.config.width,
                        st.config.height,
                    );
                    prep_ms = t_prep.elapsed().as_secs_f64() * 1000.0;
                    st.cached_hud = None;
                    st.dirty_dynamic = false;
                } else if st.resources.water2_active() {
                    // Phase 194: shore surf keeps rolling on frames without new unit data.
                    st.resources.update_shore_waves(&st.device, &st.camera);
                }
                let frame = match st.surface.get_current_texture() {
                    Ok(f) => f,
                    Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                        st.surface.configure(&st.device, &st.config);
                        // Phase 154: retry at once (a paused game asks for no other frame).
                        st.dirty_dynamic = true;
                        st.window.request_redraw();
                        return;
                    }
                    Err(wgpu::SurfaceError::Timeout) => {
                        st.window.request_redraw();
                        return;
                    }
                    Err(e) => {
                        st.surface_errors += 1;
                        if st.surface_errors.is_power_of_two() {
                            eprintln!("[render] swapchain image unavailable ({e}), {} times", st.surface_errors);
                        }
                        st.window.request_redraw();
                        return;
                    }
                };
                let resolve_view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder = st
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("play_win_encoder") });
                let t_encode = Instant::now();
                {
                    let _p = crate::profiler::scope("render.encode_submit");
                    st.resources.encode_draw(&mut encoder, &resolve_view, st.clear_color);
                    st.queue.submit(Some(encoder.finish()));
                    st.resources.gpu_timer_after_submit();
                }
                // Phase 94: dynamic resolution / effect budgets follow the frame time.
                let cpu_ms = prep_ms + t_encode.elapsed().as_secs_f64() * 1000.0;
                let gpu_frame_ms = crate::viewer::gpu_frame_ms(st.resources.last_gpu_frame_ms(), gpu_ms);
                st.resources.low_end_frame(&st.device, cpu_ms, gpu_frame_ms);
                {
                    let _p = crate::profiler::scope("render.present");
                    frame.present();
                }
                st.frame_index = st.frame_index.wrapping_add(1);
                let now_f = Instant::now();
                if let Some(prev) = self.telemetry_last_frame.replace(now_f)
                    && let Some(col) = self.telemetry.as_mut()
                {
                    col.record_frame(now_f.duration_since(prev).as_secs_f64() * 1000.0);
                }
                self.session.latency_probe.on_frame_presented(st.frame_index, prep_ms, gpu_ms);
                crate::profiler::end_frame(None);
                if crate::profiler::overlay_visible() {
                    st.window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {

    /// Playtest: edge scrolling reaches 12 px inside the window edge (was 4 px), so a cursor
    /// a few pixels off the border still pans the camera, and one well inside does not.
    #[test]
    fn edge_scroll_margin_reaches_twelve_px_inside_the_window() {
        use crate::command_card::edge_scroll_dir;
        assert_eq!(EDGE_SCROLL_MARGIN_PX, 12.0);
        let m = EDGE_SCROLL_MARGIN_PX;
        assert_eq!(edge_scroll_dir(10.0, 300.0, 800.0, 600.0, m), (-1.0, 0.0), "10 px in from the left pans left");
        assert_eq!(edge_scroll_dir(790.0, 300.0, 800.0, 600.0, m), (1.0, 0.0), "10 px in from the right pans right");
        assert_eq!(edge_scroll_dir(400.0, 590.0, 800.0, 600.0, m), (0.0, -1.0), "10 px above the bottom pans down");
        assert_eq!(edge_scroll_dir(13.0, 300.0, 800.0, 600.0, m), (0.0, 0.0), "13 px in is outside the reach");
    }

    /// SEB-67: a REPORT chip closes the score screen and turns chat into the report form.
    #[test]
    fn start_player_report_prefills_chat_like_the_lobby_button() {
        let w = crate::skirmish::tests::test_world(3);
        let name = w.army(1).map(|a| a.name.clone()).unwrap();
        let mut sess = PlaySession::new(w, 0, false, 1);
        sess.menu = hud::MatchMenu::Score { series: crate::stats::Series::MassIncome };
        sess.start_player_report(1);
        assert!(matches!(sess.menu, hud::MatchMenu::None));
        let inp = sess.chat.input.as_ref().expect("chat input opens");
        assert_eq!(inp.text, format!("/report {name} "));
        assert!(!inp.allies);
        assert!(sess.chat.lines.iter().any(|l| l.text.contains(&name)), "hint names the player");
    }

    #[test]
    fn reclaimed_props_become_dead_records_and_come_back() {
        use crate::gpu_cull::{DEAD_BATCH, LodChain, make_record};
        let inst = |x: f32, z: f32| {
            crate::viewer::GpuUnitInstance::from_basis(
                [x, 0.0, z],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [1.0; 3],
                [1.0; 4],
                [0.0; 4],
            )
        };
        let chain = LodChain::new(&[(0, 100.0)]);
        let all = vec![
            make_record(inst(10.5, 20.25), [10.5, 0.0, 20.25], 1.0, chain),
            make_record(inst(30.0, 40.0), [30.0, 0.0, 40.0], 1.0, chain),
        ];
        let mut live = all.clone();
        let gone: std::collections::HashSet<(u32, u32)> = [(10.5f32.to_bits(), 20.25f32.to_bits())].into();
        let none = |_: usize| false;
        assert!(crate::viewer::hide_reclaimed_records(&all, &mut live, &gone, none));
        assert_eq!(live[0].lod[0], DEAD_BATCH);
        assert_eq!(live[1].inst.row0[3], 30.0);
        assert_ne!(live[1].lod[0], DEAD_BATCH);
        // Same set again: nothing to re-upload.
        assert!(!crate::viewer::hide_reclaimed_records(&all, &mut live, &gone, none));
        // A seek back to before the reclaim shows the prop again.
        assert!(crate::viewer::hide_reclaimed_records(&all, &mut live, &Default::default(), none));
        assert_eq!(live[0].lod, all[0].lod);

        // Phase 153 felled tree in slot 1 (hidden by `set_felled`): a reclaim pass leaves it
        // hidden, and once reclaimed it stays a dead slot when its felled pose ends.
        live[1].lod[0] = DEAD_BATCH;
        let felled = |i: usize| i == 1;
        assert!(!crate::viewer::hide_reclaimed_records(&all, &mut live, &Default::default(), felled));
        assert_eq!(live[1].lod[0], DEAD_BATCH);
        let gone1: std::collections::HashSet<(u32, u32)> = [(30.0f32.to_bits(), 40.0f32.to_bits())].into();
        assert_eq!(crate::viewer::restored_lod(all[1].lod, &all[1].inst, &gone1)[0], DEAD_BATCH);
        assert_eq!(crate::viewer::restored_lod(all[1].lod, &all[1].inst, &gone), all[1].lod);
    }

    use super::*;
    use crate::scmap::{ScMap, WaterInfo};
    use crate::skirmish::UnitOrder;
    use crate::skirmish::tests::test_world;

    /// Owner playtest: the site grid starts at the footprint's own edges (whole cells, never
    /// half ones), whatever fraction of a metre the site stands on, and its alpha is real
    /// opacity (the vertices are meant for the alpha-blended overlay mesh).
    #[test]
    fn site_grid_starts_at_footprint_edges_and_is_faint() {
        let scmap = test_scmap();
        let rect = crate::skirmish::RectBox { x0: 20_300, z0: 31_700, x1: 23_300, z1: 34_700 };
        let (mut v, mut i) = (Vec::new(), Vec::new());
        append_site_grids(&mut v, &mut i, &scmap, &[rect], None, 1.0);
        assert!(!v.is_empty());
        let (ox, oz) = (20.3f32, 31.7f32);
        // Every grid line lies on a whole number of metres from the footprint's corner.
        for p in v.iter().filter(|p| p.color[3] < 0.2) {
            let (dx, dz) = (p.position[0] - ox, p.position[2] - oz);
            // A beam's corners are offset sideways by its half width in one axis only.
            let ok = |d: f32| (d - d.round()).abs() < 0.06;
            assert!(ok(dx) || ok(dz), "vertex {:?} is off the footprint grid", p.position);
        }
        assert!(v.iter().filter(|p| p.color[3] < 0.2).all(|p| p.color[3] <= 0.12), "grid lines stay faint");
        assert!(v.iter().all(|p| p.color[3] <= 0.35), "outline stays below a solid line");
    }

    /// The grid and the construction cage go to the alpha-blended overlay mesh, not the plain
    /// overlay segments (whose pipeline reads vertex alpha as specular strength).
    #[test]
    fn dyn_segments_keep_the_soft_overlay_apart() {
        let mut d = DynSegments::default();
        d.segs.push((vec![], vec![]));
        assert!(d.soft.0.is_empty() && d.soft.1.is_empty());
        let (mut v, mut i) = (Vec::new(), Vec::new());
        crate::construction_frame::append_site(
            &mut v,
            &mut i,
            &crate::construction_frame::SiteFrame {
                center: [4.0, 1.0, 4.0],
                half: [1.5, 1.5],
                height: 3.0,
                progress: 0.4,
                family: None,
            },
            1.0,
            0.0,
        );
        d.soft = (v, i);
        let (flat_v, _) = d.flatten();
        assert!(flat_v.is_empty(), "flatten() (the plain overlay) never carries the soft mesh");
    }

    fn test_scmap() -> ScMap {
        ScMap {
            version_major: 2,
            version_minor: 60,
            map_width: 256.0,
            map_height: 256.0,
            preview_dds: vec![],
            heightmap_width: 16,
            heightmap_height: 16,
            height_scale: 0.01,
            heightmap: vec![2000; 17 * 17],
            terrain_shader: String::new(),
            background_path: String::new(),
            sky_cubemap_path: String::new(),
            cubemaps: vec![],
            lighting: crate::scmap::ScMapLighting::default(),
            water: WaterInfo { has_water: true, elevation: 10.0, elevation_deep: 8.0, elevation_abyss: 2.0 },
            unknown1: 0,
            unknown2: 0,
            unknown3: 0,
            unknown4: 0,
            post_heightmap_byte: 0,
            shader_raw: Vec::new(),
            background_raw: Vec::new(),
            sky_raw: Vec::new(),
            cubemaps_raw: Vec::new(),
            tail_bytes: Vec::new(),
            terrain_textures: None,
        }
    }

    #[test]
    fn selection_and_box_prefer_mobiles_over_structures() {
        let mut w = test_world(101);
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Build { builder: acu, unit_type: "RF".into(), x: 64 * SCALE, y: 50 * SCALE, queue: false });
        w.run(350);
        let fac = w.units().find(|u| u.army == 0 && u.role == Role::Factory).unwrap().id;
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 });
        w.run(250);

        let mut sess = PlaySession::new(w, 0, false, 1);
        assert_eq!(sess.selected, vec![acu]);

        sess.select_factories();
        assert_eq!(sess.selected, vec![fac]);

        sess.select_box((0, 0), (200 * SCALE, 200 * SCALE), false);
        assert!(sess.selected.contains(&acu));
        assert!(!sess.selected.contains(&fac));

        sess.select_army();
        assert!(!sess.selected.contains(&acu));
        assert!(!sess.selected.is_empty());
    }

    #[test]
    fn right_click_orders_move_attack_rally_and_stop() {
        let w = test_world(102);
        let acu0 = w.commander_of(0).unwrap().id;
        let acu1 = w.commander_of(1).unwrap().id;
        let p1 = w.unit(acu1).map(|u| (u.pos.x, u.pos.y)).unwrap();

        let mut sess = PlaySession::new(w, 0, false, 1);
        sess.issue_right_click((80 * SCALE, 80 * SCALE), false, 3 * SCALE);
        sess.step_sim();
        assert!(!sess.world.unit(acu0).unwrap().orders.is_empty());

        sess.issue_right_click(p1, false, 3 * SCALE);
        sess.step_sim();
        assert_eq!(sess.world.unit(acu0).unwrap().orders.front(), Some(&UnitOrder::Attack(acu1)));

        sess.trigger_stop();
        sess.step_sim();
        assert!(sess.world.unit(acu0).unwrap().orders.is_empty());
    }

    #[test]
    fn build_mode_extractor_snaps_and_queues_and_builds_render_frame() {
        let w = test_world(103);
        let scmap = test_scmap();
        let cache = UnitMeshCache::load(None, w.catalog());
        let mut sess = PlaySession::new(w, 0, false, 1);

        sess.trigger_build_mode(Role::Extractor);
        assert!(sess.issue_left_click_action((41 * SCALE, 39 * SCALE), true, 3 * SCALE));
        assert!(sess.build_mode.is_some());
        sess.trigger_build_mode(Role::Factory);
        assert!(sess.issue_left_click_action((72 * SCALE, 52 * SCALE), true, 3 * SCALE));
        sess.build_mode = None;

        for _ in 0..400 {
            sess.step_sim();
        }
        assert!(sess.world.units().any(|u| u.army == 0 && u.role == Role::Extractor));
        assert!(sess.world.units().any(|u| u.army == 0 && u.role == Role::Factory));

        sess.select_factories();
        sess.issue_right_click((120 * SCALE, 120 * SCALE), false, 3 * SCALE);
        sess.trigger_produce(0, 1);
        sess.step_sim();

        let cam = initial_army_camera(&sess.world, &scmap, 0, 1.6);
        let (batches, dyn_mesh) = build_skirmish_render_frame(&sess, &scmap, &cache, &cam);
        let (v, i) = dyn_mesh.flatten();
        assert!(!batches.is_empty());
        assert!(!v.is_empty() && !i.is_empty());
        assert!(v.iter().all(|vx| vx.position.iter().all(|c| c.is_finite())));
        assert!(i.iter().all(|&ix| (ix as usize) < v.len()));
    }

    #[test]
    fn build_ghost_box_follows_cursor_every_frame_and_marks_blocked_cells() {
        let mex_pos = (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let mut cat = crate::skirmish::tests::test_catalog();
        let mut ms = cat.get("RP").unwrap().clone();
        ms.id = "RMS".into();
        ms.role = Role::MassStorage;
        ms.energy_per_tick = 0;
        ms.storage_mass = 500 * SCALE;
        ms.ext.adjacency = Some("T1MassStorageAdjacencyBuffs".into());
        cat.types.insert("RMS".into(), ms);
        cat.factions[0].mass_storage = "RMS".into();
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![mex_pos],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (94 * SCALE, 100 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (220 * SCALE, 220 * SCALE), team: 1 },
            ],
            104,
        )
        .unwrap();
        w.spawn_unit(0, "RM", mex_pos).unwrap();
        // A radar exchanges no adjacency bonus with a mass storage (no Phase 145 flush snap).
        w.spawn_unit(0, "RRAD", (100 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2)).unwrap();
        w.step();

        let scmap = test_scmap();
        let mut sess = PlaySession::new(w, 0, false, 1);
        let ghost = |sess: &PlaySession| {
            let (mut v, mut i) = (Vec::new(), Vec::new());
            append_build_placement_ghost(sess, &scmap, &mut v, &mut i, 1.0);
            assert!(i.iter().all(|&ix| (ix as usize) < v.len()));
            v
        };

        // No build mode / no cursor → no ghost.
        sess.hover_world = Some([110.0, 20.0, 110.0]);
        assert!(ghost(&sess).is_empty());

        // 2×2 Mass Storage: the box snaps to the 1 m grid under each cursor position.
        sess.build_mode = Some("RMS".into());
        for (raw_x, raw_z, exp_x, exp_z) in [
            (110.2f32, 110.8f32, 110.5f32, 110.5f32),
            (114.9, 112.1, 114.5, 112.5),
            (102.6, 100.4, 102.5, 100.5), // flush east of the mex
        ] {
            sess.hover_world = Some([raw_x, 20.0, raw_z]);
            let g = ghost(&sess);
            assert!(!g.is_empty(), "ghost emitted for ({raw_x}, {raw_z})");
            let (mut x0, mut x1, mut z0, mut z1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
            for vx in &g {
                x0 = x0.min(vx.position[0]);
                x1 = x1.max(vx.position[0]);
                z0 = z0.min(vx.position[2]);
                z1 = z1.max(vx.position[2]);
            }
            let (cx, cz) = (0.5 * (x0 + x1), 0.5 * (z0 + z1));
            assert!(
                (cx - exp_x).abs() < 0.2 && (cz - exp_z).abs() < 0.2,
                "ghost snapped to ({cx:.2}, {cz:.2}), expected ({exp_x}, {exp_z})"
            );
            assert!((x1 - x0 - 2.0).abs() < 0.5 && (z1 - z0 - 2.0).abs() < 0.5, "2×2 box, not a ring");
            assert!(g.iter().all(|vx| vx.color[1] > vx.color[0]), "open / flush site is all green");
        }

        // Phase 145: half-overlapping the mex (a bonus partner) pushes the ghost out flush, green.
        sess.hover_world = Some([101.6, 20.0, 100.5]);
        let flush = ghost(&sess);
        let cx = flush.iter().map(|vx| vx.position[0]).fold(f32::MIN, f32::max);
        assert!((cx - 103.5).abs() < 0.3, "pushed flush east of the mex (box 101.5..103.5), max x {cx}");
        assert!(flush.iter().all(|vx| vx.color[1] > vx.color[0]), "flush site is all green");

        // Half-overlapping the radar (no bonus with storage): the overlapping column is red,
        // the other green.
        sess.hover_world = Some([101.6, 20.0, 120.5]);
        let part = ghost(&sess);
        assert!(part.iter().any(|vx| vx.color[0] > 0.8 && vx.color[1] < 0.4), "red cells");
        assert!(part.iter().any(|vx| vx.color[1] > 0.8 && vx.color[0] < 0.4), "green cells");

        // Hovering the mex itself previews its 4 free neighbour slots.
        sess.hover_world = Some([100.5, 20.0, 100.5]);
        let ring = ghost(&sess);
        assert!(ring.len() > part.len() * 3, "4 ring slot boxes ({} vs single {})", ring.len(), part.len());
    }

    /// SEB-12: template placement draws one ghost box per site under the cursor.
    #[test]
    fn template_ghost_draws_one_box_per_site_under_the_cursor() {
        let mut cat = crate::skirmish::tests::test_catalog();
        for id in ["UEB0101", "URB0101"] {
            let mut t = cat.get("RF").unwrap().clone();
            t.id = id.into();
            t.name = id.into();
            cat.types.insert(id.into(), t);
        }
        let w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (60 * SCALE, 60 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (220 * SCALE, 220 * SCALE), team: 1 },
            ],
            106,
        )
        .unwrap();
        let scmap = test_scmap();
        let mut sess = PlaySession::new(w, 1, false, 1);
        sess.ui.templates = Some(vec![crate::templates::BuildTemplate {
            name: "T".into(),
            items: vec![("UEB0101".into(), 0, 0), ("RF".into(), 20 * SCALE, 0)],
        }]);
        sess.ui.template_mode = Some(0);
        let ghost = |sess: &PlaySession| {
            let (mut v, mut i) = (Vec::new(), Vec::new());
            append_build_placement_ghost(sess, &scmap, &mut v, &mut i, 1.0);
            assert!(i.iter().all(|&ix| (ix as usize) < v.len()));
            v
        };
        // No cursor → no ghost.
        assert!(ghost(&sess).is_empty());
        // Cursor down: two boxes 20 m apart, one per site.
        sess.hover_world = Some([200.0, 20.0, 200.0]);
        let g = ghost(&sess);
        assert!(!g.is_empty(), "template ghost emitted");
        let (mut x0, mut x1, mut z0, mut z1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for vx in &g {
            x0 = x0.min(vx.position[0]);
            x1 = x1.max(vx.position[0]);
            z0 = z0.min(vx.position[2]);
            z1 = z1.max(vx.position[2]);
        }
        assert!(x1 - x0 > 15.0, "ghost spans both sites (x {x0:.1}..{x1:.1})");
        assert!(z1 - z0 < 9.0, "sites sit side by side (z {z0:.1}..{z1:.1})");
        // Leaving template mode clears the ghost.
        sess.ui.template_mode = None;
        assert!(ghost(&sess).is_empty());
    }

    #[test]
    fn persistent_build_ghost_draws_the_structure_box_outline() {
        let w = Skirmish::new(
            crate::skirmish::tests::test_catalog(),
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (60 * SCALE, 60 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (220 * SCALE, 220 * SCALE), team: 1 },
            ],
            105,
        )
        .unwrap();
        let acu = w.commander_of(0).unwrap().id;
        let site = (90 * SCALE, 70 * SCALE);
        let half = w.catalog().get("RP").unwrap().box_half();
        let scmap = test_scmap();
        let mut sess = PlaySession::new(w, 0, false, 1);
        let cmd = Command::Build { builder: acu, unit_type: "RP".into(), x: site.0, y: site.1, queue: false };
        // Recorded "in the future" so the click marker is not animating: only the ghost draws.
        sess.pending.record_command(&sess.world, 0, &cmd, 1.0e6);
        assert_eq!(sess.pending.persistent_build_ghosts(&sess.world, 0).len(), 1);

        let (mut v, mut i) = (Vec::new(), Vec::new());
        crate::pending_orders::append_pending_overlays(&sess, &scmap, &mut v, &mut i, 1.0);
        assert!(!v.is_empty() && i.iter().all(|&ix| (ix as usize) < v.len()));
        let s = SCALE as f32;
        let (x0, x1) = ((site.0 - half.0) as f32 / s, (site.0 + half.0) as f32 / s);
        let (z0, z1) = ((site.1 - half.1) as f32 / s, (site.1 + half.1) as f32 / s);
        // A box outline reaches all four corners of the structure box (a ring would not).
        for (cx, cz) in [(x0, z0), (x0, z1), (x1, z0), (x1, z1)] {
            assert!(
                v.iter().any(|p| (p.position[0] - cx).abs() < 0.16 && (p.position[2] - cz).abs() < 0.16),
                "no outline vertex at box corner ({cx}, {cz})"
            );
        }
        // ...and never leaves it. The builder link only runs west (toward the ACU), so the
        // east half must stay inside the box plus the line width.
        let cx = site.0 as f32 / s;
        for p in v.iter().filter(|p| p.position[0] > cx) {
            assert!(
                p.position[0] <= x1 + 0.3 && p.position[2] >= z0 - 0.3 && p.position[2] <= z1 + 0.3,
                "vertex ({}, {}) outside the {x0}..{x1} x {z0}..{z1} box",
                p.position[0],
                p.position[2]
            );
        }
    }

    fn sloped_scmap() -> ScMap {
        let mut hm = vec![2000u16; 17 * 17];
        for z in 0..17usize {
            for x in 0..17usize {
                hm[z * 17 + x] = 1500 + (x as u16) * 200;
            }
        }
        ScMap { heightmap: hm, ..test_scmap() }
    }

    fn unit_instance_for(session: &PlaySession, batches: &UnitDrawList, id: UnitId) -> GpuUnitInstance {
        let idx = session.world.units().position(|u| u.id == id).unwrap_or_else(|| panic!("unit {id} not alive"));
        batches.records[idx].inst
    }

    #[test]
    fn smooth_movement_60fps_and_144fps_uniform_displacement() {
        let scmap = sloped_scmap();
        for fps in [60u32, 144u32] {
            let mut w = Skirmish::new(
                crate::skirmish::tests::test_catalog(),
                crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
                (256 * SCALE, 256 * SCALE),
                vec![],
                &[
                    crate::skirmish::ArmySetup {
                        name: "A".into(),
                        faction: 0,
                        start: (20 * SCALE, 20 * SCALE),
                        team: 0,
                    },
                    crate::skirmish::ArmySetup {
                        name: "B".into(),
                        faction: 1,
                        start: (230 * SCALE, 230 * SCALE),
                        team: 1,
                    },
                ],
                77,
            )
            .unwrap();
            let tank = w.spawn_unit(0, "RT", (40 * SCALE, 128 * SCALE)).unwrap();
            w.issue(0, Command::Move { units: vec![tank], x: 220 * SCALE, y: 128 * SCALE, queue: false });
            let mut sess = PlaySession::new(w, 0, false, 1);
            let meshes = UnitMeshCache::load(None, sess.world.catalog());
            let mut cam = OrbitCamera::for_map(256.0, 256.0, 25.0, 16.0 / 9.0);
            cam.target = [110.0, 25.0, 128.0];
            cam.distance = 120.0;

            // Warm up to steady cruise speed so per-tick sim speed is constant (Phase 151: the
            // tank first turns from its spawn facing to the east at its turn rate).
            for _ in 0..30 {
                sess.interp.borrow_mut().capture_before_step(&sess.world);
                sess.world.step();
                let _ = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
            }
            let u0 = sess.world.unit(tank).unwrap();
            assert_eq!(u0.cur_speed, u0.speed, "tank should be at cruise speed");

            let dt = 1.0 / fps as f64;
            let frames = (fps * 3) as usize;
            let mut clock = crate::interp::SimClock::new();
            let mut rendered_xs = Vec::with_capacity(frames);
            let mut raw_xs = Vec::with_capacity(frames);
            let mut anim_times = Vec::with_capacity(frames);
            let mut max_terrain_err = 0.0f32;

            for _ in 0..frames {
                clock.advance(dt, 1, true, sess.world.tick(), |_, is_last| {
                    if is_last {
                        sess.interp.borrow_mut().capture_before_step(&sess.world);
                    }
                    sess.world.step();
                    sess.world.tick()
                });
                sess.interp.borrow_mut().set_alpha(clock.alpha());
                let (batches, _) = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
                let inst = unit_instance_for(&sess, &batches, tank);
                let (wx, wy, wz) = (inst.row0[3], inst.row1[3], inst.row2[3]);
                let expected_y = sample_terrain_y(&scmap, wx, wz);
                max_terrain_err = max_terrain_err.max((wy - expected_y).abs());
                rendered_xs.push(wx);
                raw_xs.push(sess.world.unit(tank).unwrap().pos.x as f32 / SCALE as f32);
                anim_times.push(meshes.living.frame_time());
            }

            let stats = |xs: &[f32]| {
                let dxs: Vec<f32> = xs.windows(2).map(|p| p[1] - p[0]).collect();
                let n = dxs.len() as f32;
                let mean = dxs.iter().sum::<f32>() / n;
                let var = dxs.iter().map(|&d| (d - mean) * (d - mean)).sum::<f32>() / n;
                let cv = var.sqrt() / mean.max(1e-6);
                let max_d = dxs.iter().copied().fold(0.0f32, f32::max);
                let zero_pct = dxs.iter().filter(|&&d| d.abs() < 1e-5).count() as f32 * 100.0 / n;
                (mean, cv, max_d / mean.max(1e-6), zero_pct)
            };

            let (r_mean, r_cv, r_max_ratio, r_zero_pct) = stats(&rendered_xs);
            let (_b_mean, b_cv, b_max_ratio, b_zero_pct) = stats(&raw_xs);
            println!(
                "smoothness @{fps}fps (3s, {frames} frames): BEFORE zero_frames={b_zero_pct:.1}% max/mean={b_max_ratio:.2}x cv={b_cv:.3} | AFTER zero_frames={r_zero_pct:.1}% max/mean={r_max_ratio:.2}x cv={r_cv:.4} mean_dx={r_mean:.4}m terrain_err={max_terrain_err:.6}m"
            );
            assert_eq!(r_zero_pct, 0.0, "@{fps}fps: every frame must move smoothly");
            assert!(r_cv < 0.02, "@{fps}fps: expected CV < 0.02, got {r_cv:.4}");
            assert!(r_max_ratio < 1.05, "@{fps}fps: expected max/mean < 1.05, got {r_max_ratio:.3}");
            assert!(max_terrain_err < 1e-4, "@{fps}fps: unit floated/sank on slope by {max_terrain_err}m");
            assert!(b_zero_pct > 80.0, "@{fps}fps: raw baseline must show 10 Hz stepping");

            // Animation clock advances uniformly each frame and freezes cleanly when paused.
            let t_dts: Vec<f32> = anim_times.windows(2).map(|p| p[1] - p[0]).collect();
            for &tdt in &t_dts {
                assert!((tdt - dt as f32).abs() < 1e-3, "@{fps}fps: anim clock dt={tdt} vs {dt}");
            }
            let paused_t = meshes.living.frame_time();
            clock.advance(dt, 1, false, sess.world.tick(), |t, _| t + 1);
            sess.interp.borrow_mut().set_alpha(clock.alpha());
            let _ = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
            assert_eq!(meshes.living.frame_time(), paused_t, "animation clock must freeze when paused");
        }
    }

    #[test]
    fn attached_elements_stay_locked_on_moving_unit_mid_tick() {
        let scmap = sloped_scmap();
        let mut cat = crate::skirmish::tests::test_catalog();
        if let Some(rt) = cat.types.get_mut("RT") {
            rt.shield_max_hp = 500;
            rt.shield_radius = 6 * SCALE;
            rt.vision_radius = 18 * SCALE;
        }
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            88,
        )
        .unwrap();
        let tank = w.spawn_unit(0, "RT", (50 * SCALE, 120 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![tank], x: 210 * SCALE, y: 120 * SCALE, queue: false });
        let mut sess = PlaySession::new(w, 0, false, 1);
        sess.selected = vec![tank];
        let meshes = UnitMeshCache::load(None, sess.world.catalog());
        let mut cam = OrbitCamera::for_map(256.0, 256.0, 25.0, 16.0 / 9.0);
        cam.target = [70.0, 25.0, 120.0];
        cam.distance = 80.0;

        let mut prev_sim_x = 0.0f32;
        // Phase 151: the tank first turns from its spawn facing, then accelerates.
        for _ in 0..30 {
            prev_sim_x = sess.world.unit(tank).unwrap().pos.x as f32 / SCALE as f32;
            sess.interp.borrow_mut().capture_before_step(&sess.world);
            sess.world.step();
            let _ = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
        }
        let curr_sim_x = sess.world.unit(tank).unwrap().pos.x as f32 / SCALE as f32;
        assert!(curr_sim_x - prev_sim_x > 0.25, "tank must move significantly per tick");
        let mid_x = 0.5 * (prev_sim_x + curr_sim_x);
        let z_expected = 120.0f32;

        // Render exact mid-tick (alpha = 0.5).
        sess.interp.borrow_mut().set_alpha(0.5);
        let (batches, dyn_mesh) = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);

        // 1. Unit mesh instance sits at exact interpolated midpoint + sloped terrain height.
        let inst = unit_instance_for(&sess, &batches, tank);
        let expected_y = sample_terrain_y(&scmap, mid_x, z_expected);
        assert!((inst.row0[3] - mid_x).abs() < 1e-3, "mesh x={} vs mid={mid_x}", inst.row0[3]);
        assert!((inst.row1[3] - expected_y).abs() < 1e-3, "mesh y={} vs slope={expected_y}", inst.row1[3]);
        assert!((inst.row2[3] - z_expected).abs() < 1e-3, "mesh z={}", inst.row2[3]);

        // 2. Shield dome sits at exact interpolated midpoint.
        let shields = meshes.living.debug_shield_centers();
        assert!(
            shields.iter().any(|s| (s[0] - mid_x).abs() < 1e-3 && (s[2] - z_expected).abs() < 1e-3),
            "shield center must match interpolated unit midpoint {mid_x}, got {shields:?}"
        );

        // 3. Selection ring & health bar vertices (in unit dyn_mesh segments) center on mid_x.
        //    Selection ring is bright green (color[1] > 0.9, color[0] < 0.4) at y ≈ expected_y + 0.18.
        let unit_verts: Vec<&GpuVertex> = dyn_mesh
            .segs
            .iter()
            .skip(1)
            .take(dyn_mesh.segs.len().saturating_sub(2))
            .flat_map(|(v, _)| v.iter())
            .collect();
        let sel_xs: Vec<f32> = unit_verts
            .iter()
            .filter(|v| v.color[1] > 0.9 && v.color[0] < 0.4 && (v.position[1] - (expected_y + 0.18)).abs() < 0.05)
            .map(|v| v.position[0])
            .collect();
        assert!(!sel_xs.is_empty(), "selection ring vertices must exist");
        let sel_cx = 0.5
            * (sel_xs.iter().copied().fold(f32::INFINITY, f32::min)
                + sel_xs.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        assert!((sel_cx - mid_x).abs() < 1e-2, "selection ring center {sel_cx} drifted from {mid_x}");

        // Phase 149: the bar sits at the unit's base (+0.22 m), not floating
        // a radius above it as the pre-149 code (and this filter) assumed.
        let hp_xs: Vec<f32> = unit_verts
            .iter()
            .filter(|v| {
                v.position[1] > expected_y + 0.20
                    && v.position[1] < expected_y + 1.2
                    && (v.position[2] - z_expected).abs() < 1.0
            })
            .map(|v| v.position[0])
            .collect();
        assert!(!hp_xs.is_empty(), "health bar vertices must exist");
        let hp_cx = 0.5
            * (hp_xs.iter().copied().fold(f32::INFINITY, f32::min)
                + hp_xs.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        assert!((hp_cx - mid_x).abs() < 1e-2, "health bar center {hp_cx} drifted from {mid_x}");

        // 4. Range/vision/shield rings (`controls::append_ui_overlays`) center on mid_x.
        let (mut rv, mut ri) = (Vec::new(), Vec::new());
        let view = crate::adjacency_view::LinkView { px_m: 0.1, fade: 1.0 };
        let mut links =
            crate::adjacency_view::LinkDraw::new(view, [0.0, 100.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
        crate::controls::append_ui_overlays(&sess, &scmap, &mut rv, &mut ri, 1.0, &mut links);
        let range_xs: Vec<f32> =
            rv.iter().filter(|v| v.color[0] > 0.9 && v.color[1] < 0.4).map(|v| v.position[0]).collect();
        assert!(!range_xs.is_empty(), "weapon range ring must exist");
        let range_cx = 0.5
            * (range_xs.iter().copied().fold(f32::INFINITY, f32::min)
                + range_xs.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        assert!((range_cx - mid_x).abs() < 1e-2, "range ring center {range_cx} drifted from {mid_x}");

        // 5. Order line (`pending_orders::append_pending_overlays`) starts at mid_x (not raw curr_sim_x).
        let (mut pv, mut pi) = (Vec::new(), Vec::new());
        crate::pending_orders::append_pending_overlays(&sess, &scmap, &mut pv, &mut pi, 1.0);
        let min_ox = pv.iter().map(|v| v.position[0]).fold(f32::INFINITY, f32::min);
        assert!((min_ox - mid_x).abs() < 0.05, "order line start {min_ox} must match mid_x {mid_x} (raw={curr_sim_x})");

        // 6. Phase 141: the strategic icon (procedural without an install) is anchored at the
        // exact interpolated midpoint too.
        let mut far_cam = cam.clone();
        far_cam.distance = 620.0;
        let _ = build_skirmish_render_frame(&sess, &scmap, &meshes, &far_cam);
        let icons = meshes.living.queued_icons();
        let near_tank: Vec<f32> = icons
            .iter()
            .filter(|(p, ..)| (p[0] - mid_x).abs() < 8.0 && (p[2] - z_expected).abs() < 8.0)
            .map(|(p, ..)| p[0])
            .collect();
        assert!(!near_tank.is_empty(), "strategic icon must exist");
        let icon_cx = near_tank[0];
        assert!((icon_cx - mid_x).abs() < 1e-2, "strategic icon center {icon_cx} drifted from {mid_x}");
    }

    /// Fog of war: a scouted enemy structure keeps its strategic icon and minimap dot after the
    /// scout is gone, and still does when the structure dies out of sight; mobile units never.
    #[test]
    fn remembered_enemy_structure_stays_on_screen_and_minimap_after_vision_is_lost() {
        let scmap = test_scmap();
        let mut w = crate::skirmish::tests::test_world(11);
        let fac = w.spawn_unit(1, "BF", (120 * SCALE, 120 * SCALE)).unwrap();
        let tank = w.spawn_unit(1, "BT", (122 * SCALE, 120 * SCALE)).unwrap();
        let scout = w.spawn_unit(0, "RT", (110 * SCALE, 120 * SCALE)).unwrap();
        let mut sess = PlaySession::new(w, 0, true, 1);
        sess.fog_of_war = true;
        let meshes = UnitMeshCache::load(None, sess.world.catalog());
        let mut cam = OrbitCamera::for_map(256.0, 256.0, 25.0, 16.0 / 9.0);
        cam.target = [120.0, 25.0, 120.0];
        cam.distance = 400.0;
        let n_icons_at = |sess: &PlaySession, x: f32| {
            let _ = build_skirmish_render_frame(sess, &scmap, &meshes, &cam);
            meshes.living.queued_icons().iter().filter(|(p, ..)| (p[0] - x).abs() < 1.0).count()
        };
        let dots = |sess: &PlaySession| {
            let (mut v, mut i) = (Vec::new(), Vec::new());
            crate::hud::build_minimap_units(
                sess,
                [0.0, 0.0, 200.0, 200.0],
                (256.0, 256.0),
                1.0,
                &mut v,
                &mut i,
                1920.0,
                1080.0,
            );
            v.len()
        };
        assert_eq!(n_icons_at(&sess, 120.0), 1, "in view: the live icon");
        assert_eq!(n_icons_at(&sess, 122.0), 1, "in view: the tank icon");
        let dots_live = dots(&sess);
        sess.world.script_destroy_unit(scout);
        assert_eq!(n_icons_at(&sess, 120.0), 1, "out of sight: the remembered icon");
        assert_eq!(n_icons_at(&sess, 122.0), 0, "mobile units are not remembered");
        assert!(sess.fog_memory.borrow().ghosts().any(|g| g.id == fac));
        assert!(dots(&sess) < dots_live && dots(&sess) >= 5, "memory dot stays on the minimap, the tank's goes");
        sess.world.script_destroy_unit(fac);
        sess.world.script_destroy_unit(tank);
        assert_eq!(n_icons_at(&sess, 120.0), 1, "died unseen: the display does not change");
        // Fog off: nothing remembered, nothing extra.
        sess.fog_of_war = false;
        let _ = n_icons_at(&sess, 120.0);
        assert!(sess.fog_memory.borrow().is_empty());
    }

    /// Phase 140 on top of Phase 141: in a mirror match (both armies one faction, the case that
    /// showed one colour twice) the strategic icons, the minimap dots and the score / observer
    /// rows all use the per-army colours of `army_palette`, and those differ.
    #[test]
    fn mirror_match_icons_minimap_and_scoreboard_use_distinct_army_colours() {
        let scmap = test_scmap();
        let mut cat = crate::skirmish::tests::test_catalog();
        cat.factions[0].key = "uef".into();
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 0, start: (220 * SCALE, 220 * SCALE), team: 1 },
            ],
            7,
        )
        .unwrap();
        let a = w.spawn_unit(0, "RT", (100 * SCALE, 100 * SCALE)).unwrap();
        let b = w.spawn_unit(1, "RT", (140 * SCALE, 100 * SCALE)).unwrap();
        let mut sess = PlaySession::new(w, 0, true, 1);
        sess.fog_of_war = false;
        let pal = army_palette(&sess.world);
        let d = crate::colorblind::distance(pal[0], pal[1], crate::colorblind::Cvd::Normal);
        assert!(d >= crate::readability::MIN_ARMY_DE, "mirror match armies only dE00 {d:.1} apart");

        // Strategic icons (Phase 141, procedural without an install), zoomed out.
        let meshes = UnitMeshCache::load(None, sess.world.catalog());
        let mut cam = OrbitCamera::for_map(256.0, 256.0, 25.0, 16.0 / 9.0);
        cam.target = [120.0, 25.0, 100.0];
        cam.distance = 400.0;
        let _ = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
        let icons = meshes.living.queued_icons();
        let icon_rgb = |id: UnitId| {
            let u = sess.world.unit(id).unwrap();
            let x = u.pos.x as f32 / SCALE as f32;
            icons.iter().find(|(p, ..)| (p[0] - x).abs() < 1.0).map(|(_, _, c, _)| [c[0], c[1], c[2]]).expect("icon")
        };
        assert_eq!(icon_rgb(a), pal[0]);
        assert_eq!(icon_rgb(b), pal[1]);

        // Minimap dots.
        let (mut v, mut i) = (Vec::new(), Vec::new());
        crate::hud::build_minimap_units(
            &sess,
            [0.0, 0.0, 200.0, 200.0],
            (256.0, 256.0),
            1.0,
            &mut v,
            &mut i,
            1920.0,
            1080.0,
        );
        for c in [pal[0], pal[1]] {
            assert!(v.iter().any(|x| x.color == [c[0], c[1], c[2], 1.0]), "minimap dot in {c:?}");
        }

        // Score / observer rows.
        let rows = crate::hud::observer_rows(&sess.world);
        assert_eq!((rows[0].rgb, rows[1].rgb), (pal[0], pal[1]));
        assert_eq!(army_rgb(&sess.world, 0), pal[0]);
        assert_eq!(army_rgb(&sess.world, 1), pal[1]);
    }

    #[test]
    fn heading_blends_smoothly_without_order_snap_and_holds_on_arrival() {
        let scmap = test_scmap();
        let mut w = Skirmish::new(
            crate::skirmish::tests::test_catalog(),
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            91,
        )
        .unwrap();
        let tank = w.spawn_unit(0, "RT", (60 * SCALE, 120 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![tank], x: 75 * SCALE, y: 120 * SCALE, queue: false });
        let mut sess = PlaySession::new(w, 0, false, 1);
        let meshes = UnitMeshCache::load(None, sess.world.catalog());
        let cam = OrbitCamera::for_map(256.0, 256.0, 20.0, 16.0 / 9.0);

        // Drive east until arriving at (75, 120).
        for _ in 0..80 {
            sess.interp.borrow_mut().capture_before_step(&sess.world);
            sess.world.step();
            let _ = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
            if sess.world.unit(tank).unwrap().orders.is_empty() {
                break;
            }
        }
        assert!(sess.world.unit(tank).unwrap().orders.is_empty(), "tank should have arrived");
        let (batches, _) = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
        let inst = unit_instance_for(&sess, &batches, tank);
        let yaw_arrived = inst.row0[2].atan2(inst.row2[2]);
        assert!(
            (yaw_arrived - std::f32::consts::FRAC_PI_2).abs() < 0.15,
            "tank must hold east arrival heading (+pi/2), not snap to 0; got {yaw_arrived}"
        );

        // Now issue a sharp 180-degree reversal west; on the next tick, yaw must turn smoothly
        // via sim heading (NOT immediately snap to -pi/2).
        sess.world.issue(0, Command::Move { units: vec![tank], x: 30 * SCALE, y: 120 * SCALE, queue: false });
        sess.interp.borrow_mut().capture_before_step(&sess.world);
        sess.world.step();
        sess.interp.borrow_mut().set_alpha(0.5);
        let (batches2, _) = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
        let yaw_mid =
            unit_instance_for(&sess, &batches2, tank).row0[2].atan2(unit_instance_for(&sess, &batches2, tank).row2[2]);
        let delta_from_east = crate::interp::shortest_angle_delta(yaw_arrived, yaw_mid).abs();
        assert!(
            delta_from_east > 0.01 && delta_from_east < 1.0,
            "tank should pivot gradually rather than snapping 180 deg to the order; delta={delta_from_east}"
        );
    }

    #[test]
    fn projectile_and_transport_cargo_interpolate_smoothly_mid_tick() {
        let scmap = test_scmap();
        let mut cat = crate::skirmish::tests::test_catalog();
        // Give RT a slow artillery-like projectile so it stays airborne for multiple ticks.
        if let Some(rt) = cat.types.get_mut("RT") {
            for w in &mut rt.weapons {
                w.muzzle_velocity = 10 * SCALE;
                w.range = 60 * SCALE;
                w.beam = false;
            }
        }
        // Add a simple air transport to the synthetic catalog.
        let mut tr_type = cat.types.get("RT").unwrap().clone();
        tr_type.id = "TR".into();
        tr_type.domain = crate::flowfield::NavDomain::Air;
        tr_type.elevation = 12 * SCALE;
        tr_type.speed_per_tick = 2 * SCALE;
        tr_type.ext.transport = Some(crate::skirmish::TransportSpec {
            small: 4,
            medium: 2,
            large: 1,
            class2_size: 2,
            class3_size: 4,
            carries_commander: false,
        });
        cat.types.insert("TR".into(), tr_type);

        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            99,
        )
        .unwrap();
        let shooter = w.spawn_unit(0, "RT", (60 * SCALE, 120 * SCALE)).unwrap();
        let target = w.spawn_unit(1, "RT", (100 * SCALE, 120 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![shooter], target, queue: false });

        let tr = w.spawn_unit(0, "TR", (60 * SCALE, 180 * SCALE)).unwrap();
        let pax = w.spawn_unit(0, "RT", (60 * SCALE, 180 * SCALE)).unwrap();
        w.issue(0, Command::Load { units: vec![pax], transport: tr, queue: false });

        let mut sess = PlaySession::new(w, 0, false, 1);
        let meshes = UnitMeshCache::load(None, sess.world.catalog());
        let cam = OrbitCamera::for_map(256.0, 256.0, 20.0, 16.0 / 9.0);

        let mut checked_proj = false;
        let mut sent_tr = false;
        let mut checked_cargo = false;
        for _ in 0..50 {
            sess.interp.borrow_mut().capture_before_step(&sess.world);
            sess.world.step();
            let _ = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);

            if !checked_proj
                && let Some(p) = sess.world.projectiles().next()
                && p.ticks_lived == 1
            {
                sess.interp.borrow_mut().set_alpha(0.0);
                let p0 = sess.interp.borrow().proj_visual(p);
                sess.interp.borrow_mut().set_alpha(0.5);
                let p5 = sess.interp.borrow().proj_visual(p);
                sess.interp.borrow_mut().set_alpha(1.0);
                let p1 = sess.interp.borrow().proj_visual(p);
                assert!(!p5.snapped, "newly fired ticks_lived==1 projectile must interpolate from p.start");
                assert!((p0.xz[0] - p.start.x as f32 / SCALE as f32).abs() < 1e-3);
                assert!((p5.xz[0] - 0.5 * (p0.xz[0] + p1.xz[0])).abs() < 1e-3);
                assert!(p5.t_frac > p0.t_frac && p5.t_frac < p1.t_frac);
                checked_proj = true;
            }

            if !sent_tr && sess.world.unit(pax).is_some_and(|u| u.carried_by == Some(tr)) {
                sess.world.issue(0, Command::Move { units: vec![tr], x: 180 * SCALE, y: 180 * SCALE, queue: false });
                sent_tr = true;
            } else if sent_tr && !checked_cargo {
                let u_tr = sess.world.unit(tr).unwrap();
                if u_tr.cur_speed >= u_tr.speed / 2 && u_tr.pos.x > 70 * SCALE {
                    sess.interp.borrow_mut().set_alpha(0.5);
                    let (batches, _) = build_skirmish_render_frame(&sess, &scmap, &meshes, &cam);
                    let tr_inst = unit_instance_for(&sess, &batches, tr);
                    let pax_inst = unit_instance_for(&sess, &batches, pax);
                    let expected_tr = sess.interp.borrow().unit_visual(u_tr).xz;
                    assert!((tr_inst.row0[3] - expected_tr[0]).abs() < 1e-2, "transport must interpolate");
                    assert!(
                        (pax_inst.row0[3] - tr_inst.row0[3]).abs() < 2.5
                            && (pax_inst.row2[3] - tr_inst.row2[3]).abs() < 2.5,
                        "slung passenger ({}, {}) must move in lockstep with transport ({}, {})",
                        pax_inst.row0[3],
                        pax_inst.row2[3],
                        tr_inst.row0[3],
                        tr_inst.row2[3]
                    );
                    // Verify passenger shifted with alpha=0.5 (not stuck at raw curr sim pos of transport).
                    let raw_tr_x = u_tr.pos.x as f32 / SCALE as f32;
                    assert!(
                        (pax_inst.row0[3] - tr_inst.row0[3]).abs() < (pax_inst.row0[3] - raw_tr_x).abs() + 0.5,
                        "slung passenger must track interpolated transport"
                    );
                    checked_cargo = true;
                }
            }
            if checked_proj && checked_cargo {
                break;
            }
        }
        assert!(checked_proj, "expected to observe a ticks_lived==1 projectile");
        assert!(checked_cargo, "expected to observe moving air transport with slung passenger");
    }

    #[test]
    fn lattice_field_overlays_and_phase_gate_transit_do_not_smear() {
        let content = Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let md = crate::mods::Mod::load_dir(&content).expect("content package loads");
        let cat = Catalog::from_roots_with_mods(
            Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &[md],
        )
        .expect("catalog with lattice");
        let li = cat.faction_index("lattice").expect("lattice faction");
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(128, 128, 4 * SCALE),
            (512 * SCALE, 512 * SCALE),
            vec![],
            &[
                crate::skirmish::ArmySetup {
                    name: "ARMY_1".into(),
                    faction: li,
                    start: (60 * SCALE, 60 * SCALE),
                    team: 0,
                },
                crate::skirmish::ArmySetup {
                    name: "ARMY_2".into(),
                    faction: 1,
                    start: (450 * SCALE, 450 * SCALE),
                    team: 1,
                },
            ],
            126,
        )
        .unwrap();
        // Build a connected pylon chain linking both Phase Gates in a single field network.
        let pr = w.catalog().get("LATTICE_NODE_PYLON").unwrap().ext.layer.field.field_radius;
        let step = (pr * 18 / 10).max(10 * SCALE);
        let (ax, bx, gy) = (150 * SCALE, 330 * SCALE, 250 * SCALE);
        let n = ((bx - ax + step - 1) / step).max(1);
        let mut first_pylon = None;
        for i in 0..=n {
            let pid = w.spawn_unit(0, "LATTICE_NODE_PYLON", (ax + (bx - ax) * i / n, gy)).unwrap();
            if first_pylon.is_none() {
                first_pylon = Some(pid);
            }
        }
        let pylon = first_pylon.unwrap();
        let ga = w.spawn_unit(0, "LATTICE_PHASE_GATE", (ax, gy + 8 * SCALE)).unwrap();
        let gb = w.spawn_unit(0, "LATTICE_PHASE_GATE", (bx, gy + 8 * SCALE)).unwrap();
        let drone = w.spawn_unit(0, "LATTICE_PRISM_DRONE", (ax, gy + 14 * SCALE)).unwrap();
        let conduit = w.spawn_unit(0, "LATTICE_CONDUIT", (ax - 10 * SCALE, gy - 30 * SCALE)).unwrap();
        // Run 60 ticks so the ACU banks enough energy and the field network connects both gates.
        w.run(60);
        w.issue(0, Command::GateTransit { units: vec![drone], from_gate: ga, to_gate: gb, queue: false });
        w.issue(0, Command::TetherNode { unit: conduit, target: pylon });

        let mut sess = PlaySession::new(w, 0, false, 1);
        let mut saw_moving_conduit = false;
        let mut saw_gate_snap = false;
        let mut prev_drone_x = sess.world.unit(drone).unwrap().pos.x;

        for k in 0..400u64 {
            sess.interp.borrow_mut().capture_before_step(&sess.world);
            sess.world.step();
            let alive: Vec<&crate::skirmish::Unit> = sess.world.units().collect();
            sess.interp.borrow_mut().sync_world_with_alive(&sess.world, &alive);

            // Move the conduit once tethered and verify its field ring + tether endpoint interpolate at alpha=0.5.
            if k == 10 {
                sess.world.issue(
                    0,
                    Command::Move { units: vec![conduit], x: ax + 40 * SCALE, y: gy - 30 * SCALE, queue: false },
                );
            }
            if !saw_moving_conduit
                && k > 12
                && let Some(cu) = sess.world.unit(conduit)
                && cu.moving
            {
                sess.interp.borrow_mut().set_alpha(0.0);
                let c0 = sess.unit_visual_xz(cu);
                sess.interp.borrow_mut().set_alpha(1.0);
                let c1 = sess.unit_visual_xz(cu);
                if (c1.0 - c0.0).hypot(c1.1 - c0.1) > 0.1 {
                    sess.interp.borrow_mut().set_alpha(0.5);
                    let cm = sess.unit_visual_xz(cu);
                    sess.ui.range_overlay = true;
                    let (rings, lines) = crate::controls::field_overlay(&sess);
                    sess.ui.range_overlay = false;
                    assert!(
                        rings.iter().any(|r| (r.0.0 - cm.0).abs() < 1e-3 && (r.0.1 - cm.1).abs() < 1e-3),
                        "moving Conduit field ring must follow interpolated position {cm:?}"
                    );
                    assert!(!lines.is_empty(), "expected active Conduit tether line while tethered");
                    assert!(
                        lines.iter().any(|(a, b)| {
                            ((a.0 - cm.0).abs() < 1e-3 && (a.1 - cm.1).abs() < 1e-3)
                                || ((b.0 - cm.0).abs() < 1e-3 && (b.1 - cm.1).abs() < 1e-3)
                        }),
                        "Conduit tether endpoint must follow interpolated position {cm:?}, got {lines:?}"
                    );
                    saw_moving_conduit = true;
                }
            }

            if let Some(du) = sess.world.unit(drone) {
                if (du.pos.x - prev_drone_x).abs() > 100 * SCALE {
                    // Exact tick of Phase Gate transit: must SNAP cleanly to exit gate (no mid-map smear)!
                    sess.interp.borrow_mut().set_alpha(0.5);
                    let dv = sess.interp.borrow().unit_visual(du);
                    assert!(dv.snapped, "phase-gate transit must snap");
                    assert!(
                        (dv.xz[0] - du.pos.x as f32 / SCALE as f32).abs() < 1e-3,
                        "transited drone must not smear across map at alpha=0.5: got {} vs {}",
                        dv.xz[0],
                        du.pos.x as f32 / SCALE as f32
                    );
                    saw_gate_snap = true;
                }
                prev_drone_x = du.pos.x;
            }
            if saw_moving_conduit && saw_gate_snap {
                break;
            }
        }
        assert!(saw_moving_conduit, "expected Conduit field ring & tether to move and interpolate");
        assert!(saw_gate_snap, "expected Drone to complete Phase Gate transit and snap without smearing");
    }
}
