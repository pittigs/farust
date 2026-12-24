//! Scene builders turning Forged Alliance unit meshes/textures and `.scmap` terrains
//! into GPU-ready vertex/index/texture buffers.
//!
//! Load-time only (the per-frame path is [`crate::render_prep`] → [`crate::viewer`]): terrain
//! splat data and water depth from the [`ScMap`], unit and prop meshes
//! (`.scm`) with their textures and LOD chains ([`MeshLodSpec`], [`PropMeshBatch`]), decals,
//! the strategic icon atlas ([`StrategicIconAtlas`]), per-faction UI themes
//! ([`faction_theme`]) and the weapon / death display data the effects use. Assets load in
//! parallel through the job pool; [`LoadedScene`] is what `view-unit` / `view-map` render.

use bytemuck::{Pod, Zeroable};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::blueprint::{self, Value};
use crate::camera::OrbitCamera;
use crate::dds_decode::{RgbaImage, SpecGlowMap, decode_dds_cubemap_rgba8, decode_dds_rgba8, resize_rgba_bilinear};
use crate::jobs;
use crate::scd;
use crate::scenario;
use crate::scm::ScmMesh;
use crate::scmap::{ScMap, ScMapDecal, ScMapLighting, ScMapProp};
use crate::viewer::GpuUnitInstance;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// rgb = vertex color multiplier, a = specular intensity (0.0..=1.0).
    pub color: [f32; 4],
}

/// Multi-stratum terrain textures & blend maps for per-pixel GPU terrain splatting.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct TerrainSplatData {
    pub tm0: RgbaImage,
    pub tm1: RgbaImage,
    pub strata_albedo: Vec<RgbaImage>,
    pub strata_normal: Vec<RgbaImage>,
    pub albedo_scales: [f32; 10],
    pub albedo_active: [u32; 10],
    pub normal_scales: [f32; 9],
    pub normal_active: [u32; 9],
    pub lighting: ScMapLighting,
    /// Phase 146: FA technique family of the map's `TerrainShader` (see
    /// [`crate::terrain_audit::technique_for`]).
    pub technique: crate::terrain_audit::TerrainTechnique,
    pub map_size: [f32; 2],
    pub water_elevation: f32,
    pub water_deep: f32,
    pub water_abyss: f32,
}

/// Depth-encoded water surface mesh, wave normals, and water ramp for GPU water shading.
#[derive(Debug, Clone)]
pub struct WaterGpuData {
    pub vertices: Vec<GpuVertex>,
    pub indices: Vec<u32>,
    pub waves_normal: RgbaImage,
    pub water_ramp: RgbaImage,
    pub fresnel_bias: f32,
    pub fresnel_power: f32,
    pub surface_color: [f32; 3],
    /// Phase 76 (Water II, `water_quality` low / high): everything the new water shader reads.
    pub ext: WaterExtData,
}

/// Phase 76: the map's water parameters and textures beyond the pre-Phase-76 water shader:
/// all `.scmap` water shader values, the four wave normal layers (with their crest alpha),
/// the water cubemap, FA's foam texture and a per-texel water depth map.
#[derive(Debug, Clone)]
pub struct WaterExtData {
    pub params: crate::scmap::ScMapWaterParams,
    pub elevation: f32,
    pub elevation_abyss: f32,
    /// Water depth (`elevation - terrain`, metres, negative on land) per heightmap sample,
    /// `depth_size.0 * depth_size.1` values, row-major, sample `i` at world `i * depth_step`.
    pub depth: Vec<f32>,
    pub depth_size: (u32, u32),
    pub depth_step: [f32; 2],
    /// Four wave normal layers (`RGB` = tangent normal, `A` = crest), same size.
    pub waves: Vec<RgbaImage>,
    pub water_cube: Option<[RgbaImage; 6]>,
    /// `textures/engine/FoamTest001.dds` (shore foam / wakes), `None` when missing.
    pub foam: Option<RgbaImage>,
    /// Phase 153: the map's shoreline wave generators and their textures / ramps (layers of
    /// [`SHORE_TEX_SIZE`]² and 256 × 4; empty when the textures are missing).
    pub shore: crate::shore_waves::ShoreWaves,
    pub shore_tex: Vec<RgbaImage>,
    pub shore_ramps: Vec<RgbaImage>,
}

/// Phase 153: layer size of the shore-wave texture array.
pub const SHORE_TEX_SIZE: u32 = 512;

/// Largest water depth map edge (in samples) kept for the Phase 76 shader.
const WATER_DEPTH_MAX: u32 = 2049;

/// Phase 76: depth map of `scmap` (see [`WaterExtData::depth`]), downsampled to at most
/// [`WATER_DEPTH_MAX`] samples per edge.
pub fn water_depth_map(scmap: &ScMap) -> (Vec<f32>, (u32, u32), [f32; 2]) {
    let hw = scmap.heightmap_width.max(1);
    let hh = scmap.heightmap_height.max(1);
    let step = hw.max(hh).div_ceil(WATER_DEPTH_MAX - 1).max(1);
    let (nx, nz) = (hw / step + 1, hh / step + 1);
    let mw = if scmap.map_width > 0.0 { scmap.map_width } else { hw as f32 };
    let mh = if scmap.map_height > 0.0 { scmap.map_height } else { hh as f32 };
    let elev = scmap.water.elevation;
    let mut depth = Vec::with_capacity((nx * nz) as usize);
    for z in 0..nz {
        for x in 0..nx {
            let h = scmap.height_at((x * step).min(hw), (z * step).min(hh)).unwrap_or(elev);
            depth.push(elev - h);
        }
    }
    (depth, (nx, nz), [mw * step as f32 / hw as f32, mh * step as f32 / hh as f32])
}

/// Decodes the map's water layers, water cubemap and foam texture for [`WaterExtData`].
fn load_water_ext(gamedata: &Path, scmap: &ScMap) -> WaterExtData {
    let params = scmap.terrain_textures.as_ref().map(|t| t.water_params.clone()).unwrap_or_default();
    let norm = |p: &str| p.trim().trim_start_matches('/').replace('\\', "/");
    let archives = ["textures.scd", "env.scd"];
    let flat = RgbaImage { width: 4, height: 4, pixels: [128u8, 128, 255, 0].repeat(16) };
    let mut waves: Vec<RgbaImage> = (0..4)
        .map(|i| {
            let mut cands = Vec::new();
            if let Some(p) = params.wave_textures.get(i).map(|p| norm(p)).filter(|p| !p.is_empty()) {
                cands.push(p);
            }
            cands.push("textures/engine/waves.dds".to_string());
            decode_first_dds(gamedata, &archives, &cands).unwrap_or_else(|| flat.clone())
        })
        .collect();
    let (w0, h0) = (waves[0].width, waves[0].height);
    for img in waves.iter_mut().skip(1) {
        if img.width != w0 || img.height != h0 {
            *img = resample_nearest(img, w0, h0);
        }
    }
    let cube_path = norm(&params.water_cubemap);
    let mut cube_cands = Vec::new();
    if !cube_path.is_empty() {
        cube_cands.push(cube_path);
    }
    cube_cands.push("textures/engine/watercubemap.dds".to_string());
    let water_cube = find_asset_in_scds(gamedata, &archives, &cube_cands)
        .and_then(|b| crate::dds_decode::decode_dds_cubemap_rgba8(&b).ok());
    let foam = decode_first_dds(gamedata, &archives, &["textures/engine/foamtest001.dds".to_string()]);
    let (depth, depth_size, depth_step) = water_depth_map(scmap);
    let (shore, shore_tex, shore_ramps) = load_shore_waves(gamedata, scmap);
    WaterExtData {
        params,
        elevation: scmap.water.elevation,
        elevation_abyss: scmap.water.elevation_abyss,
        depth,
        depth_size,
        depth_step,
        waves,
        water_cube,
        foam,
        shore,
        shore_tex,
        shore_ramps,
    }
}

/// Phase 153: the map's wave generators with their textures and ramps decoded. Generators
/// whose texture or ramp is missing from the install are dropped (no sprite without art).
fn load_shore_waves(
    gamedata: &Path,
    scmap: &ScMap,
) -> (crate::shore_waves::ShoreWaves, Vec<RgbaImage>, Vec<RgbaImage>) {
    let none = || (crate::shore_waves::ShoreWaves::default(), Vec::new(), Vec::new());
    let Some(gens) = scmap.terrain_textures.as_ref().map(|t| &t.wave_generators).filter(|g| !g.is_empty()) else {
        return none();
    };
    let archives = ["env.scd", "textures.scd"];
    let probe = crate::shore_waves::ShoreWaves::new(gens, [scmap.map_width, scmap.map_height], scmap.water.elevation);
    let decode = |p: &String| decode_first_dds(gamedata, &archives, std::slice::from_ref(p));
    let tex: Vec<Option<RgbaImage>> = probe.textures.iter().map(decode).collect();
    let ramps: Vec<Option<RgbaImage>> = probe.ramps.iter().map(decode).collect();
    let norm = |p: &str| p.trim().trim_start_matches('/').replace('\\', "/").to_ascii_lowercase();
    let ok_tex = |p: &str| probe.textures.iter().position(|q| *q == norm(p)).is_some_and(|i| tex[i].is_some());
    let ok_ramp = |p: &str| probe.ramps.iter().position(|q| *q == norm(p)).is_some_and(|i| ramps[i].is_some());
    let kept: Vec<_> = gens.iter().filter(|g| ok_tex(&g.texture) && ok_ramp(&g.ramp)).cloned().collect();
    if kept.is_empty() {
        return none();
    }
    let mut shore =
        crate::shore_waves::ShoreWaves::new(&kept, [scmap.map_width, scmap.map_height], scmap.water.elevation);
    let mut layers = Vec::new();
    for (i, p) in shore.textures.clone().iter().enumerate() {
        let img = probe.textures.iter().position(|q| q == p).and_then(|j| tex[j].as_ref()).expect("kept texture");
        shore.set_texture_size(i, img.width, img.height);
        layers.push(crate::dds_decode::resize_rgba_bilinear(img, SHORE_TEX_SIZE, SHORE_TEX_SIZE));
    }
    let ramp_layers = shore
        .ramps
        .iter()
        .map(|p| {
            let img = probe.ramps.iter().position(|q| q == p).and_then(|j| ramps[j].as_ref()).expect("kept ramp");
            crate::dds_decode::resize_rgba_bilinear(img, 256, 4)
        })
        .collect();
    (shore, layers, ramp_layers)
}

/// Nearest-neighbour resample (wave layers of mismatched size into one texture array).
fn resample_nearest(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let sy = (y * img.height.max(1) / h.max(1)).min(img.height.saturating_sub(1));
        for x in 0..w {
            let sx = (x * img.width.max(1) / w.max(1)).min(img.width.saturating_sub(1));
            let i = ((sy * img.width + sx) * 4) as usize;
            pixels.extend_from_slice(img.pixels.get(i..i + 4).unwrap_or(&[128, 128, 255, 0]));
        }
    }
    RgbaImage { width: w, height: h, pixels }
}

/// Instanced environment prop batch (pine trees, boulders, logs) parsed from `.scmap`,
/// partitioned into an `8x8` world XZ grid with conservative world AABBs for frustum culling.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct PropMeshBatch {
    pub label: String,
    pub vertices: Vec<GpuVertex>,
    pub indices: Vec<u32>,
    pub albedo: Option<RgbaImage>,
    pub alpha_cutout: bool,
    pub instances: Vec<GpuUnitInstance>,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    /// Phase 77: the blueprint's mesh id (shared by all chunks of one prop blueprint; empty =
    /// the label), the LOD0 `LODCutoff` (`0` = never switched / hidden) and the coarser levels.
    pub mesh_key: String,
    pub lod0_cutoff: f32,
    pub lods: std::sync::Arc<Vec<PropLodLevel>>,
}

/// Phase 77: one coarser LOD of a prop blueprint (`_lod1.scm`, `_lod2.scm` top-down impostor
/// cards, ...); `cutoff` = this level's `LODCutoff` (`0` = never hidden).
#[derive(Debug, Clone, Default)]
pub struct PropLodLevel {
    pub vertices: Vec<GpuVertex>,
    pub indices: Vec<u32>,
    pub albedo: Option<RgbaImage>,
    pub alpha_cutout: bool,
    pub cutoff: f32,
}

/// Terrain-draped decal geometry grouped by albedo texture path from `.scmap`.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct DecalBatch {
    pub label: String,
    pub vertices: Vec<GpuVertex>,
    pub indices: Vec<u32>,
    pub albedo: Option<RgbaImage>,
}

/// Phase 141: one atlas cell — uv rect and FA's native pixel size of the texture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconRect {
    pub uv: [f32; 4],
    pub size: [f32; 2],
}

/// Where an atlas icon came from (for `farust icon-audit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconSource {
    /// FA's own `_rest/_selected/_over/_selectedover.dds` from the install.
    FaTexture,
    /// Procedurally drawn in FA's symbol language (content factions, or no FA install).
    Procedural,
    /// Neither: name outside the symbol language and no texture (drawn as a generic symbol).
    Generic,
}

/// Packed strategic icon atlas (`16` columns of `32x32` cells, each icon at its native size in
/// the cell's top-left corner) with `:rest`, `:sel`, `:over` and `:selover` rects per icon.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct StrategicIconAtlas {
    pub image: RgbaImage,
    pub rects: BTreeMap<String, IconRect>,
    pub sources: BTreeMap<String, IconSource>,
    pub default_rect: IconRect,
}

impl StrategicIconAtlas {
    /// Rect of `name` in `state` (falls back to the rest state, then the default icon).
    pub fn rect(&self, name: &str, state: crate::strategic_icons::IconState) -> IconRect {
        thread_local! {
            /// Perf: the `"{base}:{state}"` lookup key, rebuilt in place (asked per icon per frame).
            static KEY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
        }
        KEY.with(|k| {
            let mut k = k.borrow_mut();
            k.clear();
            push_icon_base_name(&mut k, name);
            let base_len = k.len();
            k.push(':');
            k.push_str(state.key());
            if let Some(&r) = self.rects.get(k.as_str()) {
                return r;
            }
            k.truncate(base_len);
            k.push_str(":rest");
            self.rects.get(k.as_str()).copied().unwrap_or(self.default_rect)
        })
    }

    /// Uv rect of `name` (rest or selected).
    #[allow(dead_code)]
    pub fn uv(&self, name: &str, selected: bool) -> [f32; 4] {
        self.rect(name, crate::strategic_icons::IconState::of(selected, false)).uv
    }

    /// Uv rects of the count-label digits `0..=9`.
    pub fn digit_uvs(&self) -> Option<[[f32; 4]; 10]> {
        let v: Option<Vec<[f32; 4]>> = (0..10).map(|d| self.rects.get(&format!("digit:{d}")).map(|r| r.uv)).collect();
        v.and_then(|v| v.try_into().ok())
    }
}

/// Faction-themed HUD color palette.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(dead_code)]
pub struct FactionTheme {
    pub name: &'static str,
    pub primary: [f32; 4],
    pub border: [f32; 4],
    pub accent: [f32; 4],
    pub panel_bg: [f32; 4],
}

/// Returns the HUD color theme for `"uef"`, `"cybran"`, `"aeon"`, `"seraphim"` (Phase 122:
/// the `Theme` of the built-in faction data) and the Phase 128 original factions (`"bloom"`,
/// `"rustborn"`, `"lattice"`), falling back to a neutral steel theme for unrecognized keys.
#[allow(dead_code)]
pub fn faction_theme(faction_key: &str) -> FactionTheme {
    if let Some(d) = crate::faction::builtin_def(faction_key) {
        return faction_theme_of(d);
    }
    match faction_key.trim().to_ascii_lowercase().as_str() {
        "bloom" => FactionTheme {
            name: "Verdant Bloom",
            primary: [0x7A as f32 / 255.0, 0xB8 as f32 / 255.0, 0x2E as f32 / 255.0, 1.0],
            border: [0x98 as f32 / 255.0, 0xD4 as f32 / 255.0, 0x4A as f32 / 255.0, 1.0],
            accent: [0xE2 as f32 / 255.0, 0xC0 as f32 / 255.0, 0x44 as f32 / 255.0, 1.0],
            panel_bg: [0x11 as f32 / 255.0, 0x16 as f32 / 255.0, 0x0D as f32 / 255.0, 0xE0 as f32 / 255.0],
        },
        "rustborn" => FactionTheme {
            name: "Rustborn Salvage Fleets",
            primary: [0xDE as f32 / 255.0, 0x6A as f32 / 255.0, 0x26 as f32 / 255.0, 1.0],
            border: [0xED as f32 / 255.0, 0x8E as f32 / 255.0, 0x45 as f32 / 255.0, 1.0],
            accent: [0xF2 as f32 / 255.0, 0xB6 as f32 / 255.0, 0x3D as f32 / 255.0, 1.0],
            panel_bg: [0x16 as f32 / 255.0, 0x12 as f32 / 255.0, 0x10 as f32 / 255.0, 0xE0 as f32 / 255.0],
        },
        "lattice" => FactionTheme {
            name: "The Lattice",
            primary: [0x84 as f32 / 255.0, 0x64 as f32 / 255.0, 0xFF as f32 / 255.0, 1.0],
            border: [0xA6 as f32 / 255.0, 0x8C as f32 / 255.0, 0xFF as f32 / 255.0, 1.0],
            accent: [0xEC as f32 / 255.0, 0xE8 as f32 / 255.0, 0xFF as f32 / 255.0, 1.0],
            panel_bg: [0x0D as f32 / 255.0, 0x0C as f32 / 255.0, 0x18 as f32 / 255.0, 0xE0 as f32 / 255.0],
        },
        _ => neutral_theme(),
    }
}

/// Phase 122: the HUD theme of a faction definition (its base FA faction's theme, or the
/// neutral one, when it declares none).
#[allow(dead_code)]
pub fn faction_theme_of(def: &'static crate::faction::FactionDef) -> FactionTheme {
    match def.theme {
        Some(t) => FactionTheme {
            name: &def.name,
            primary: t.primary,
            border: t.border,
            accent: t.accent,
            panel_bg: t.panel_bg,
        },
        None if !def.base.is_empty() => FactionTheme { name: &def.name, ..faction_theme(&def.base) },
        None => FactionTheme { name: &def.name, ..neutral_theme() },
    }
}

fn neutral_theme() -> FactionTheme {
    FactionTheme {
        name: "Neutral",
        primary: [0.45, 0.56, 0.70, 1.0],
        border: [0.58, 0.68, 0.82, 0.95],
        accent: [0.82, 0.88, 0.96, 1.0],
        panel_bg: [0.07, 0.09, 0.12, 0.86],
    }
}

#[derive(Debug, Clone)]
pub struct LoadedScene {
    pub title: String,
    pub vertices: Vec<GpuVertex>,
    pub indices: Vec<u32>,
    /// Optional secondary geometry (water plane, map markers) drawn untextured
    /// so baked terrain textures stay clean.
    pub overlay_vertices: Vec<GpuVertex>,
    pub overlay_indices: Vec<u32>,
    pub albedo: RgbaImage,
    /// Optional linear `(specular, glow)` map extracted from `*_SpecTeam.dds` (Phase 42).
    pub spec_glow: Option<SpecGlowMap>,
    pub initial_camera: OrbitCamera,
    pub clear_color: [f64; 4],
    pub terrain_splat: Option<TerrainSplatData>,
    pub water: Option<WaterGpuData>,
    pub sky_cube: Option<[RgbaImage; 6]>,
    /// Phase 153: the map's sky dome (`None`: the cubemap is the visible sky).
    pub sky_dome: Option<crate::atmosphere::SkyDomeData>,
    pub prop_batches: Vec<PropMeshBatch>,
    pub decal_batches: Vec<DecalBatch>,
}

#[allow(dead_code)]
pub fn load_unit_scene(game_dir: &Path, unit_id: &str, aspect: f32) -> Result<LoadedScene, String> {
    load_unit_scene_posed(game_dir, unit_id, aspect, None, 0.0)
}

/// Per-weapon render metadata (Phase 17 + Phase 61): aim/recoil/muzzle bones, weapon clips and projectile blueprint.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WeaponDisplayInfo {
    pub label: String,
    pub yaw_bone: Option<String>,
    pub pitch_bone: Option<String>,
    /// `RackBones[].RackBone` (slid back by `recoil_distance` on fire).
    pub rack_bones: Vec<String>,
    /// `RackBones[].MuzzleBones[]` plus `TurretBoneMuzzle`.
    pub muzzle_bones: Vec<String>,
    /// `RackRecoilDistance` in raw mesh units along the rack bone's local Z (negative = backwards).
    pub recoil_distance: f32,
    /// `RackRecoilReturnSpeed` (`0` when absent).
    pub recoil_return_speed: f32,
    /// `TurretPitchRange` in degrees (`90` when absent).
    pub pitch_range_deg: f32,
    /// Phase 194: `TurretYaw` / `TurretYawRange` / `TurretPitch` in degrees (FA aim-manipulator
    /// centre and half-range, relative to the yaw bone's bind facing; `0` range = unrestricted).
    pub yaw_center_deg: f32,
    pub yaw_range_deg: f32,
    /// `TurretPitch` in degrees (`0` when absent): the centre of the pitch range, so the
    /// barrel reaches `TurretPitch + TurretPitchRange` (Phase 193).
    pub pitch_center_deg: f32,
    /// `TurretYawSpeed` / `TurretPitchSpeed` in degrees per second.
    pub yaw_speed_deg: f32,
    pub pitch_speed_deg: f32,
    /// Normalized lower-case `ProjectileId` path (`projectiles/x/x_proj.bp`).
    pub projectile_id: Option<String>,
    /// `DamageRadius > 0` (area weapons fire ballistic shells in the sim).
    pub splash: bool,
    /// `WeaponUnpackAnimation` + rate (e.g. mobile artillery stabilizers, missile hatches).
    pub unpack_anim: Option<String>,
    pub unpack_rate: f32,
    /// Phase 218: `WeaponRepackTimeout` in seconds (how long an unpacked weapon waits without
    /// a target before it packs up).
    pub repack_secs: f32,
    /// `AnimationFire` on the weapon entry (if specified by blueprint or mod).
    pub fire_anim: Option<String>,
    /// `AnimationReload` on the weapon entry (if specified).
    pub reload_anim: Option<String>,
}

/// One `Display.AnimationDeath` entry: clip path and mid playback rate.
#[derive(Debug, Clone, PartialEq)]
pub struct DeathAnimInfo {
    pub path: String,
    pub rate: f32,
    /// Phase 217: `Weight`, `AnimationRateMin` / `Max` (FA's `ChooseAnimBlock` and rate roll;
    /// both rates 1 when absent).
    pub weight: f32,
    pub rate_min: f32,
    pub rate_max: f32,
}

/// Phase 77: one entry of a blueprint's `Display.Mesh.LODs` chain (unit or prop). Paths are
/// archive-relative (lower-case not enforced); `None` = FA's naming convention applies.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MeshLodSpec {
    /// `MeshName` when it names an `.scm` file.
    pub mesh: Option<String>,
    /// `LODCutoff` (`0` when absent).
    pub cutoff: f32,
    pub albedo: Option<String>,
    /// `NormalsName` (parsed for the coverage audit; the unit / prop shader has no normal maps).
    pub normals: Option<String>,
    pub specular: Option<String>,
    pub shader: Option<String>,
}

/// Phase 77: parses `Display.Mesh.LODs` of a unit or prop blueprint. Relative texture / mesh
/// names resolve against `bp_dir` (the blueprint's folder), absolute ones (`/units/...`) against
/// the archive root.
pub fn parse_mesh_lods(display: Option<&Value>, bp_dir: &str) -> Vec<MeshLodSpec> {
    let Some(lods) = display.and_then(|d| d.get("Mesh")).and_then(|m| m.get("LODs")) else {
        return Vec::new();
    };
    let path =
        |l: &Value, key: &str| l.get_str(key).map(|n| resolve_bp_asset_path(bp_dir, n)).filter(|p| !p.is_empty());
    lods.table_list()
        .into_iter()
        .map(|l| MeshLodSpec {
            mesh: path(l, "MeshName").filter(|p| p.to_ascii_lowercase().ends_with(".scm")),
            cutoff: l.get_f64("LODCutoff").filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0) as f32,
            albedo: path(l, "AlbedoName"),
            normals: path(l, "NormalsName"),
            specular: path(l, "SpecularName"),
            shader: l.get_str("ShaderName").map(str::to_owned),
        })
        .collect()
}

/// Blueprint `Display` fields the in-game renderer needs for skeletal animation and LOD switching.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitDisplayInfo {
    pub walk_anim: Option<String>,
    pub idle_anim: Option<String>,
    pub walk_rate: f32,
    pub max_speed: f32,
    pub lod0_cutoff: f32,
    /// Phase 77: the whole `Display.Mesh.LODs` chain (bare names are relative to the unit folder).
    pub lods: Vec<MeshLodSpec>,
    /// `Display.Mesh.IconFadeInZoom` (FA zoom units; `0` when absent).
    pub icon_fade_in_zoom: f32,
    /// `Display.AnimationDeath[]` clips (played before the wreck appears).
    pub death_anims: Vec<DeathAnimInfo>,
    /// Phase 217: size, class, wreck and script fields FA's death threads read.
    pub death: crate::death_fx::DeathBp,
    /// `Display.AnimationBuild` (factory build arms / engineer open).
    pub build_anim: Option<String>,
    /// `Display.AnimationBuildRate` (`1.0` when absent).
    pub build_rate: f32,
    /// One-shot `Display.AnimationOpen` (held open while working/loading, reversed when idle).
    pub open_anim: Option<String>,
    /// `Display.AnimationPermOpen` (Aeon transports, silos, mass fabs).
    pub perm_open_anim: Option<String>,
    /// `Display.AnimationUpgrade` (in-place structure upgrades).
    pub upgrade_anim: Option<String>,
    /// `Display.AnimationActivate` (continuous active economy/intel loop, e.g. Aeon mex pump).
    pub activate_anim: Option<String>,
    /// `Display.AnimationFinishBuildLand` (air factory launch platform / doors per produced unit).
    pub finish_build_anim: Option<String>,
    /// `Display.AnimationLand` (aircraft landing gear deployment).
    pub land_anim: Option<String>,
    /// `Display.AnimationTakeOff` (aircraft takeoff gear retraction).
    pub takeoff_anim: Option<String>,
    /// `Display.AnimationFire` (unit-level weapon firing clip).
    pub fire_anim: Option<String>,
    /// `Display.AnimationReload` (reload clip, e.g. mobile missile launcher).
    pub reload_anim: Option<String>,
    /// `Display.AnimationWater` (amphibious water-mode clip, e.g. engineer treads folding).
    pub water_anim: Option<String>,
    /// `Display.AnimationSurface` (submersible surfacing clip).
    pub surface_anim: Option<String>,
    /// Phase 179: `Display.LoopingAnimation` (a unit script's idle loop, e.g. XSB1102).
    pub looping_anim: Option<String>,
    /// `General.BuildBones.BuildEffectBones` (exact build beam origins).
    pub build_effect_bones: Vec<String>,
    /// `General.BuildBones.BuildAttachBone` (factory build pad bone).
    pub build_attach_bone: Option<String>,
    /// `Physics.MotionType` (`RULEUMT_Land`, `RULEUMT_Air`, `RULEUMT_Hover`, etc.).
    pub motion_type: String,
    /// `Display.MovementEffects.Land.Treads` present or `ScrollTreads = true`.
    pub has_treads: bool,
    /// `RULEUMT_Hover` or `Display.MovementEffects.Land.Hover` present.
    pub has_hover_fx: bool,
    /// Phase 209: `Display.MovementEffects.Seabed.Effects` names FA's `UnderWater01` terrain
    /// movement effect (`underwater_bubbles_01_emit.bp`): ACUs, SACUs, XSL0303.
    pub seabed_bubbles: bool,
    /// Phase 139: `Physics.Elevation` (FA world units the mesh origin of a hover unit rides
    /// above the surface; `0` when absent).
    pub elevation: f32,
    /// Phase 139: `Display.UniformScale` (FA's raw mesh to world scale, `1` when absent).
    pub uniform_scale: f32,
    /// Phase 159: the blueprint names a valid `Display.UniformScale` (meshes are then drawn at
    /// raw size × that scale, see [`crate::render_prep::unit_mesh_span`]).
    pub has_uniform_scale: bool,
    /// Phase 159: `Physics.MeshExtentsX/Y/Z` (FA world units; sizes the Aeon build pool,
    /// [`crate::aeon_pool::pool_scale`]).
    pub mesh_extents: [Option<f32>; 3],
    /// Phase 219: `Display.Tarmacs` (FA's pads; empty without `Physics.FlattenSkirt`).
    pub tarmacs: Vec<crate::tarmacs::TarmacBp>,
    pub weapons: Vec<WeaponDisplayInfo>,
    /// `Defense.Shield.PersonalShield`.
    pub personal_shield: bool,
    /// Phase 220: every shield the type can raise (blueprint and enhancements), FA's look.
    pub shield_visuals: Vec<crate::shield_fx::ShieldVisual>,
    /// `Air.BankFactor` (`0` for non-air units), `Air.Winged`, `Air.MaxAirspeed`.
    pub bank_factor: f32,
    pub winged: bool,
    pub max_airspeed: f32,
}

fn norm_asset_path(s: &str) -> Option<String> {
    let p = s.trim().replace('\\', "/").trim_start_matches('/').to_string();
    (!p.is_empty()).then_some(p)
}

/// Extracts the weapon aim/recoil/muzzle bones, animations and projectile ids from `Weapon = { ... }`.
pub fn parse_weapon_display_info(bp: &Value) -> Vec<WeaponDisplayInfo> {
    let Some(list) = bp.get("Weapon") else {
        return Vec::new();
    };
    list.table_list()
        .into_iter()
        .map(|w| {
            let s = |k: &str| w.get_str(k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
            let f = |k: &str, d: f64| w.get_f64(k).filter(|v| v.is_finite()).unwrap_or(d) as f32;
            let mut rack_bones = Vec::new();
            let mut muzzle_bones = Vec::new();
            if let Some(racks) = w.get("RackBones") {
                for r in racks.table_list() {
                    if let Some(rb) = r.get_str("RackBone").map(str::trim).filter(|v| !v.is_empty()) {
                        rack_bones.push(rb.to_string());
                    }
                    if let Some(m) = r.get("MuzzleBones") {
                        muzzle_bones.extend(m.string_list());
                    }
                }
            }
            if let Some(m) = s("TurretBoneMuzzle")
                && !muzzle_bones.iter().any(|b| b.eq_ignore_ascii_case(&m))
            {
                muzzle_bones.push(m);
            }
            WeaponDisplayInfo {
                label: s("Label").unwrap_or_default(),
                yaw_bone: s("TurretBoneYaw"),
                pitch_bone: s("TurretBonePitch"),
                rack_bones,
                muzzle_bones,
                recoil_distance: f("RackRecoilDistance", 0.0),
                recoil_return_speed: f("RackRecoilReturnSpeed", 0.0).abs(),
                pitch_range_deg: f("TurretPitchRange", 90.0).abs(),
                yaw_center_deg: f("TurretYaw", 0.0),
                yaw_range_deg: f("TurretYawRange", 0.0).abs(),
                pitch_center_deg: f("TurretPitch", 0.0),
                yaw_speed_deg: f("TurretYawSpeed", 90.0).abs(),
                pitch_speed_deg: f("TurretPitchSpeed", 60.0).abs(),
                projectile_id: s("ProjectileId").and_then(|p| norm_asset_path(&p)).map(|p| p.to_ascii_lowercase()),
                splash: f("DamageRadius", 0.0) > 0.0,
                unpack_anim: s("WeaponUnpackAnimation").and_then(|p| norm_asset_path(&p)),
                unpack_rate: f("WeaponUnpackAnimationRate", 1.0).abs().clamp(0.1, 10.0),
                repack_secs: f("WeaponRepackTimeout", 0.0).clamp(0.0, 60.0),
                fire_anim: s("AnimationFire").and_then(|p| norm_asset_path(&p)),
                reload_anim: s("AnimationReload").and_then(|p| norm_asset_path(&p)),
            }
        })
        .collect()
}

/// Wires every weapon's yaw/pitch/rack/muzzle bones (and `RackRecoilDistance`) into `rig`.
pub fn apply_weapon_bones(rig: &mut crate::sca::UnitRig, weapons: &[WeaponDisplayInfo], span_raw: f32) {
    let yaw: Vec<&str> = weapons.iter().filter_map(|w| w.yaw_bone.as_deref()).collect();
    let pitch: Vec<&str> = weapons.iter().filter_map(|w| w.pitch_bone.as_deref()).collect();
    let recoil: Vec<(&str, f32)> =
        weapons.iter().flat_map(|w| w.rack_bones.iter().map(move |b| (b.as_str(), w.recoil_distance))).collect();
    let muzzles: Vec<&str> = weapons.iter().flat_map(|w| w.muzzle_bones.iter().map(String::as_str)).collect();
    rig.set_weapon_bones_ex(&yaw, &pitch, &recoil, &muzzles, span_raw);
    // Phase 194: keep the per-weapon grouping (slot = position in `weapons`).
    let grouped: Vec<(Option<&str>, Option<&str>, Vec<&str>)> = weapons
        .iter()
        .map(|w| (w.yaw_bone.as_deref(), w.pitch_bone.as_deref(), w.muzzle_bones.iter().map(String::as_str).collect()))
        .collect();
    rig.set_weapon_aim_bones(&grouped);
}

/// Phase 159: a unit blueprint's `Display.UniformScale` (finite and positive), if any.
pub fn bp_uniform_scale(bp: &Value) -> Option<f32> {
    bp.get("Display").and_then(|d| d.get_f64("UniformScale")).filter(|v| v.is_finite() && *v > 0.0).map(|v| v as f32)
}

/// Extracts `Display.Animation*`, `General.BuildBones`, `Physics.MotionType`, `Physics.MaxSpeed`
/// and the first `Display.Mesh.LODs[].LODCutoff` from a parsed unit blueprint.
pub fn parse_unit_display_info(bp: &Value) -> UnitDisplayInfo {
    let display = bp.get("Display");
    let anim_str = |key: &str| display.and_then(|d| d.get_str(key)).and_then(norm_asset_path);
    let death_anims = display
        .and_then(|d| d.get("AnimationDeath"))
        .map(|list| {
            list.table_list()
                .into_iter()
                .filter_map(|e| {
                    let path = e.get_str("Animation").and_then(norm_asset_path)?;
                    let lo = e.get_f64("AnimationRateMin").filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0);
                    let hi = e.get_f64("AnimationRateMax").filter(|v| v.is_finite() && *v > 0.0).unwrap_or(lo);
                    let both = e.get_f64("AnimationRateMin").is_some() && e.get_f64("AnimationRateMax").is_some();
                    let (rmin, rmax) = if both { (lo as f32, hi as f32) } else { (1.0, 1.0) };
                    let weight = e.get_f64("Weight").filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0) as f32;
                    Some(DeathAnimInfo {
                        path,
                        rate: ((lo + hi) * 0.5).clamp(0.1, 10.0) as f32,
                        weight,
                        rate_min: rmin,
                        rate_max: rmax,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let air = bp.get("Air");
    let air_f = |k: &str| air.and_then(|a| a.get_f64(k)).filter(|v| v.is_finite()).unwrap_or(0.0) as f32;
    let personal_shield = bp
        .get("Defense")
        .and_then(|d| d.get("Shield"))
        .and_then(|s| s.get("PersonalShield"))
        .is_some_and(|v| matches!(v, Value::Bool(true)));
    let walk_rate =
        display.and_then(|d| d.get_f64("AnimationWalkRate")).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0)
            as f32;
    let build_rate =
        display.and_then(|d| d.get_f64("AnimationBuildRate")).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0)
            as f32;
    let physics = bp.get("Physics");
    let max_speed =
        physics.and_then(|p| p.get_f64("MaxSpeed")).filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(1.0) as f32;
    let motion_type = physics.and_then(|p| p.get_str("MotionType")).map(str::trim).unwrap_or("").to_string();
    let move_land = display.and_then(|d| d.get("MovementEffects")).and_then(|m| m.get("Land"));
    let has_treads = move_land.and_then(|l| l.get("Treads")).is_some();
    let has_hover_fx = motion_type.eq_ignore_ascii_case("RULEUMT_Hover")
        || move_land.and_then(|l| l.get("Hover")).is_some()
        || move_land.and_then(|l| l.get("Effects")).is_some_and(|e| {
            e.table_list().iter().any(|ef| {
                ef.get_str("Type").is_some_and(|t| {
                    let tl = t.to_ascii_lowercase();
                    tl.contains("hover") || tl.contains("groundfx")
                })
            })
        });
    let seabed_bubbles = display
        .and_then(|d| d.get("MovementEffects"))
        .and_then(|m| m.get("Seabed"))
        .and_then(|l| l.get("Effects"))
        .is_some_and(|e| {
            e.table_list().iter().any(|ef| ef.get_str("Type").is_some_and(|t| t.eq_ignore_ascii_case("UnderWater01")))
        });
    let build_bones = bp.get("General").and_then(|g| g.get("BuildBones"));
    let build_effect_bones =
        build_bones.and_then(|b| b.get("BuildEffectBones")).map(Value::string_list).unwrap_or_default();
    let build_attach_bone = build_bones
        .and_then(|b| b.get_str("BuildAttachBone"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let lod0_cutoff = display
        .and_then(|d| d.get("Mesh"))
        .and_then(|m| m.get("LODs"))
        .and_then(|l| l.table_list().into_iter().next())
        .and_then(|l| l.get_f64("LODCutoff"))
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(150.0) as f32;
    // Relative names stay bare here (the unit folder is joined by the loader).
    let lods = parse_mesh_lods(display, "");
    let icon_fade_in_zoom = display
        .and_then(|d| d.get("Mesh"))
        .and_then(|m| m.get_f64("IconFadeInZoom"))
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0) as f32;
    UnitDisplayInfo {
        lods,
        icon_fade_in_zoom,
        // The unit id (its script) is set by the renderer, which knows it.
        death: crate::death_fx::parse_death_bp("", bp),
        walk_anim: anim_str("AnimationWalk"),
        idle_anim: anim_str("AnimationIdle"),
        walk_rate,
        max_speed,
        lod0_cutoff,
        death_anims,
        build_anim: anim_str("AnimationBuild"),
        build_rate,
        open_anim: anim_str("AnimationOpen"),
        perm_open_anim: anim_str("AnimationPermOpen"),
        upgrade_anim: anim_str("AnimationUpgrade"),
        activate_anim: anim_str("AnimationActivate"),
        finish_build_anim: anim_str("AnimationFinishBuildLand"),
        land_anim: anim_str("AnimationLand"),
        takeoff_anim: anim_str("AnimationTakeOff"),
        fire_anim: anim_str("AnimationFire"),
        reload_anim: anim_str("AnimationReload"),
        water_anim: anim_str("AnimationWater"),
        surface_anim: anim_str("AnimationSurface"),
        looping_anim: anim_str("LoopingAnimation"),
        build_effect_bones,
        build_attach_bone,
        motion_type,
        has_treads,
        has_hover_fx,
        seabed_bubbles,
        elevation: physics.and_then(|p| p.get_f64("Elevation")).filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0)
            as f32,
        uniform_scale: bp_uniform_scale(bp).unwrap_or(1.0),
        has_uniform_scale: bp_uniform_scale(bp).is_some(),
        mesh_extents: ["MeshExtentsX", "MeshExtentsY", "MeshExtentsZ"]
            .map(|k| physics.and_then(|p| p.get_f64(k)).filter(|v| v.is_finite() && *v > 0.0).map(|v| v as f32)),
        tarmacs: crate::tarmacs::parse_tarmacs(bp),
        weapons: parse_weapon_display_info(bp),
        personal_shield,
        shield_visuals: crate::shield_fx::visuals_from_bp(bp),
        bank_factor: air_f("BankFactor").abs(),
        winged: air.and_then(|a| a.get("Winged")).is_some_and(|v| matches!(v, Value::Bool(true))),
        max_airspeed: air_f("MaxAirspeed").max(0.0),
    }
}

/// Render-side projectile mesh info from a `*_proj.bp` (`Display.UniformScale`,
/// `Display.MeshBlueprint`, `MISSILE` category).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectileDisplayInfo {
    pub uniform_scale: f32,
    pub mesh_blueprint: Option<String>,
    pub missile: bool,
    /// The blueprint names a mesh (`Display.Mesh` or `Display.MeshBlueprint`). FA's Aeon flak
    /// round (`AAAFizz01`) ships an unused `_lod0.scm` next to a blueprint that names none:
    /// it is emitters only and must not be drawn as a mesh.
    pub has_mesh: bool,
}

/// Parses a `ProjectileBlueprint { ... }` file (same pure-data grammar as unit blueprints).
pub fn parse_projectile_blueprint(text: &str) -> Result<Value, String> {
    blueprint::parse_blueprint(&text.replacen("ProjectileBlueprint", "UnitBlueprint", 1))
}

pub fn parse_projectile_display_info(bp: &Value) -> ProjectileDisplayInfo {
    let display = bp.get("Display");
    let uniform_scale =
        display.and_then(|d| d.get_f64("UniformScale")).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0) as f32;
    let mesh_blueprint = display
        .and_then(|d| d.get_str("MeshBlueprint"))
        .map(|s| s.trim().replace('\\', "/").trim_start_matches('/').to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let missile = bp
        .get("Categories")
        .map(Value::string_list)
        .unwrap_or_default()
        .iter()
        .any(|c| c.eq_ignore_ascii_case("MISSILE"));
    let has_mesh = mesh_blueprint.is_some() || display.is_some_and(|d| d.get("Mesh").is_some());
    ProjectileDisplayInfo { uniform_scale, mesh_blueprint, missile, has_mesh }
}

/// Like [`load_unit_scene`] but CPU-poses the mesh with a skeletal clip: `anim` is `walk`, `idle`,
/// or a substring of a `.sca` file name in the unit's folder; `anim_time` is in clip seconds.
pub fn load_unit_scene_posed(
    game_dir: &Path,
    unit_id: &str,
    aspect: f32,
    anim: Option<&str>,
    anim_time: f32,
) -> Result<LoadedScene, String> {
    let unit_id = unit_id.trim();
    if unit_id.is_empty() {
        return Err("Unit ID must not be empty".to_string());
    }

    let gamedata = scd::gamedata_dir(game_dir);
    let units_scd = gamedata.join("units.scd");

    let direct_bp = format!("units/{unit_id}/{unit_id}_unit.bp");
    let (actual_bp_path, bp_bytes) = match scd::read_scd_file_ci(&units_scd, &direct_bp) {
        Ok(found) => found,
        Err(_) => {
            let entries =
                scd::list_scd(&units_scd).map_err(|e| format!("Failed to open {}: {e}", units_scd.display()))?;
            let suffix = format!("/{unit_id}_unit.bp");
            let root_name = format!("{unit_id}_unit.bp");
            let matched = entries
                .iter()
                .find(|entry| {
                    if entry.is_dir {
                        return false;
                    }
                    let norm = entry.name.replace('\\', "/");
                    ends_with_ci(&norm, &suffix) || norm.eq_ignore_ascii_case(&root_name)
                })
                .ok_or_else(|| format!("Unit blueprint '{unit_id}_unit.bp' not found in {}", units_scd.display()))?;
            scd::read_scd_file_ci(&units_scd, &matched.name)
                .map_err(|e| format!("Failed to read blueprint '{}': {e}", matched.name))?
        }
    };

    let bp_text = String::from_utf8_lossy(&bp_bytes);
    let bp = blueprint::parse_blueprint(&bp_text)?;

    let display = bp.get("Display");
    let raw_scale = display.and_then(|d| d.get_f64("UniformScale")).unwrap_or(1.0) as f32;
    let scale = if raw_scale.is_finite() && raw_scale > 0.0 { raw_scale } else { 1.0 };

    let desc = bp.get_str("Description").filter(|s| !s.trim().is_empty()).unwrap_or("Unit");
    let categories = bp.get("Categories").map(Value::string_list).unwrap_or_default();

    let lod0 = display
        .and_then(|d| d.get("Mesh"))
        .and_then(|m| m.get("LODs"))
        .and_then(|lods| lods.table_list().into_iter().next());
    let mesh_name = lod0.and_then(|l| l.get_str("MeshName"));
    let albedo_name = lod0.and_then(|l| l.get_str("AlbedoName"));
    let secondary_name = lod0.and_then(|l| l.get_str("SecondaryName"));

    let norm_bp_path = actual_bp_path.replace('\\', "/");
    let norm_bp_trimmed = norm_bp_path.trim_start_matches('/');
    let base = strip_suffix_ci(norm_bp_trimmed, "_unit.bp").unwrap_or(norm_bp_trimmed);
    let bp_dir = base.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");

    let mut scm_candidates = Vec::with_capacity(2);
    if let Some(name) = mesh_name {
        let resolved = resolve_bp_asset_path(bp_dir, name);
        if !resolved.is_empty() {
            scm_candidates.push(resolved);
        }
    }
    let default_scm = format!("{base}_lod0.scm");
    if !scm_candidates.iter().any(|c| c.eq_ignore_ascii_case(&default_scm)) {
        scm_candidates.push(default_scm);
    }

    let mesh_archives = ["units.scd", "meshes.scd", "props.scd"];
    let scm_bytes = find_asset_in_scds(&gamedata, &mesh_archives, &scm_candidates).ok_or_else(|| {
        format!("Mesh not found for unit '{unit_id}' (tried {:?} in {:?})", scm_candidates, mesh_archives)
    })?;
    let mesh = ScmMesh::parse(&scm_bytes)?;

    let mut albedo_candidates = Vec::with_capacity(2);
    if let Some(name) = albedo_name {
        let resolved = resolve_bp_asset_path(bp_dir, name);
        if !resolved.is_empty() {
            albedo_candidates.push(resolved);
        }
    }
    let default_albedo = format!("{base}_Albedo.dds");
    if !albedo_candidates.iter().any(|c| c.eq_ignore_ascii_case(&default_albedo)) {
        albedo_candidates.push(default_albedo);
    }

    let tex_archives = ["units.scd", "textures.scd", "env.scd"];
    let mut albedo = decode_first_dds(&gamedata, &tex_archives, &albedo_candidates).unwrap_or_else(|| RgbaImage {
        width: 1,
        height: 1,
        pixels: vec![180, 185, 190, 64],
    });

    let mut spec_candidates = Vec::with_capacity(2);
    if let Some(name) = secondary_name {
        let resolved = resolve_bp_asset_path(bp_dir, name);
        if !resolved.is_empty() {
            spec_candidates.push(resolved);
        }
    }
    let default_spec = format!("{base}_SpecTeam.dds");
    if !spec_candidates.iter().any(|c| c.eq_ignore_ascii_case(&default_spec)) {
        spec_candidates.push(default_spec);
    }

    let spec_team = decode_first_dds(&gamedata, &["units.scd"], &spec_candidates);
    let spec_glow = spec_team.as_ref().map(SpecGlowMap::from_spec_team);
    let mut spec_applied = false;
    if let Some(spec_img) = spec_team
        && spec_img.width == albedo.width
        && spec_img.height == albedo.height
    {
        let team_rgb = pick_team_color(&categories, unit_id);
        let pixel_count = (albedo.width as usize * albedo.height as usize)
            .min(albedo.pixels.len() / 4)
            .min(spec_img.pixels.len() / 4);
        for i in 0..pixel_count {
            let mask = (spec_img.pixels[i * 4 + 3] as f32 / 255.0) * 0.85;
            for (c, &team) in team_rgb.iter().enumerate() {
                let base_c = albedo.pixels[i * 4 + c] as f32;
                let team_c = team as f32;
                let blended = base_c + (team_c - base_c) * mask;
                albedo.pixels[i * 4 + c] = blended.round().clamp(0.0, 255.0) as u8;
            }
            // FA SpecTeam.dds G channel = Phong specular intensity.
            let spec_strength = ((spec_img.pixels[i * 4 + 1] as u16 * 180 / 255) + 40).min(255) as u8;
            albedo.pixels[i * 4 + 3] = spec_strength;
        }
        spec_applied = true;
    }

    if !spec_applied {
        let pixel_count = albedo.pixels.len() / 4;
        for i in 0..pixel_count {
            albedo.pixels[i * 4 + 3] = 64;
        }
    }

    let mut title_suffix = String::new();
    let pose = match anim {
        Some(sel) => {
            let info = parse_unit_display_info(&bp);
            let names: Vec<&str> = mesh.bones.iter().map(|b| b.name.as_str()).collect();
            // `+`-separated tokens: `aim:YAW:PITCH[:RECOIL]` (degrees, degrees, 0..1) poses the weapons;
            // anything else picks the clip (`walk`, `idle`, `death`, `open`, `build`, `.sca` substring).
            let mut aim = crate::sca::AimPose::default();
            let mut clip_sel = None;
            for tok in sel.split('+').map(str::trim).filter(|t| !t.is_empty()) {
                if let Some(rest) = tok.strip_prefix("aim") {
                    let v: Vec<f32> = rest
                        .split(':')
                        .filter(|s| !s.is_empty())
                        .map(|s| s.trim().parse::<f32>().map_err(|_| format!("invalid aim value '{s}' in '{tok}'")))
                        .collect::<Result<_, _>>()?;
                    aim.yaw = v.first().copied().unwrap_or(0.0).to_radians();
                    aim.pitch = v.get(1).copied().unwrap_or(0.0).to_radians();
                    aim.recoil = v.get(2).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                    title_suffix.push_str(&format!(
                        " [aim yaw {:.0} pitch {:.0} recoil {:.2}]",
                        aim.yaw.to_degrees(),
                        aim.pitch.to_degrees(),
                        aim.recoil
                    ));
                } else {
                    clip_sel = Some(tok);
                }
            }
            let mut rig = crate::sca::UnitRig::new(mesh.bones.clone(), [0.0; 3], scale);
            let span_raw =
                mesh.bounds.map(|b| (b.max[0] - b.min[0]).abs().max((b.max[2] - b.min[2]).abs())).unwrap_or(1.0);
            apply_weapon_bones(&mut rig, &info.weapons, span_raw);
            let (clip, t, looping) = match clip_sel {
                Some(c) => {
                    let (path, clip) = resolve_unit_clip(&gamedata, bp_dir, unit_id, &info, c)?;
                    let clip = crate::sca::AnimClip::new(clip, &names)
                        .ok_or_else(|| format!("animation '{path}' shares no bones with the unit skeleton"))?;
                    let one_shot = matches!(c.to_ascii_lowercase().as_str(), "death" | "open")
                        || path.to_ascii_lowercase().contains("death");
                    let t = if one_shot {
                        anim_time.clamp(0.0, clip.duration())
                    } else {
                        crate::sca::wrap_anim_time(anim_time, clip.duration())
                    };
                    title_suffix = format!(" [{path} @ {t:.2}s]{title_suffix}");
                    (Some(clip), t, !one_shot)
                }
                None => (None, 0.0, true),
            };
            let local = rig.sample_pose(clip.as_ref(), t, looping);
            Some(rig.palette_from_pose(&local, aim))
        }
        None => None,
    };

    let vertices: Vec<GpuVertex> = mesh
        .vertices
        .iter()
        .map(|v| {
            let p = [v.position[0] * scale, v.position[1] * scale, v.position[2] * scale];
            let (position, normal) = match pose.as_ref().and_then(|pal| pal.get(usize::from(v.bone_indices[0]))) {
                Some(m) => (crate::sca::skin_point(m, p), normalize_or_up(crate::sca::skin_dir(m, v.normal))),
                None => (p, normalize_or_up(v.normal)),
            };
            GpuVertex { position, normal, uv: v.uv0, color: [1.0, 1.0, 1.0, 1.0] }
        })
        .collect();

    let indices: Vec<u32> = mesh.indices.iter().map(|&idx| idx as u32).collect();

    let (bounds_min, bounds_max) = if let Some(b) = &mesh.bounds {
        ([b.min[0] * scale, b.min[1] * scale, b.min[2] * scale], [b.max[0] * scale, b.max[1] * scale, b.max[2] * scale])
    } else if !vertices.is_empty() {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for v in &vertices {
            for axis in 0..3 {
                min[axis] = min[axis].min(v.position[axis]);
                max[axis] = max[axis].max(v.position[axis]);
            }
        }
        (min, max)
    } else {
        ([-1.0, -1.0, -1.0], [1.0, 1.0, 1.0])
    };

    let initial_camera = OrbitCamera::for_bounds(bounds_min, bounds_max, aspect);
    let title = format!("{} — {}{title_suffix}", unit_id.to_uppercase(), desc);

    Ok(LoadedScene {
        title,
        vertices,
        indices,
        overlay_vertices: Vec::new(),
        overlay_indices: Vec::new(),
        albedo,
        spec_glow,
        initial_camera,
        clear_color: [0.055, 0.070, 0.095, 1.0],
        terrain_splat: None,
        water: None,
        sky_cube: None,
        sky_dome: None,
        prop_batches: Vec::new(),
        decal_batches: Vec::new(),
    })
}

pub fn load_map_scene(game_dir: &Path, map_name: &str, aspect: f32) -> Result<LoadedScene, String> {
    let map_files = scenario::find_map(game_dir, map_name)?;
    let meta = scenario::parse_scenario_file(&map_files.scenario_path, &map_files.id)?;
    let markers = map_files
        .save_path
        .as_deref()
        .and_then(|save_path| scenario::parse_save_markers_file(save_path, &meta.armies).ok());

    let scmap_path =
        map_files.scmap_path.as_deref().ok_or_else(|| format!("Map '{}' has no .scmap file", map_files.id))?;
    let scmap = ScMap::parse_file(scmap_path)?;

    let title = if meta.name.trim().is_empty() { meta.id.clone() } else { format!("{} ({})", meta.name, meta.id) };
    Ok(build_map_scene_from_parts(game_dir, title, &scmap, markers.as_ref(), aspect))
}

/// Builds a [`LoadedScene`] from an already-parsed [`ScMap`] and optional [`scenario::SaveMarkers`].
pub fn build_map_scene_from_parts(
    game_dir: &Path,
    title: String,
    scmap: &ScMap,
    markers: Option<&scenario::SaveMarkers>,
    aspect: f32,
) -> LoadedScene {
    let terrain_splat = load_terrain_splat_data(game_dir, scmap);
    let water = load_water_gpu_data(game_dir, scmap);
    let sky_cube = load_sky_cubemap(game_dir, scmap);
    let sky_dome = crate::atmosphere::load_sky_dome(Some(game_dir), scmap);
    let prop_batches = load_map_props(game_dir, scmap);
    let decal_batches = load_map_decals(game_dir, scmap);

    let baked = if terrain_splat.is_some() { None } else { bake_terrain_albedo(game_dir, scmap, 1024) };
    let textured = terrain_splat.is_some() || baked.is_some();
    let (vertices, indices, overlay_vertices, overlay_indices) =
        build_terrain_and_overlay_meshes_opts(scmap, markers, textured, water.is_none());

    let albedo = baked.unwrap_or_else(|| RgbaImage { width: 1, height: 1, pixels: vec![255, 255, 255, 255] });

    let (_, _, avg_h) = scmap.height_stats();
    let focus_y = if scmap.water.has_water { scmap.water.elevation } else { avg_h };
    let initial_camera = OrbitCamera::for_map(scmap.map_width, scmap.map_height, focus_y, aspect);
    let fc = scmap.lighting.fog_color;

    LoadedScene {
        title,
        vertices,
        indices,
        overlay_vertices,
        overlay_indices,
        albedo,
        spec_glow: None,
        initial_camera,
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
    }
}

#[allow(dead_code)]
pub fn build_terrain_mesh(scmap: &ScMap, markers: Option<&scenario::SaveMarkers>) -> (Vec<GpuVertex>, Vec<u32>) {
    let (mut verts, mut idx, ov_v, ov_i) = build_terrain_and_overlay_meshes(scmap, markers, false);
    let base = verts.len() as u32;
    verts.extend(ov_v);
    idx.extend(ov_i.into_iter().map(|i| base + i));
    (verts, idx)
}

/// Builds `(terrain_vertices, terrain_indices, overlay_vertices, overlay_indices)` where
/// water and beacons are placed in the overlay buffer so baked terrain strata textures
/// do not color the water surface.
pub fn build_terrain_and_overlay_meshes(
    scmap: &ScMap,
    markers: Option<&scenario::SaveMarkers>,
    neutral_terrain_tint: bool,
) -> (Vec<GpuVertex>, Vec<u32>, Vec<GpuVertex>, Vec<u32>) {
    build_terrain_and_overlay_meshes_opts(scmap, markers, neutral_terrain_tint, true)
}

/// Variant allowing callers using [`WaterGpuData`] to omit the legacy flat opaque water quad.
pub fn build_terrain_and_overlay_meshes_opts(
    scmap: &ScMap,
    markers: Option<&scenario::SaveMarkers>,
    neutral_terrain_tint: bool,
    include_water_quad: bool,
) -> (Vec<GpuVertex>, Vec<u32>, Vec<GpuVertex>, Vec<u32>) {
    let hm_w = scmap.heightmap_width;
    let hm_h = scmap.heightmap_height;
    if hm_w == 0 || hm_h == 0 {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }

    let step = terrain_mesh_step(scmap);
    let cells_x = hm_w.div_ceil(step);
    let cells_z = hm_h.div_ceil(step);
    let nx = cells_x + 1;
    let nz = cells_z + 1;

    let scale_x = if scmap.map_width > 0.0 { scmap.map_width / hm_w as f32 } else { 1.0 };
    let scale_z = if scmap.map_height > 0.0 { scmap.map_height / hm_h as f32 } else { 1.0 };

    let (min_h, max_h, _) = scmap.height_stats();
    let land_base = if scmap.water.has_water { scmap.water.elevation } else { min_h };
    let deep_floor = if scmap.water.has_water {
        if scmap.water.elevation_abyss < scmap.water.elevation {
            scmap.water.elevation_abyss.min(min_h)
        } else {
            min_h.min(scmap.water.elevation - 10.0)
        }
    } else {
        min_h
    };

    let mut vertices = Vec::with_capacity((nx * nz) as usize);
    let mut indices = Vec::with_capacity((cells_x * cells_z * 6) as usize);
    let mut ov_vertices = Vec::with_capacity(64);
    let mut ov_indices = Vec::with_capacity(64);

    for iz in 0..nz {
        let z = (iz * step).min(hm_h);
        let z_up = z.saturating_sub(step);
        let z_down = (z + step).min(hm_h);
        let wz = z as f32 * scale_z;
        let v_coord = z as f32 / hm_h as f32;

        for ix in 0..nx {
            let x = (ix * step).min(hm_w);
            let x_left = x.saturating_sub(step);
            let x_right = (x + step).min(hm_w);
            let wx = x as f32 * scale_x;
            let u_coord = x as f32 / hm_w as f32;

            let y = scmap.height_at(x, z).unwrap_or(0.0);
            let h_left = scmap.height_at(x_left, z).unwrap_or(y);
            let h_right = scmap.height_at(x_right, z).unwrap_or(y);
            let h_up = scmap.height_at(x, z_up).unwrap_or(y);
            let h_down = scmap.height_at(x, z_down).unwrap_or(y);

            let nx_v = h_left - h_right;
            let ny_v = 2.0 * step as f32;
            let nz_v = h_up - h_down;
            let normal = normalize_or_up([nx_v, ny_v, nz_v]);

            let color = if neutral_terrain_tint {
                [1.0, 1.0, 1.0, 0.08]
            } else {
                terrain_vertex_color(
                    y,
                    normal,
                    scmap.water.has_water,
                    scmap.water.elevation,
                    deep_floor,
                    land_base,
                    max_h,
                )
            };

            vertices.push(GpuVertex { position: [wx, y, wz], normal, uv: [u_coord, v_coord], color });
        }
    }

    for iz in 0..cells_z {
        for ix in 0..cells_x {
            let c00 = iz * nx + ix;
            let c10 = c00 + 1;
            let c01 = (iz + 1) * nx + ix;
            let c11 = c01 + 1;
            indices.extend_from_slice(&[c00, c01, c10, c10, c01, c11]);
        }
    }

    if include_water_quad && scmap.water.has_water {
        let w = if scmap.map_width > 0.0 { scmap.map_width } else { hm_w as f32 };
        let h = if scmap.map_height > 0.0 { scmap.map_height } else { hm_h as f32 };
        let wy = scmap.water.elevation;
        let water_color = [0.09, 0.28, 0.46, 0.80];
        let base_idx = ov_vertices.len() as u32;

        ov_vertices.extend_from_slice(&[
            GpuVertex { position: [0.0, wy, 0.0], normal: [0.0, 1.0, 0.0], uv: [0.0, 0.0], color: water_color },
            GpuVertex { position: [w, wy, 0.0], normal: [0.0, 1.0, 0.0], uv: [1.0, 0.0], color: water_color },
            GpuVertex { position: [0.0, wy, h], normal: [0.0, 1.0, 0.0], uv: [0.0, 1.0], color: water_color },
            GpuVertex { position: [w, wy, h], normal: [0.0, 1.0, 0.0], uv: [1.0, 1.0], color: water_color },
        ]);
        ov_indices.extend_from_slice(&[base_idx, base_idx + 2, base_idx + 1, base_idx + 1, base_idx + 2, base_idx + 3]);
    }

    if let Some(sm) = markers {
        let map_span = scmap.map_width.max(scmap.map_height).max(hm_w.max(hm_h) as f32);
        let radius = (map_span * 0.008).clamp(2.0, 14.0);
        let min_marker_y = if scmap.water.has_water { scmap.water.elevation } else { 0.0 };

        let spawn_color = [0.98, 0.80, 0.16, 0.55];
        for spot in &sm.start_spots {
            let base_y = spot.position[1].max(min_marker_y);
            append_pyramid(
                &mut ov_vertices,
                &mut ov_indices,
                [spot.position[0], base_y, spot.position[2]],
                radius,
                radius * 2.8,
                spawn_color,
            );
        }

        let mass_radius = radius * 0.45;
        let mass_color = [0.22, 0.88, 0.38, 0.40];
        for mass in &sm.mass_points {
            let base_y = mass.position[1].max(min_marker_y);
            append_pyramid(
                &mut ov_vertices,
                &mut ov_indices,
                [mass.position[0], base_y, mass.position[2]],
                mass_radius,
                mass_radius * 2.8,
                mass_color,
            );
        }
    }

    (vertices, indices, ov_vertices, ov_indices)
}

#[inline]
fn sample_rgba_bilinear(img: &RgbaImage, u: f32, v: f32) -> [f32; 4] {
    let w = img.width as i32;
    let h = img.height as i32;
    if w <= 0 || h <= 0 || img.pixels.len() < 4 {
        return [1.0, 1.0, 1.0, 1.0];
    }
    let fx = u.rem_euclid(1.0) * w as f32 - 0.5;
    let fy = v.rem_euclid(1.0) * h as f32 - 0.5;
    let x0 = (fx.floor() as i32).rem_euclid(w) as usize;
    let y0 = (fy.floor() as i32).rem_euclid(h) as usize;
    let x1 = (x0 + 1) % (w as usize);
    let y1 = (y0 + 1) % (h as usize);
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();

    let at = |x: usize, y: usize| -> [f32; 4] {
        let i = (y * (w as usize) + x) * 4;
        [
            img.pixels[i] as f32 / 255.0,
            img.pixels[i + 1] as f32 / 255.0,
            img.pixels[i + 2] as f32 / 255.0,
            img.pixels[i + 3] as f32 / 255.0,
        ]
    };
    let c00 = at(x0, y0);
    let c10 = at(x1, y0);
    let c01 = at(x0, y1);
    let c11 = at(x1, y1);
    let mut out = [0.0_f32; 4];
    for c in 0..4 {
        let a = c00[c] + (c10[c] - c00[c]) * tx;
        let b = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = a + (b - a) * ty;
    }
    out
}

/// Decodes and blends real Forged Alliance `.scmap` terrain strata (`env.scd`) with
/// the embedded texture blend maps (`texturemap0` / `texturemap1`) into an `out_size x out_size` texture.
pub fn bake_terrain_albedo(game_dir: &Path, scmap: &ScMap, out_size: u32) -> Option<RgbaImage> {
    let tt = scmap.terrain_textures.as_ref()?;
    let tm0 = decode_dds_rgba8(&tt.texturemap0_dds).ok()?;
    let tm1 = (!tt.texturemap1_dds.is_empty()).then(|| decode_dds_rgba8(&tt.texturemap1_dds).ok()).flatten();

    let gamedata = scd::gamedata_dir(game_dir);
    let raw_layers: Vec<Option<Vec<u8>>> = tt
        .strata_albedo
        .iter()
        .map(|s| {
            let trimmed = s.path.trim().trim_start_matches('/').replace('\\', "/");
            if trimmed.is_empty() {
                None
            } else {
                find_asset_in_scds(&gamedata, &["env.scd", "textures.scd"], &[trimmed])
            }
        })
        .collect();

    let threads = jobs::default_thread_count();
    let layers: Vec<Option<RgbaImage>> =
        jobs::par_map_ordered(&raw_layers, threads, |_, opt| opt.as_deref().and_then(|b| decode_dds_rgba8(b).ok()));

    layers.first()?.as_ref()?;

    let size = out_size.max(64);
    let map_span = scmap.map_width.max(scmap.map_height).max(256.0);
    // Phase 146: one tile spans `scale` world units, as in `effects/terrain.fx`
    // (`position * TerrainScale * Tile` with the `.scmap` scale as the tile size).
    let tile_repeat = |idx: usize| -> f32 {
        let raw = tt.strata_albedo.get(idx).map(|s| s.scale).unwrap_or(4.0);
        if raw.is_finite() && raw > 0.05 { (map_span / raw).clamp(1.0, 512.0) } else { 32.0 }
    };
    let repeats: Vec<f32> = (0..10).map(tile_repeat).collect();
    let row_indices: Vec<u32> = (0..size).collect();
    let tm1_ref = tm1.as_ref();
    let layers_ref = &layers;
    let repeats_ref = &repeats;

    let rows = jobs::par_map_ordered(&row_indices, threads, |_, &py| {
        let mut row = Vec::with_capacity(size as usize * 4);
        let v = (py as f32 + 0.5) / size as f32;
        for px in 0..size {
            let u = (px as f32 + 0.5) / size as f32;
            let b0 = sample_rgba_bilinear(&tm0, u, v);
            let b1 = tm1_ref.map(|t| sample_rgba_bilinear(t, u, v)).unwrap_or([0.0; 4]);

            let mut rgb = [0.28_f32, 0.34, 0.22];
            if let Some(ref base) = layers_ref[0] {
                let s = sample_rgba_bilinear(base, u * repeats_ref[0], v * repeats_ref[0]);
                rgb = [s[0], s[1], s[2]];
            }
            // Phase 146: FA weights are `saturate(mask * 2 - 1)` (`effects/terrain.fx`).
            for ch in 0..4 {
                if let Some(ref layer) = layers_ref[1 + ch] {
                    let w = crate::terrain_audit::fa_mask(b0[ch]);
                    if w > 0.002 {
                        let s = sample_rgba_bilinear(layer, u * repeats_ref[1 + ch], v * repeats_ref[1 + ch]);
                        for k in 0..3 {
                            rgb[k] = rgb[k] + (s[k] - rgb[k]) * w;
                        }
                    }
                }
            }
            for ch in 0..4 {
                if let Some(ref layer) = layers_ref[5 + ch] {
                    let w = crate::terrain_audit::fa_mask(b1[ch]);
                    if w > 0.002 {
                        let s = sample_rgba_bilinear(layer, u * repeats_ref[5 + ch], v * repeats_ref[5 + ch]);
                        for k in 0..3 {
                            rgb[k] = rgb[k] + (s[k] - rgb[k]) * w;
                        }
                    }
                }
            }
            if let Some(ref mac) = layers_ref[9] {
                // FA's upper layer: `lerp(albedo.rgb, upper.rgb, upper.a)` at its own scale.
                let s = sample_rgba_bilinear(mac, u * repeats_ref[9], v * repeats_ref[9]);
                for k in 0..3 {
                    rgb[k] = rgb[k] + (s[k] - rgb[k]) * s[3];
                }
            }

            row.push((rgb[0] * 255.0).round().clamp(0.0, 255.0) as u8);
            row.push((rgb[1] * 255.0).round().clamp(0.0, 255.0) as u8);
            row.push((rgb[2] * 255.0).round().clamp(0.0, 255.0) as u8);
            row.push(255);
        }
        row
    });

    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for row in rows {
        pixels.extend_from_slice(&row);
    }
    Some(RgbaImage { width: size, height: size, pixels })
}

/// Loads `{unit_id}_Albedo.dds` + `{unit_id}_SpecTeam.dds` from `units.scd` and packs
/// `(r, g, b, team_mask)` into one RGBA8 texture for hardware-instanced team-colored units.
#[allow(dead_code)]
pub fn load_unit_albedo_and_team_mask(game_dir: &Path, unit_id: &str) -> Option<RgbaImage> {
    let gamedata = scd::gamedata_dir(game_dir);
    let albedo_paths =
        [format!("units/{unit_id}/{unit_id}_Albedo.dds"), format!("units/{unit_id}/{unit_id}_albedo.dds")];
    let albedo = decode_first_dds(&gamedata, &["units.scd", "textures.scd"], &albedo_paths)?;
    let spec_paths =
        [format!("units/{unit_id}/{unit_id}_SpecTeam.dds"), format!("units/{unit_id}/{unit_id}_specteam.dds")];
    let spec = decode_first_dds(&gamedata, &["units.scd"], &spec_paths);
    Some(pack_albedo_team_mask(albedo, spec.as_ref()))
}

/// Phase 140: FA unit shader family of an art id. FA's own units name their `ShaderName` by
/// faction (`Unit` UEF, `Insect` Cybran, `Aeon`, `Seraphim`), which follows the id's second
/// letter (`uel0201`, `url0107`, `ual0201`, `xsl0201`); other art uses `Unit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderFamily {
    Unit,
    Insect,
    Aeon,
    Seraphim,
}

pub fn shader_family(art_id: &str) -> ShaderFamily {
    let b = art_id.as_bytes();
    let fa_like = b.len() == 7
        && matches!(b[0].to_ascii_lowercase(), b'u' | b'x' | b'd')
        && b[3..].iter().all(u8::is_ascii_digit);
    match (fa_like, b.get(1).map(u8::to_ascii_lowercase)) {
        (true, Some(b'r')) => ShaderFamily::Insect,
        (true, Some(b'a')) => ShaderFamily::Aeon,
        (true, Some(b's')) => ShaderFamily::Seraphim,
        _ => ShaderFamily::Unit,
    }
}

/// Phase 140: FA's Seraphim shader (`UnitFalloffPS`, effects/mesh.fx) adds two terms on top of
/// the lit albedo that farust's unit shader has no textures for: the falloff ramp
/// (`falloff_seraphim_lookup.dds`, white where the surface faces the camera) weighted by the
/// albedo alpha, and the `<seraphim>` environment cube (linear mean ≈ 0.1) weighted by
/// `SpecTeam.r`. Both are baked into the albedo (linear light) so Seraphim units are not drawn
/// as black silhouettes.
pub const SERAPHIM_FALLOFF: f32 = 0.85;
pub const SERAPHIM_ENV: f32 = 0.10;

/// [`pack_albedo_team_mask`] for a unit's art, with the Seraphim terms baked in first.
pub fn pack_unit_albedo(mut albedo: RgbaImage, spec: Option<&RgbaImage>, art_id: &str) -> RgbaImage {
    if shader_family(art_id) == ShaderFamily::Seraphim {
        bake_seraphim_falloff(&mut albedo, spec);
    }
    pack_albedo_team_mask(albedo, spec)
}

fn bake_seraphim_falloff(albedo: &mut RgbaImage, spec: Option<&RgbaImage>) {
    let to_lin = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let to_srgb8 = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        (s * 255.0).round() as u8
    };
    let n = (albedo.width as usize * albedo.height as usize).min(albedo.pixels.len() / 4);
    for i in 0..n {
        let refl = spec
            .filter(|sp| sp.width > 0 && sp.height > 0)
            .map(|sp| {
                let x = i % albedo.width as usize;
                let y = i / albedo.width as usize;
                let sx = (x * sp.width as usize / albedo.width as usize).min(sp.width as usize - 1);
                let sy = (y * sp.height as usize / albedo.height as usize).min(sp.height as usize - 1);
                f32::from(sp.pixels[(sy * sp.width as usize + sx) * 4]) / 255.0
            })
            .unwrap_or(0.0);
        let ramp = f32::from(albedo.pixels[i * 4 + 3]) / 255.0;
        let add = SERAPHIM_FALLOFF * ramp + SERAPHIM_ENV * refl;
        for k in 0..3 {
            albedo.pixels[i * 4 + k] = to_srgb8(to_lin(albedo.pixels[i * 4 + k]) + add);
        }
    }
}

/// Packs `(albedo.rgb, spec_team.a)` into one RGBA8 image (nearest-resampled team mask).
pub fn pack_albedo_team_mask(mut albedo: RgbaImage, spec: Option<&RgbaImage>) -> RgbaImage {
    let n = (albedo.width as usize * albedo.height as usize).min(albedo.pixels.len() / 4);
    if let Some(sp) = spec
        && sp.width > 0
        && sp.height > 0
    {
        for i in 0..n {
            let x = i % albedo.width as usize;
            let y = i / albedo.width as usize;
            let sx = (x * sp.width as usize / albedo.width as usize).min(sp.width as usize - 1);
            let sy = (y * sp.height as usize / albedo.height as usize).min(sp.height as usize - 1);
            let si = (sy * sp.width as usize + sx) * 4;
            albedo.pixels[i * 4 + 3] = sp.pixels[si + 3];
        }
    } else {
        for i in 0..n {
            albedo.pixels[i * 4 + 3] = 72;
        }
    }
    albedo
}

fn normalize_tangent_normal_image(mut img: RgbaImage) -> RgbaImage {
    let px_count = img.pixels.len() / 4;
    if px_count == 0 {
        return RgbaImage { width: 4, height: 4, pixels: [128u8, 128, 255, 255].repeat(16) };
    }
    let sample_step = (px_count / 64).max(1);
    let mut sum_b: u64 = 0;
    let mut samples: u64 = 0;
    for i in (0..px_count).step_by(sample_step) {
        sum_b += u64::from(img.pixels[i * 4 + 2]);
        samples += 1;
    }
    let avg_b = sum_b / samples.max(1);
    if avg_b < 80 {
        // FA DXT5/DXT3 normal map convention stores tangent X in Alpha and Y in Green.
        for px in img.pixels.as_chunks_mut::<4>().0 {
            let nx = (f32::from(px[3]) / 255.0) * 2.0 - 1.0;
            let ny = (f32::from(px[1]) / 255.0) * 2.0 - 1.0;
            let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
            px[0] = ((nx * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[1] = ((ny * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[2] = ((nz * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
    } else {
        for px in img.pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    img
}

/// Loads all 10 albedo strata, 9 normal strata, and blend maps (`texturemap0`/`texturemap1`)
/// for hardware GPU splatting.
pub fn load_terrain_splat_data(game_dir: &Path, scmap: &ScMap) -> Option<TerrainSplatData> {
    let tt = scmap.terrain_textures.as_ref()?;
    let tm0 = decode_dds_rgba8(&tt.texturemap0_dds).ok()?;
    let tm1 = (!tt.texturemap1_dds.is_empty())
        .then(|| decode_dds_rgba8(&tt.texturemap1_dds).ok())
        .flatten()
        .unwrap_or_else(|| RgbaImage { width: 1, height: 1, pixels: vec![0, 0, 0, 0] });

    let gamedata = scd::gamedata_dir(game_dir);
    let mut raw_paths = Vec::with_capacity(19);
    for s in tt.strata_albedo.iter().take(10) {
        let p = s.path.trim().trim_start_matches('/').replace('\\', "/");
        raw_paths.push((false, p));
    }
    while raw_paths.len() < 10 {
        raw_paths.push((false, String::new()));
    }
    for s in tt.strata_normal.iter().take(9) {
        let p = s.path.trim().trim_start_matches('/').replace('\\', "/");
        raw_paths.push((true, p));
    }
    while raw_paths.len() < 19 {
        raw_paths.push((true, String::new()));
    }

    let threads = jobs::default_thread_count();
    let decoded: Vec<Option<RgbaImage>> = jobs::par_map_ordered(&raw_paths, threads, |_, (is_n, p)| {
        if p.is_empty() {
            return None;
        }
        let bytes = find_asset_in_scds(&gamedata, &["env.scd", "textures.scd"], std::slice::from_ref(p))?;
        let img = decode_dds_rgba8(&bytes).ok()?;
        if *is_n {
            Some(resize_rgba_bilinear(&normalize_tangent_normal_image(img), 256, 256))
        } else {
            Some(resize_rgba_bilinear(&img, 512, 512))
        }
    });

    decoded[0].as_ref()?;

    let neutral_albedo = RgbaImage { width: 512, height: 512, pixels: [128u8, 128, 128, 255].repeat(512 * 512) };
    let neutral_normal = RgbaImage { width: 256, height: 256, pixels: [128u8, 128, 255, 255].repeat(256 * 256) };

    let mut strata_albedo = Vec::with_capacity(10);
    let mut albedo_scales = [0.0_f32; 10];
    let mut albedo_active = [0u32; 10];
    for i in 0..10 {
        if let Some(ref img) = decoded[i] {
            strata_albedo.push(img.clone());
            let raw = tt.strata_albedo.get(i).map(|s| s.scale).unwrap_or(4.0);
            albedo_scales[i] = if raw.is_finite() && raw > 0.05 { raw } else { 4.0 };
            albedo_active[i] = 1;
        } else {
            strata_albedo.push(neutral_albedo.clone());
        }
    }

    let mut strata_normal = Vec::with_capacity(9);
    let mut normal_scales = [0.0_f32; 9];
    let mut normal_active = [0u32; 9];
    for i in 0..9 {
        if let Some(ref img) = decoded[10 + i] {
            strata_normal.push(img.clone());
            let raw = tt.strata_normal.get(i).map(|s| s.scale).unwrap_or(4.0);
            normal_scales[i] = if raw.is_finite() && raw > 0.05 { raw } else { 4.0 };
            normal_active[i] = 1;
        } else {
            strata_normal.push(neutral_normal.clone());
        }
    }

    let mw = if scmap.map_width > 0.0 { scmap.map_width } else { scmap.heightmap_width.max(1) as f32 };
    let mh = if scmap.map_height > 0.0 { scmap.map_height } else { scmap.heightmap_height.max(1) as f32 };

    Some(TerrainSplatData {
        tm0,
        tm1,
        strata_albedo,
        strata_normal,
        albedo_scales,
        albedo_active,
        normal_scales,
        normal_active,
        lighting: scmap.lighting.clone(),
        technique: crate::terrain_audit::technique_for(&scmap.terrain_shader),
        map_size: [mw, mh],
        water_elevation: if scmap.water.has_water { scmap.water.elevation } else { -1000.0 },
        water_deep: scmap.water.elevation_deep,
        water_abyss: scmap.water.elevation_abyss,
    })
}

/// Builds a depth-encoded water mesh plus real wave normal & water color ramp textures from `.scmap`.
pub fn load_water_gpu_data(game_dir: &Path, scmap: &ScMap) -> Option<WaterGpuData> {
    if !scmap.water.has_water || scmap.heightmap_width == 0 || scmap.heightmap_height == 0 {
        return None;
    }
    let mw = if scmap.map_width > 0.0 { scmap.map_width } else { scmap.heightmap_width as f32 };
    let mh = if scmap.map_height > 0.0 { scmap.map_height } else { scmap.heightmap_height as f32 };
    let grid_n = 128u32;
    let nx = grid_n + 1;
    let elev = scmap.water.elevation;

    let mut vertices = Vec::with_capacity((nx * nx) as usize);
    let mut depths = Vec::with_capacity((nx * nx) as usize);
    for iz in 0..nx {
        let v = iz as f32 / grid_n as f32;
        let wz = v * mh;
        let hz = (v * scmap.heightmap_height as f32).round().clamp(0.0, scmap.heightmap_height as f32) as u32;
        for ix in 0..nx {
            let u = ix as f32 / grid_n as f32;
            let wx = u * mw;
            let hx = (u * scmap.heightmap_width as f32).round().clamp(0.0, scmap.heightmap_width as f32) as u32;
            let h = scmap.height_at(hx, hz).unwrap_or(elev);
            let depth = (elev - h).max(0.0);
            depths.push(elev - h);
            vertices.push(GpuVertex {
                position: [wx, elev, wz],
                normal: [0.0, 1.0, 0.0],
                uv: [u, v],
                color: [depth, 0.0, 0.0, 1.0],
            });
        }
    }
    let mut indices = Vec::with_capacity((grid_n * grid_n * 6) as usize);
    for iz in 0..grid_n {
        for ix in 0..grid_n {
            let c00 = (iz * nx + ix) as usize;
            let c10 = c00 + 1;
            let c01 = c00 + nx as usize;
            let c11 = c01 + 1;
            if depths[c00] > -2.0 || depths[c10] > -2.0 || depths[c01] > -2.0 || depths[c11] > -2.0 {
                indices.extend_from_slice(&[c00 as u32, c01 as u32, c10 as u32, c10 as u32, c01 as u32, c11 as u32]);
            }
        }
    }

    let gamedata = scd::gamedata_dir(game_dir);
    let wp = scmap.terrain_textures.as_ref().map(|t| &t.water_params);
    let wave_candidates: Vec<String> = wp
        .and_then(|w| w.wave_textures.first())
        .map(|s| vec![s.trim().trim_start_matches('/').replace('\\', "/"), "textures/engine/waves.dds".to_string()])
        .unwrap_or_else(|| vec!["textures/engine/waves.dds".to_string()]);
    let waves_normal = decode_first_dds(&gamedata, &["textures.scd", "env.scd"], &wave_candidates)
        .map(normalize_tangent_normal_image)
        .unwrap_or_else(|| RgbaImage { width: 4, height: 4, pixels: [128u8, 128, 255, 255].repeat(16) });

    let ramp_candidates: Vec<String> = wp
        .map(|w| {
            vec![
                w.water_ramp.trim().trim_start_matches('/').replace('\\', "/"),
                "textures/engine/waterramp_eg.dds".to_string(),
            ]
        })
        .unwrap_or_else(|| vec!["textures/engine/waterramp_eg.dds".to_string()]);
    let water_ramp =
        decode_first_dds(&gamedata, &["textures.scd", "env.scd"], &ramp_candidates).unwrap_or_else(|| RgbaImage {
            width: 4,
            height: 1,
            pixels: vec![62, 132, 148, 255, 36, 98, 128, 255, 18, 62, 98, 255, 10, 36, 68, 255],
        });

    Some(WaterGpuData {
        vertices,
        indices,
        waves_normal,
        water_ramp,
        fresnel_bias: wp.map(|w| w.fresnel_bias).unwrap_or(0.06),
        fresnel_power: wp.map(|w| w.fresnel_power).unwrap_or(1.8),
        surface_color: wp.map(|w| w.surface_color).unwrap_or([0.06, 0.09, 0.12]),
        ext: load_water_ext(&gamedata, scmap),
    })
}

/// Decodes the map's 6-face sky cubemap (`sky_cubemap_path` or `<default>` cubemap) from `textures.scd`.
pub fn load_sky_cubemap(game_dir: &Path, scmap: &ScMap) -> Option<[RgbaImage; 6]> {
    let gamedata = scd::gamedata_dir(game_dir);
    let mut candidates = Vec::new();
    let sky = scmap.sky_cubemap_path.trim().trim_start_matches('/').replace('\\', "/");
    if !sky.is_empty() {
        candidates.push(sky);
    }
    for (_, p) in &scmap.cubemaps {
        let trimmed = p.trim().trim_start_matches('/').replace('\\', "/");
        if !trimmed.is_empty() {
            candidates.push(trimmed);
        }
    }
    let bytes = find_asset_in_scds(&gamedata, &["textures.scd", "env.scd"], &candidates)?;
    decode_dds_cubemap_rgba8(&bytes).ok()
}

fn resolve_rel_vfs_path(base_dir: &str, raw: &str) -> String {
    let norm = raw.trim().replace('\\', "/");
    if norm.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = if norm.starts_with('/') {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect()
    };
    for seg in norm.trim_start_matches('/').split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    parts.join("/")
}

#[allow(dead_code)]
/// Heightmap samples between two vertices of the drawn terrain mesh (1 up to 512 samples per
/// edge, 2 on 20 km maps, 4 on 40 km, 8 on 81 km).
pub(crate) fn terrain_mesh_step(scmap: &ScMap) -> u32 {
    (scmap.heightmap_width.max(scmap.heightmap_height) / 512).max(1)
}

/// Phase 139: height of the drawn terrain mesh ([`build_terrain_and_overlay_meshes_opts`]: its
/// grid step and its `c10`-`c01` triangle diagonal) at world `(wx, wz)`, no water. Units, wrecks
/// and props are placed on this surface so they touch the terrain the player sees; the bilinear
/// heightmap ([`sample_scmap_height`]) differs by up to several units where the mesh is coarser.
pub(crate) fn sample_terrain_mesh_height(scmap: &ScMap, wx: f32, wz: f32) -> f32 {
    let (hw, hh) = (scmap.heightmap_width, scmap.heightmap_height);
    if hw == 0 || hh == 0 {
        return 0.0;
    }
    let step = terrain_mesh_step(scmap);
    let sx = if scmap.map_width > 0.0 { scmap.map_width / hw as f32 } else { 1.0 };
    let sz = if scmap.map_height > 0.0 { scmap.map_height / hh as f32 } else { 1.0 };
    let gx = (wx / sx).clamp(0.0, hw as f32);
    let gz = (wz / sz).clamp(0.0, hh as f32);
    let cx = ((gx / step as f32).floor() as u32).min(hw.div_ceil(step) - 1);
    let cz = ((gz / step as f32).floor() as u32).min(hh.div_ceil(step) - 1);
    let (x0, z0) = ((cx * step).min(hw), (cz * step).min(hh));
    let (x1, z1) = (((cx + 1) * step).min(hw), ((cz + 1) * step).min(hh));
    let h = |x: u32, z: u32| scmap.height_at(x, z).unwrap_or(0.0);
    let fx = if x1 > x0 { ((gx - x0 as f32) / (x1 - x0) as f32).clamp(0.0, 1.0) } else { 0.0 };
    let fz = if z1 > z0 { ((gz - z0 as f32) / (z1 - z0) as f32).clamp(0.0, 1.0) } else { 0.0 };
    // Cell triangles (c00, c01, c10) and (c10, c01, c11).
    if fx + fz <= 1.0 {
        let h00 = h(x0, z0);
        h00 + (h(x1, z0) - h00) * fx + (h(x0, z1) - h00) * fz
    } else {
        let h11 = h(x1, z1);
        h11 + (h(x0, z1) - h11) * (1.0 - fx) + (h(x1, z0) - h11) * (1.0 - fz)
    }
}

pub(crate) fn sample_scmap_height(scmap: &ScMap, wx: f32, wz: f32) -> f32 {
    let hm_w = scmap.heightmap_width;
    let hm_h = scmap.heightmap_height;
    if hm_w == 0 || hm_h == 0 {
        return 0.0;
    }
    let mw = if scmap.map_width > 0.0 { scmap.map_width } else { hm_w as f32 };
    let mh = if scmap.map_height > 0.0 { scmap.map_height } else { hm_h as f32 };
    let gx = ((wx / mw) * hm_w as f32).clamp(0.0, hm_w as f32);
    let gz = ((wz / mh) * hm_h as f32).clamp(0.0, hm_h as f32);
    let x0 = (gx.floor() as u32).min(hm_w);
    let z0 = (gz.floor() as u32).min(hm_h);
    let x1 = (x0 + 1).min(hm_w);
    let z1 = (z0 + 1).min(hm_h);
    let tx = (gx - x0 as f32).clamp(0.0, 1.0);
    let tz = (gz - z0 as f32).clamp(0.0, 1.0);

    let h00 = scmap.height_at(x0, z0).unwrap_or(0.0);
    let h10 = scmap.height_at(x1, z0).unwrap_or(h00);
    let h01 = scmap.height_at(x0, z1).unwrap_or(h00);
    let h11 = scmap.height_at(x1, z1).unwrap_or(h00);

    let h0 = h00 + (h10 - h00) * tx;
    let h1 = h01 + (h11 - h01) * tx;
    h0 + (h1 - h0) * tz
}

#[allow(dead_code)]
pub(crate) fn sample_scmap_normal(scmap: &ScMap, wx: f32, wz: f32) -> [f32; 3] {
    let hm_w = scmap.heightmap_width;
    let hm_h = scmap.heightmap_height;
    if hm_w == 0 || hm_h == 0 {
        return [0.0, 1.0, 0.0];
    }
    let mw = if scmap.map_width > 0.0 { scmap.map_width } else { hm_w as f32 };
    let mh = if scmap.map_height > 0.0 { scmap.map_height } else { hm_h as f32 };
    let eps_x = (mw / hm_w as f32).clamp(0.25, 2.0);
    let eps_z = (mh / hm_h as f32).clamp(0.25, 2.0);

    let x_l = (wx - eps_x).clamp(0.0, mw);
    let x_r = (wx + eps_x).clamp(0.0, mw);
    let z_d = (wz - eps_z).clamp(0.0, mh);
    let z_u = (wz + eps_z).clamp(0.0, mh);

    let dx = (x_r - x_l).max(1e-4);
    let dz = (z_u - z_d).max(1e-4);
    let dh_dx = (sample_scmap_height(scmap, x_r, wz) - sample_scmap_height(scmap, x_l, wz)) / dx;
    let dh_dz = (sample_scmap_height(scmap, wx, z_u) - sample_scmap_height(scmap, wx, z_d)) / dz;
    normalize_or_up([-dh_dx, 1.0, -dh_dz])
}

/// The vertex alpha of a map decal with FA LOD cutoff `cutoff_lod` (m from the eye): the decal
/// shader reads a negative alpha as a map decal and its cutoff, and fades the decal out over
/// the cutoff's ±10 % band; a decal without a usable cutoff gets one no camera reaches.
pub fn decal_lod_alpha(cutoff_lod: f32) -> f32 {
    if cutoff_lod.is_finite() && cutoff_lod > 1.0 { -cutoff_lod } else { -NO_DECAL_CUTOFF }
}

/// The cutoff of a map decal without one (`cutoff_lod` 0 or unusable): beyond any camera.
pub const NO_DECAL_CUTOFF: f32 = 1.0e7;

/// Loads terrain-draped albedo decals from `scmap`, grouped by texture path (top 24 by count),
/// subdivided into `2x2` terrain-sampled quads lifted `+0.08m` above the terrain.
#[allow(dead_code)]
pub fn load_map_decals(game_dir: &Path, scmap: &ScMap) -> Vec<DecalBatch> {
    let Some(ref tt) = scmap.terrain_textures else {
        return Vec::new();
    };
    if tt.decals.is_empty() {
        return Vec::new();
    }

    let mut grouped: BTreeMap<String, (String, Vec<&ScMapDecal>)> = BTreeMap::new();
    for d in &tt.decals {
        if !d.position[0].is_finite()
            || !d.position[2].is_finite()
            || !d.scale[0].is_finite()
            || !d.scale[2].is_finite()
            || d.scale[0] <= 0.01
            || d.scale[2] <= 0.01
        {
            continue;
        }
        let Some(raw_tex) = d.textures.iter().map(|s| s.trim()).find(|s| !s.is_empty()) else {
            continue;
        };
        let tex_norm = raw_tex.trim_start_matches(['/', '\\']).replace('\\', "/");
        if tex_norm.is_empty() {
            continue;
        }
        let is_albedo =
            d.decal_type == 1 || ends_with_ci(&tex_norm, "_albedo.dds") || !ends_with_ci(&tex_norm, "_normals.dds");
        if !is_albedo {
            continue;
        }
        grouped.entry(tex_norm.to_ascii_lowercase()).or_insert_with(|| (tex_norm, Vec::new())).1.push(d);
    }

    let mut groups: Vec<(String, Vec<&ScMapDecal>)> = grouped.into_values().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    groups.truncate(24);

    let gamedata = scd::gamedata_dir(game_dir);
    let threads = jobs::default_thread_count();
    let built = jobs::par_map_ordered(&groups, threads, |_, (tex_path, decals)| -> Option<DecalBatch> {
        let albedo = decode_first_dds(&gamedata, &["env.scd", "textures.scd"], std::slice::from_ref(tex_path));
        let mut vertices = Vec::with_capacity(decals.len() * 9);
        let mut indices = Vec::with_capacity(decals.len() * 24);

        for d in decals {
            let yaw = if d.rotation[1].is_finite() { d.rotation[1] } else { 0.0 };
            let (sy, cy) = yaw.sin_cos();
            let cx = d.position[0];
            let cz = d.position[2];
            let sx = d.scale[0];
            let sz = d.scale[2];

            let Ok(base) = u32::try_from(vertices.len()) else {
                break;
            };
            let alpha = decal_lod_alpha(d.cutoff_lod);
            for iz in 0..3u32 {
                let v = iz as f32 * 0.5;
                let lz = (v - 0.5) * sz;
                for ix in 0..3u32 {
                    let u = ix as f32 * 0.5;
                    let lx = (u - 0.5) * sx;
                    let wx = cx + lx * cy + lz * sy;
                    let wz = cz - lx * sy + lz * cy;
                    let wy = sample_scmap_height(scmap, wx, wz) + 0.08;
                    let normal = sample_scmap_normal(scmap, wx, wz);
                    vertices.push(GpuVertex {
                        position: [wx, wy, wz],
                        normal,
                        uv: [u, v],
                        color: [1.0, 1.0, 1.0, alpha],
                    });
                }
            }
            for iz in 0..2u32 {
                for ix in 0..2u32 {
                    let c00 = base + iz * 3 + ix;
                    let c10 = c00 + 1;
                    let c01 = c00 + 3;
                    let c11 = c01 + 1;
                    indices.extend_from_slice(&[c00, c01, c10, c10, c01, c11]);
                }
            }
        }

        if vertices.is_empty() || indices.is_empty() {
            return None;
        }
        Some(DecalBatch { label: tex_path.clone(), vertices, indices, albedo })
    });

    built.into_iter().flatten().collect()
}

struct PropChunk<'a> {
    chunk_idx: usize,
    refs: Vec<&'a ScMapProp>,
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
}

fn partition_prop_chunks<'a>(refs: &[&'a ScMapProp], map_width: f32, map_height: f32) -> Vec<PropChunk<'a>> {
    let mw = map_width.max(1.0);
    let mh = map_height.max(1.0);
    let mut buckets: [Vec<&'a ScMapProp>; 64] = std::array::from_fn(|_| Vec::new());

    for &p in refs {
        if !p.position[0].is_finite() || !p.position[1].is_finite() || !p.position[2].is_finite() {
            continue;
        }
        let cx = ((p.position[0] / mw) * 8.0).floor().clamp(0.0, 7.0) as usize;
        let cz = ((p.position[2] / mh) * 8.0).floor().clamp(0.0, 7.0) as usize;
        buckets[cz * 8 + cx].push(p);
    }

    let mut chunks = Vec::new();
    for (chunk_idx, chunk_refs) in buckets.into_iter().enumerate() {
        if chunk_refs.is_empty() {
            continue;
        }
        let mut min_p = [f32::INFINITY; 3];
        let mut max_p = [f32::NEG_INFINITY; 3];
        for p in &chunk_refs {
            min_p[0] = min_p[0].min(p.position[0]);
            min_p[1] = min_p[1].min(p.position[1]);
            min_p[2] = min_p[2].min(p.position[2]);
            max_p[0] = max_p[0].max(p.position[0]);
            max_p[1] = max_p[1].max(p.position[1]);
            max_p[2] = max_p[2].max(p.position[2]);
        }
        chunks.push(PropChunk {
            chunk_idx,
            refs: chunk_refs,
            bounds_min: [min_p[0] - 8.0, min_p[1] - 4.0, min_p[2] - 8.0],
            bounds_max: [max_p[0] + 8.0, max_p[1] + 18.0, max_p[2] + 8.0],
        });
    }
    chunks
}

/// Loads unique `.scmap` prop meshes & textures from `env.scd` and builds spatially chunked
/// (`8x8` world XZ grid) hardware-instanced batches with world-space AABBs.
pub fn load_map_props(game_dir: &Path, scmap: &ScMap) -> Vec<PropMeshBatch> {
    let Some(ref tt) = scmap.terrain_textures else {
        return Vec::new();
    };
    if tt.props.is_empty() {
        return Vec::new();
    }
    let mut grouped: BTreeMap<String, (String, Vec<&ScMapProp>)> = BTreeMap::new();
    for p in &tt.props {
        let clean = p.blueprint_path.trim().trim_start_matches('/').replace('\\', "/");
        if clean.is_empty() {
            continue;
        }
        grouped.entry(clean.to_ascii_lowercase()).or_insert_with(|| (clean, Vec::new())).1.push(p);
    }

    let mw = if scmap.map_width > 0.0 { scmap.map_width } else { scmap.heightmap_width.max(1) as f32 };
    let mh = if scmap.map_height > 0.0 { scmap.map_height } else { scmap.heightmap_height.max(1) as f32 };

    let entries: Vec<(String, Vec<&ScMapProp>)> = grouped.into_values().collect();
    let gamedata = scd::gamedata_dir(game_dir);
    let env_scd = gamedata.join("env.scd");
    let threads = jobs::default_thread_count();

    let built = jobs::par_map_ordered(&entries, threads, |_, (bp_rel, refs)| -> Vec<PropMeshBatch> {
        let Ok((actual_bp, bp_bytes)) = scd::read_scd_file_ci(&env_scd, bp_rel) else {
            return Vec::new();
        };
        let bp_text = String::from_utf8_lossy(&bp_bytes);
        let Ok(root) = blueprint::parse_prop_blueprint(&bp_text) else {
            return Vec::new();
        };

        let display = root.get("Display");
        let uniform_scale = display.and_then(|d| d.get_f64("UniformScale")).unwrap_or(1.0) as f32;
        let lod0 = display
            .and_then(|d| d.get("Mesh"))
            .and_then(|m| m.get("LODs"))
            .and_then(|l| l.table_list().into_iter().next());
        let lod0_tbl_cutoff =
            lod0.and_then(|l| l.get_f64("LODCutoff")).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0) as f32;

        let bp_norm = actual_bp.replace('\\', "/");
        let bp_dir = bp_norm.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let base_stem =
            strip_suffix_ci(&bp_norm, "_prop.bp").or_else(|| strip_suffix_ci(&bp_norm, ".bp")).unwrap_or(&bp_norm);

        let mut mesh_cands = Vec::new();
        if let Some(mname) = lod0.and_then(|l| l.get_str("MeshName")) {
            let p = resolve_rel_vfs_path(bp_dir, mname);
            if !p.is_empty() {
                mesh_cands.push(p);
            }
        }
        mesh_cands.push(format!("{base_stem}_lod0.scm"));
        let lod1_fallback = mesh_cands.len();
        mesh_cands.push(format!("{base_stem}_lod1.scm"));

        // Which candidate LOD0 came from: the `_lod1.scm` fallback leaves no coarser levels.
        let mut lod0_is_lod1 = false;
        let Some(scm_bytes) = mesh_cands.iter().enumerate().find_map(|(i, c)| {
            let b = find_asset_in_scds(&gamedata, &["env.scd"], std::slice::from_ref(c))?;
            lod0_is_lod1 = i == lod1_fallback;
            Some(b)
        }) else {
            return Vec::new();
        };
        let Ok(mesh) = ScmMesh::parse(&scm_bytes) else {
            return Vec::new();
        };
        if mesh.vertices.is_empty() || mesh.indices.is_empty() {
            return Vec::new();
        }

        let mut alb_cands = Vec::new();
        if let Some(aname) = lod0.and_then(|l| l.get_str("AlbedoName")) {
            let p = resolve_rel_vfs_path(bp_dir, aname);
            if !p.is_empty() {
                alb_cands.push(p);
            }
        }
        alb_cands.push(format!("{base_stem}_albedo.dds"));
        let albedo = decode_first_dds(&gamedata, &["env.scd", "textures.scd"], &alb_cands);

        let shader_name = lod0.and_then(|l| l.get_str("ShaderName")).unwrap_or("");
        let alpha_cutout =
            shader_name.to_ascii_lowercase().contains("alpha") || bp_norm.to_ascii_lowercase().contains("tree");

        let vertices: Vec<GpuVertex> = mesh
            .vertices
            .iter()
            .map(|v| GpuVertex {
                position: [v.position[0] * uniform_scale, v.position[1] * uniform_scale, v.position[2] * uniform_scale],
                normal: normalize_or_up(v.normal),
                uv: v.uv0,
                color: [1.0, 1.0, 1.0, 0.2],
            })
            .collect();
        let indices: Vec<u32> = mesh.indices.iter().map(|&i| u32::from(i)).collect();

        let use_tex = if albedo.is_some() { 1.0 } else { 0.0 };
        let cut = if alpha_cutout { 1.0 } else { 0.0 };

        // Phase 77: the blueprint's coarser LODs (FA trees: a lighter LOD1 and a top-down
        // impostor card at LOD2/3), each with its own albedo when it names one.
        let specs = parse_mesh_lods(display, bp_dir);
        let mut lods = Vec::new();
        if !lod0_is_lod1 {
            for (level, spec) in specs.iter().enumerate().skip(1).take(crate::gpu_cull::MAX_LODS - 1) {
                let mut cands = Vec::new();
                cands.extend(spec.mesh.clone());
                cands.push(format!("{base_stem}_lod{level}.scm"));
                let Some(m) = find_asset_in_scds(&gamedata, &["env.scd"], &cands)
                    .and_then(|b| ScmMesh::parse(&b).ok())
                    .filter(|m| !m.vertices.is_empty() && !m.indices.is_empty())
                else {
                    break;
                };
                let mut acands = Vec::new();
                acands.extend(spec.albedo.clone());
                acands.push(format!("{base_stem}_lod{level}_albedo.dds"));
                let lod_albedo =
                    decode_first_dds(&gamedata, &["env.scd", "textures.scd"], &acands).or_else(|| albedo.clone());
                let lod_cut = spec.shader.as_deref().is_some_and(|n| n.to_ascii_lowercase().contains("alpha"))
                    || bp_norm.to_ascii_lowercase().contains("tree");
                lods.push(PropLodLevel {
                    vertices: m
                        .vertices
                        .iter()
                        .map(|v| GpuVertex {
                            position: [
                                v.position[0] * uniform_scale,
                                v.position[1] * uniform_scale,
                                v.position[2] * uniform_scale,
                            ],
                            normal: normalize_or_up(v.normal),
                            uv: v.uv0,
                            color: [1.0, 1.0, 1.0, 0.2],
                        })
                        .collect(),
                    indices: m.indices.iter().map(|&i| u32::from(i)).collect(),
                    albedo: lod_albedo,
                    alpha_cutout: lod_cut,
                    cutoff: spec.cutoff,
                });
            }
        }
        let lods = std::sync::Arc::new(lods);

        partition_prop_chunks(refs, mw, mh)
            .into_iter()
            .map(|chunk| {
                let instances = chunk
                    .refs
                    .iter()
                    .map(|p| {
                        // Phase 139: a prop never hangs above the drawn terrain (props were
                        // authored on FA's full-resolution terrain; the mesh can be coarser).
                        let ground = sample_terrain_mesh_height(scmap, p.position[0], p.position[2]);
                        let pos = [p.position[0], p.position[1].min(ground), p.position[2]];
                        GpuUnitInstance::from_basis(
                            pos,
                            p.rot_x,
                            p.rot_y,
                            p.rot_z,
                            p.scale,
                            [0.95, 0.95, 0.95, 0.12],
                            [use_tex, cut, 0.0, 0.0],
                        )
                    })
                    .collect();
                PropMeshBatch {
                    label: format!("{bp_norm}#c{:02}", chunk.chunk_idx),
                    vertices: vertices.clone(),
                    indices: indices.clone(),
                    albedo: albedo.clone(),
                    alpha_cutout,
                    instances,
                    bounds_min: chunk.bounds_min,
                    bounds_max: chunk.bounds_max,
                    mesh_key: bp_norm.clone(),
                    lod0_cutoff: lod0_tbl_cutoff,
                    lods: std::sync::Arc::clone(&lods),
                }
            })
            .collect()
    });

    built.into_iter().flatten().collect()
}

#[allow(dead_code)]
const CORE_STRATEGIC_ICONS: &[&str] = &[
    "icon_commander_generic",
    "icon_land1_engineer",
    "icon_land1_directfire",
    "icon_land1_artillery",
    "icon_land2_directfire",
    "icon_bot1_directfire",
    "icon_bot3_directfire",
    "icon_fighter1_antiair",
    "icon_bomber1_directfire",
    "icon_gunship2_directfire",
    "icon_ship1_intel",
    "icon_ship2_antinavy",
    "icon_factory1_land",
    "icon_factory1_air",
    "icon_factory1_naval",
    "icon_structure1_mass",
    "icon_structure1_energy",
    "icon_structure2_shield",
    "icon_structure2_missile",
    "icon_structure1_antiair",
    "icon_structure1_intel",
    "icon_experimental_generic",
];

/// [`normalize_icon_base_name`] appended to `out` without allocating: the leaf after the last
/// slash or backslash (the normaliser turns backslashes into slashes first), minus the same
/// suffixes, lowercased.
fn push_icon_base_name(out: &mut String, raw: &str) {
    let s = raw.trim();
    let leaf = s.rsplit(['/', '\\']).next().unwrap_or(s);
    let no_ext = strip_suffix_ci(leaf, ".dds").unwrap_or(leaf);
    let base = strip_suffix_ci(no_ext, "_rest")
        .or_else(|| strip_suffix_ci(no_ext, "_selectedover"))
        .or_else(|| strip_suffix_ci(no_ext, "_selected"))
        .or_else(|| strip_suffix_ci(no_ext, "_over"))
        .unwrap_or(no_ext);
    out.extend(base.chars().map(|c| c.to_ascii_lowercase()));
}

#[allow(dead_code)]
fn normalize_icon_base_name(raw: &str) -> String {
    let s = raw.trim().replace('\\', "/");
    let leaf = s.rsplit('/').next().unwrap_or(&s);
    let no_ext = strip_suffix_ci(leaf, ".dds").unwrap_or(leaf);
    let base = strip_suffix_ci(no_ext, "_rest")
        .or_else(|| strip_suffix_ci(no_ext, "_selectedover"))
        .or_else(|| strip_suffix_ci(no_ext, "_selected"))
        .or_else(|| strip_suffix_ci(no_ext, "_over"))
        .unwrap_or(no_ext);
    base.to_ascii_lowercase()
}

/// Phase 141: the procedural symbol for `name` (FA name, `farust_` name, or a generic land
/// symbol for names outside the language) and whether the name parsed.
fn procedural_strategic_icon(name: &str, state: crate::strategic_icons::IconState) -> (RgbaImage, bool) {
    use crate::strategic_icons::{Glyph, IconSpec, Shape, parse_name, render};
    match parse_name(name) {
        Some(spec) => (render(spec, state), true),
        None => (render(IconSpec { shape: Shape::Land, glyph: Glyph::Generic, tier: 0 }, state), false),
    }
}

/// Loads FA strategic icon DDS textures (`_rest`, `_selected`, `_over`, `_selectedover`) from
/// `textures.scd` at their native pixel size (FA draws them 1:1) and packs them into a
/// `16`-column atlas of `32x32` cells. `farust_*` names (content factions) and every name
/// without an FA texture (no install) are drawn procedurally in FA's symbol language
/// ([`crate::strategic_icons::render`]); nothing from FA is ever written to disk.
#[allow(dead_code)]
pub fn load_strategic_icon_atlas(game_dir: Option<&Path>, icon_names: &[String]) -> StrategicIconAtlas {
    use crate::strategic_icons::{IconState, PROCEDURAL_PREFIX};
    const CELL: u32 = 32;
    const COLS: u32 = 16;
    const DIR: &str = "textures/ui/common/game/strategicicons/";

    let mut unique = BTreeSet::new();
    for &core in CORE_STRATEGIC_ICONS {
        unique.insert(core.to_string());
    }
    for raw in icon_names {
        let norm = normalize_icon_base_name(raw);
        if !norm.is_empty() {
            unique.insert(norm);
        }
    }

    let dds_map: BTreeMap<String, Vec<u8>> = game_dir
        .and_then(|dir| {
            let textures_scd = scd::gamedata_dir(dir).join("textures.scd");
            scd::read_scd_matching(&textures_scd, |entry_name| {
                let norm = entry_name.replace('\\', "/").to_ascii_lowercase();
                let trimmed = norm.trim_start_matches('/');
                trimmed.starts_with(DIR) && trimmed.ends_with(".dds")
            })
            .ok()
        })
        .map(|entries| {
            entries
                .into_iter()
                .map(|(k, v)| (k.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase(), v))
                .collect()
        })
        .unwrap_or_default();

    let mut slots_meta: Vec<(String, IconState, String)> = Vec::with_capacity(unique.len() * 4);
    for name in &unique {
        for st in IconState::ALL {
            slots_meta.push((name.clone(), st, format!("{name}:{}", st.key())));
        }
    }

    let threads = jobs::default_thread_count();
    let decoded: Vec<(RgbaImage, IconSource)> = jobs::par_map_ordered(&slots_meta, threads, |_, (name, st, _)| {
        if !name.starts_with(PROCEDURAL_PREFIX) {
            let path = format!("{DIR}{name}_{}.dds", st.fa_suffix());
            if let Some(bytes) = dds_map.get(&path)
                && let Ok(img) = decode_dds_rgba8(bytes)
                && img.width > 0
                && img.height > 0
            {
                let img =
                    if img.width > CELL || img.height > CELL { resize_rgba_bilinear(&img, CELL, CELL) } else { img };
                return (img, IconSource::FaTexture);
            }
        }
        let (img, parsed) = procedural_strategic_icon(name, *st);
        (img, if parsed { IconSource::Procedural } else { IconSource::Generic })
    });
    let mut sources = BTreeMap::new();
    let mut tiles: Vec<RgbaImage> = Vec::with_capacity(decoded.len() + 10);
    for ((name, st, _), (img, src)) in slots_meta.iter().zip(decoded) {
        if *st == IconState::Rest {
            sources.insert(name.clone(), src);
        }
        tiles.push(img);
    }
    // Phase 77: digit glyphs for the count labels of de-cluttered icon stacks (`digit:0`..`digit:9`).
    for d in 0..10u8 {
        slots_meta.push((String::new(), IconState::Rest, format!("digit:{d}")));
        tiles.push(crate::mesh_lod::digit_tile(d, CELL));
    }

    let total_slots = slots_meta.len().max(1) as u32;
    let rows = total_slots.div_ceil(COLS);
    let atlas_w = COLS * CELL;
    let atlas_h = rows * CELL;
    let mut pixels = vec![0u8; (atlas_w as usize) * (atlas_h as usize) * 4];
    let mut rects = BTreeMap::new();

    for (idx, ((_, _, key), tile)) in slots_meta.into_iter().zip(tiles).enumerate() {
        let idx_u32 = idx as u32;
        let col = idx_u32 % COLS;
        let row = idx_u32 / COLS;
        let (tw, th) = (tile.width.min(CELL), tile.height.min(CELL));
        let dst_x = (col * CELL) as usize;
        let dst_y = (row * CELL) as usize;
        for y in 0..th as usize {
            let src_off = y * tile.width as usize * 4;
            let dst_off = ((dst_y + y) * atlas_w as usize + dst_x) * 4;
            pixels[dst_off..dst_off + tw as usize * 4]
                .copy_from_slice(&tile.pixels[src_off..src_off + tw as usize * 4]);
        }
        // Exact texel rect: icons are drawn pixel-aligned at whole-pixel scales with nearest
        // sampling, so every screen pixel samples a texel centre inside the rect.
        let u0 = (col * CELL) as f32 / atlas_w as f32;
        let v0 = (row * CELL) as f32 / atlas_h as f32;
        let u1 = (col * CELL + tw) as f32 / atlas_w as f32;
        let v1 = (row * CELL + th) as f32 / atlas_h as f32;
        rects.insert(key, IconRect { uv: [u0, v0, u1, v1], size: [tw as f32, th as f32] });
    }

    let default_rect = rects
        .get("icon_land1_directfire:rest")
        .or_else(|| rects.values().next())
        .copied()
        .unwrap_or(IconRect { uv: [0.0, 0.0, 1.0, 1.0], size: [16.0, 16.0] });

    StrategicIconAtlas { image: RgbaImage { width: atlas_w, height: atlas_h, pixels }, rects, sources, default_rect }
}

/// Loads FA `64x64` HUD unit icons from `textures.scd` into a horizontal `(64*N)x64` atlas.
#[allow(dead_code)]
pub fn load_hud_icon_atlas(game_dir: &Path, unit_ids: &[&str]) -> Option<RgbaImage> {
    if unit_ids.is_empty() {
        return None;
    }
    let gamedata = scd::gamedata_dir(game_dir);
    let cell = 64usize;
    let total_w = unit_ids.len() * cell;
    let mut pixels = vec![0u8; total_w * cell * 4];
    let mut found_any = false;

    for (slot, id) in unit_ids.iter().enumerate() {
        let up = id.to_ascii_uppercase();
        let candidates = [
            format!("textures/ui/common/icons/units/{up}_icon.dds"),
            format!("textures/ui/common/icons/units/{}_icon.dds", id.to_ascii_lowercase()),
        ];
        if let Some(img) = decode_first_dds(&gamedata, &["textures.scd"], &candidates) {
            let icon = resize_rgba_bilinear(&img, cell as u32, cell as u32);
            found_any = true;
            for y in 0..cell {
                let src_row = &icon.pixels[y * cell * 4..(y + 1) * cell * 4];
                let dst_start = (y * total_w + slot * cell) * 4;
                pixels[dst_start..dst_start + cell * 4].copy_from_slice(src_row);
            }
        }
    }

    if !found_any {
        return None;
    }
    Some(RgbaImage { width: total_w as u32, height: cell as u32, pixels })
}

fn terrain_vertex_color(
    y: f32,
    normal: [f32; 3],
    has_water: bool,
    water_elevation: f32,
    deep_floor: f32,
    land_base: f32,
    max_h: f32,
) -> [f32; 4] {
    if has_water && y < water_elevation {
        let span = (water_elevation - deep_floor).max(1.0);
        let t = ((y - deep_floor) / span).clamp(0.0, 1.0);
        let rgb = lerp3([0.04, 0.10, 0.18], [0.16, 0.34, 0.38], t);
        [rgb[0], rgb[1], rgb[2], 0.05]
    } else if has_water && y < water_elevation + 1.2 {
        [0.70, 0.64, 0.46, 0.08]
    } else {
        let t = ((y - land_base) / (max_h - land_base).max(1.0)).clamp(0.0, 1.0);
        let base_rgb = if t < 0.5 {
            lerp3([0.25, 0.39, 0.20], [0.48, 0.44, 0.32], t * 2.0)
        } else {
            lerp3([0.48, 0.44, 0.32], [0.68, 0.66, 0.62], (t - 0.5) * 2.0)
        };
        let cliff = ((0.78 - normal[1]) / 0.35).clamp(0.0, 1.0);
        let rgb = lerp3(base_rgb, [0.32, 0.31, 0.29], cliff);
        [rgb[0], rgb[1], rgb[2], 0.10]
    }
}

fn append_pyramid(
    vertices: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    base_center: [f32; 3],
    radius: f32,
    height: f32,
    color: [f32; 4],
) {
    let [cx, cy, cz] = base_center;
    let apex = [cx, cy + height, cz];
    let corners = [
        [cx - radius, cy, cz - radius],
        [cx - radius, cy, cz + radius],
        [cx + radius, cy, cz + radius],
        [cx + radius, cy, cz - radius],
    ];

    for side in 0..4 {
        let b0 = corners[side];
        let b1 = corners[(side + 1) % 4];
        let e1 = [b0[0] - apex[0], b0[1] - apex[1], b0[2] - apex[2]];
        let e2 = [b1[0] - apex[0], b1[1] - apex[1], b1[2] - apex[2]];
        let cross = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        let normal = normalize_or_up(cross);
        let idx = vertices.len() as u32;
        vertices.extend_from_slice(&[
            GpuVertex { position: apex, normal, uv: [0.5, 0.0], color },
            GpuVertex { position: b0, normal, uv: [0.0, 1.0], color },
            GpuVertex { position: b1, normal, uv: [1.0, 1.0], color },
        ]);
        indices.extend_from_slice(&[idx, idx + 1, idx + 2]);
    }
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn normalize_or_up(v: [f32; 3]) -> [f32; 3] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq.is_finite() && len_sq > 1e-12 {
        let inv = 1.0 / len_sq.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn pick_team_color(categories: &[String], unit_id: &str) -> [u8; 3] {
    for cat in categories {
        if cat.eq_ignore_ascii_case("AEON") {
            return [36, 178, 95];
        }
        if cat.eq_ignore_ascii_case("CYBRAN") {
            return [218, 44, 38];
        }
        if cat.eq_ignore_ascii_case("SERAPHIM") {
            return [232, 182, 48];
        }
        if cat.eq_ignore_ascii_case("UEF") {
            return [48, 112, 230];
        }
    }

    let mut chars = unit_id.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    let second = chars.next().map(|c| c.to_ascii_uppercase());

    if matches!(first, Some('U' | 'D' | 'X')) && second == Some('A') {
        [36, 178, 95]
    } else if second == Some('R') {
        [218, 44, 38]
    } else if second == Some('S') {
        [232, 182, 48]
    } else {
        [48, 112, 230]
    }
}

/// Resolves `walk` / `idle` / `.sca` name substring to a parsed clip from `units.scd`.
fn resolve_unit_clip(
    gamedata: &Path,
    bp_dir: &str,
    unit_id: &str,
    info: &UnitDisplayInfo,
    sel: &str,
) -> Result<(String, crate::sca::ScaAnimation), String> {
    let units_scd = gamedata.join("units.scd");
    let wanted = sel.trim().to_ascii_lowercase();
    let path = match wanted.as_str() {
        "walk" => info.walk_anim.clone().ok_or_else(|| format!("{unit_id} has no Display.AnimationWalk"))?,
        "idle" => info.idle_anim.clone().ok_or_else(|| format!("{unit_id} has no Display.AnimationIdle"))?,
        "death" => info
            .death_anims
            .first()
            .map(|d| d.path.clone())
            .ok_or_else(|| format!("{unit_id} has no Display.AnimationDeath"))?,
        "open" => info
            .open_anim
            .clone()
            .or_else(|| info.perm_open_anim.clone())
            .ok_or_else(|| format!("{unit_id} has no Display.AnimationOpen"))?,
        "build" => info.build_anim.clone().ok_or_else(|| format!("{unit_id} has no Display.AnimationBuild"))?,
        "fire" => info
            .fire_anim
            .clone()
            .or_else(|| info.weapons.iter().find_map(|w| w.fire_anim.clone()))
            .ok_or_else(|| format!("{unit_id} has no AnimationFire"))?,
        "unpack" => info
            .weapons
            .iter()
            .find_map(|w| w.unpack_anim.clone())
            .ok_or_else(|| format!("{unit_id} has no WeaponUnpackAnimation"))?,
        "reload" => info
            .reload_anim
            .clone()
            .or_else(|| info.weapons.iter().find_map(|w| w.reload_anim.clone()))
            .ok_or_else(|| format!("{unit_id} has no AnimationReload"))?,
        "upgrade" => info.upgrade_anim.clone().ok_or_else(|| format!("{unit_id} has no Display.AnimationUpgrade"))?,
        "activate" => {
            info.activate_anim.clone().ok_or_else(|| format!("{unit_id} has no Display.AnimationActivate"))?
        }
        "finish" | "door" | "platform" => info
            .finish_build_anim
            .clone()
            .or_else(|| info.open_anim.clone())
            .ok_or_else(|| format!("{unit_id} has no factory door/platform clip"))?,
        "land" => info.land_anim.clone().ok_or_else(|| format!("{unit_id} has no Display.AnimationLand"))?,
        "takeoff" => info
            .takeoff_anim
            .clone()
            .or_else(|| info.land_anim.clone())
            .ok_or_else(|| format!("{unit_id} has no Display.AnimationTakeOff"))?,
        "water" => info.water_anim.clone().ok_or_else(|| format!("{unit_id} has no Display.AnimationWater"))?,
        _ => {
            let dir = if bp_dir.is_empty() {
                format!("units/{}", unit_id.to_ascii_lowercase())
            } else {
                bp_dir.to_ascii_lowercase()
            };
            let mut hits: Vec<String> = scd::list_scd(&units_scd)
                .map_err(|e| format!("{}: {e}", units_scd.display()))?
                .into_iter()
                .filter(|e| !e.is_dir)
                .map(|e| e.name.replace('\\', "/"))
                .filter(|n| {
                    let l = n.trim_start_matches('/').to_ascii_lowercase();
                    l.starts_with(&dir) && l.ends_with(".sca") && l.contains(&wanted)
                })
                .collect();
            hits.sort();
            hits.into_iter().next().ok_or_else(|| format!("no .sca matching '{sel}' under {dir}/"))?
        }
    };
    let (found, bytes) = scd::read_scd_file_ci(&units_scd, &path).map_err(|e| format!("animation '{path}': {e}"))?;
    let anim = crate::sca::ScaAnimation::parse(&bytes).map_err(|e| format!("{found}: {e}"))?;
    Ok((found, anim))
}

fn resolve_bp_asset_path(bp_dir: &str, raw_path: &str) -> String {
    let norm = raw_path.trim().replace('\\', "/");
    if norm.is_empty() {
        return String::new();
    }
    if let Some(stripped) = norm.strip_prefix('/') {
        stripped.to_string()
    } else if norm.contains('/') || bp_dir.is_empty() {
        norm
    } else {
        format!("{bp_dir}/{norm}")
    }
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() >= suffix.len() {
        let split_at = s.len() - suffix.len();
        if s.is_char_boundary(split_at) && s[split_at..].eq_ignore_ascii_case(suffix) {
            return Some(&s[..split_at]);
        }
    }
    None
}

fn ends_with_ci(s: &str, suffix: &str) -> bool {
    strip_suffix_ci(s, suffix).is_some()
}

fn find_asset_in_scds(gamedata: &Path, archives: &[&str], candidates: &[String]) -> Option<Vec<u8>> {
    for candidate in candidates {
        for archive in archives {
            let scd_path = gamedata.join(archive);
            if let Ok((_, bytes)) = scd::read_scd_file_ci(&scd_path, candidate) {
                return Some(bytes);
            }
        }
    }
    None
}

/// Phase 41: the FA textures of the dynamic decal kinds ([`crate::decals::TEXTURES`]).
pub fn load_dynamic_decal_textures(game_dir: Option<&Path>) -> Vec<Option<RgbaImage>> {
    let Some(dir) = game_dir else {
        return vec![None; crate::decals::KINDS];
    };
    let gamedata = scd::gamedata_dir(dir);
    crate::decals::TEXTURES
        .iter()
        .map(|p| decode_first_dds(&gamedata, &["env.scd", "textures.scd"], &[p.to_string()]))
        .collect()
}

pub(crate) fn decode_first_dds(gamedata: &Path, archives: &[&str], candidates: &[String]) -> Option<RgbaImage> {
    for candidate in candidates {
        for archive in archives {
            let scd_path = gamedata.join(archive);
            if let Ok((_, bytes)) = scd::read_scd_file_ci(&scd_path, candidate)
                && let Ok(img) = decode_dds_rgba8(&bytes)
            {
                return Some(img);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    fn make_synthetic_scmap_bytes(
        hm_w: u32,
        hm_h: u32,
        height_scale: f32,
        heights: &[u16],
        has_water: bool,
        water_elev: f32,
    ) -> Vec<u8> {
        assert_eq!(heights.len(), ((hm_w + 1) * (hm_h + 1)) as usize);
        let mut buf = Vec::with_capacity(2048);

        buf.extend_from_slice(b"Map\x1a");
        buf.extend_from_slice(&2i32.to_le_bytes());
        buf.extend_from_slice(&0xBEEF_000Du32.to_le_bytes());
        buf.extend_from_slice(&2i32.to_le_bytes());
        buf.extend_from_slice(&(hm_w as f32).to_le_bytes());
        buf.extend_from_slice(&(hm_h as f32).to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());

        let mut preview_dds = Vec::with_capacity(132);
        preview_dds.extend_from_slice(b"DDS ");
        preview_dds.extend_from_slice(&124u32.to_le_bytes());
        preview_dds.extend_from_slice(&0x1007u32.to_le_bytes());
        preview_dds.extend_from_slice(&1u32.to_le_bytes());
        preview_dds.extend_from_slice(&1u32.to_le_bytes());
        preview_dds.extend_from_slice(&4u32.to_le_bytes());
        preview_dds.extend_from_slice(&0u32.to_le_bytes());
        preview_dds.extend_from_slice(&0u32.to_le_bytes());
        preview_dds.extend_from_slice(&[0u8; 44]);
        preview_dds.extend_from_slice(&32u32.to_le_bytes());
        preview_dds.extend_from_slice(&0x41u32.to_le_bytes());
        preview_dds.extend_from_slice(&0u32.to_le_bytes());
        preview_dds.extend_from_slice(&32u32.to_le_bytes());
        preview_dds.extend_from_slice(&0x00ff_0000u32.to_le_bytes());
        preview_dds.extend_from_slice(&0x0000_ff00u32.to_le_bytes());
        preview_dds.extend_from_slice(&0x0000_00ffu32.to_le_bytes());
        preview_dds.extend_from_slice(&0xff00_0000u32.to_le_bytes());
        preview_dds.extend_from_slice(&0x1000u32.to_le_bytes());
        preview_dds.extend_from_slice(&[0u8; 16]);
        preview_dds.extend_from_slice(&[32u8, 64, 96, 255]);
        assert_eq!(preview_dds.len(), 132);

        buf.extend_from_slice(&(preview_dds.len() as u32).to_le_bytes());
        buf.extend_from_slice(&preview_dds);

        // SCMAP minor version 60
        buf.extend_from_slice(&60i32.to_le_bytes());
        buf.extend_from_slice(&hm_w.to_le_bytes());
        buf.extend_from_slice(&hm_h.to_le_bytes());
        buf.extend_from_slice(&height_scale.to_le_bytes());
        for &h in heights {
            buf.extend_from_slice(&h.to_le_bytes());
        }

        buf.push(0u8);
        buf.extend_from_slice(b"TTerrain\0");
        buf.extend_from_slice(b"\0");
        buf.extend_from_slice(b"\0");
        buf.extend_from_slice(&0u32.to_le_bytes());

        for _ in 0..23 {
            buf.extend_from_slice(&1.0f32.to_le_bytes());
        }

        buf.push(u8::from(has_water));
        buf.extend_from_slice(&water_elev.to_le_bytes());
        buf.extend_from_slice(&(water_elev - 2.0).to_le_bytes());
        buf.extend_from_slice(&(water_elev - 4.0).to_le_bytes());

        buf.resize(buf.len() + 1024, 0u8);
        buf
    }

    #[test]
    fn atlas_rect_matches_the_formatted_key_lookup() {
        use crate::strategic_icons::IconState;
        // The lookup `rect` replaced: normalise, then "{base}:{state}", then "{base}:rest".
        fn rect_formatted(atlas: &StrategicIconAtlas, name: &str, state: IconState) -> IconRect {
            let base = normalize_icon_base_name(name);
            if let Some(&r) = atlas.rects.get(&format!("{base}:{}", state.key())) {
                return r;
            }
            if let Some(&r) = atlas.rects.get(&format!("{base}:rest")) {
                return r;
            }
            atlas.default_rect
        }
        let custom = vec!["icon_custom_cruiser".to_string(), "farust_ship2_antinavy".to_string()];
        let atlas = load_strategic_icon_atlas(None, &custom);
        let mut names: Vec<String> = atlas.rects.keys().map(|k| k.split(':').next().unwrap().to_string()).collect();
        names.extend(CORE_STRATEGIC_ICONS.iter().map(|n| format!("/Textures/UI\\{}_Selected.DDS", n.to_uppercase())));
        names.extend(
            ["", "unknown_icon", "icon_land1_directfire_over", "ICON_BOT2_ENGINEER_rest.dds"].map(String::from),
        );
        for name in &names {
            for state in IconState::ALL {
                assert_eq!(atlas.rect(name, state), rect_formatted(&atlas, name, state), "{name:?} {state:?}");
            }
        }
    }

    #[test]
    fn icon_base_name_without_allocating_matches_the_normaliser() {
        for raw in [
            "",
            "  ",
            "icon_land1_directfire",
            "ICON_LAND1_DirectFire_rest.dds",
            "/textures/ui/common/game/strategicicons/icon_bot2_engineer_selected.dds",
            "textures\\ui\\icon_structure1_antiair_SELECTEDOVER.DDS",
            "mixed/path\\icon_ship3_antinavy_over",
            "  icon_commander_generic_rest  ",
            "trailing/",
            "trailing\\",
            "_rest",
            ".dds",
            "x.dds_rest",
            "icon_experimental_generic_selected_rest",
            "ünïcode/ÄBC_Selected.dds",
        ] {
            let mut out = String::from("prefix");
            push_icon_base_name(&mut out, raw);
            assert_eq!(out, format!("prefix{}", normalize_icon_base_name(raw)), "{raw:?}");
        }
    }

    #[test]
    fn gpu_vertex_layout_is_48_bytes() {
        assert_eq!(size_of::<GpuVertex>(), 48);
        let v = GpuVertex {
            position: [1.0, 2.0, 3.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.25, 0.75],
            color: [1.0, 0.5, 0.25, 0.8],
        };
        assert_eq!(bytemuck::bytes_of(&v).len(), 48);
    }

    #[test]
    fn build_terrain_mesh_2x2_with_water_and_markers() {
        let heights: [u16; 9] = [2, 5, 8, 3, 6, 12, 4, 10, 20];
        let raw = make_synthetic_scmap_bytes(2, 2, 1.0, &heights, true, 5.0);

        let tmp_path = std::env::temp_dir().join(format!("farust_scene_test_{}_2x2.scmap", std::process::id()));
        std::fs::write(&tmp_path, &raw).expect("write temp scmap");
        let scmap_res = ScMap::parse_file(&tmp_path);
        let _ = std::fs::remove_file(&tmp_path);
        let scmap = scmap_res.expect("parse synthetic 2x2 scmap");

        let (verts_plain, indices_plain) = build_terrain_mesh(&scmap, None);
        assert_eq!(verts_plain.len(), 13);
        assert_eq!(indices_plain.len(), 30);

        let markers = scenario::SaveMarkers {
            start_spots: vec![scenario::Marker {
                name: "ARMY_1".to_string(),
                marker_type: "Blank Marker".to_string(),
                position: [1.0, 6.0, 1.0],
            }],
            mass_points: vec![scenario::Marker {
                name: "Mass 01".to_string(),
                marker_type: "Mass".to_string(),
                position: [0.5, 2.0, 1.5],
            }],
            hydro_points: Vec::new(),
            total_markers: 2,
        };

        let (vertices, indices) = build_terrain_mesh(&scmap, Some(&markers));
        assert!(!vertices.is_empty());
        assert!(!indices.is_empty());
        assert_eq!(indices.len() % 3, 0);

        assert_eq!(vertices.len(), verts_plain.len() + 24);
        assert_eq!(indices.len(), indices_plain.len() + 24);

        for &idx in &indices {
            assert!((idx as usize) < vertices.len(), "index {idx} out of bounds for {} vertices", vertices.len());
        }

        for (i, v) in vertices.iter().enumerate() {
            assert!(v.normal[1] > 0.0, "vertex {i} expected upward normal[1] > 0.0, got {:?}", v.normal);
            let len = (v.normal[0] * v.normal[0] + v.normal[1] * v.normal[1] + v.normal[2] * v.normal[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "vertex {i} normal not unit length: {len}");
        }

        let water_count = vertices.iter().filter(|v| v.color == [0.09, 0.28, 0.46, 0.80]).count();
        assert_eq!(water_count, 4, "expected 4 water surface vertices");

        let spawn_count = vertices.iter().filter(|v| v.color == [0.98, 0.80, 0.16, 0.55]).count();
        assert_eq!(spawn_count, 12, "expected 12 gold spawn beacon vertices");

        let mass_count = vertices.iter().filter(|v| v.color == [0.22, 0.88, 0.38, 0.40]).count();
        assert_eq!(mass_count, 12, "expected 12 green mass marker vertices");
    }

    #[test]
    fn faction_color_and_path_helpers() {
        assert_eq!(pick_team_color(&["AEON".to_string()], "uel0001"), [36, 178, 95]);
        assert_eq!(pick_team_color(&[], "ual0001"), [36, 178, 95]);
        assert_eq!(pick_team_color(&[], "xas0204"), [36, 178, 95]);
        assert_eq!(pick_team_color(&[], "url0107"), [218, 44, 38]);
        assert_eq!(pick_team_color(&[], "xsl0001"), [232, 182, 48]);
        assert_eq!(pick_team_color(&[], "uel0001"), [48, 112, 230]);

        assert_eq!(strip_suffix_ci("units/UAL0001/UAL0001_Unit.BP", "_unit.bp"), Some("units/UAL0001/UAL0001"));
        assert_eq!(
            resolve_bp_asset_path("units/UAL0001", "/units/UAL0001/UAL0001_lod0.scm"),
            "units/UAL0001/UAL0001_lod0.scm"
        );
        assert_eq!(resolve_bp_asset_path("units/UAL0001", "UAL0001_lod0.scm"), "units/UAL0001/UAL0001_lod0.scm");
    }

    #[test]
    fn strategic_icon_atlas_fallback_generation_and_uv_lookup() {
        use crate::strategic_icons::IconState;
        let custom = vec![
            "icon_custom_cruiser".to_string(),
            "ICON_COMMANDER_GENERIC".to_string(),
            "farust_ship2_antinavy".to_string(),
            "  ".to_string(),
        ];
        let atlas = load_strategic_icon_atlas(None, &custom);

        assert_eq!(atlas.image.width, 16 * 32);
        assert!(atlas.image.height >= 32 && atlas.image.height.is_multiple_of(32));
        assert_eq!(atlas.image.pixels.len(), (atlas.image.width * atlas.image.height * 4) as usize);

        for &name in CORE_STRATEGIC_ICONS {
            assert_eq!(atlas.sources.get(name), Some(&IconSource::Procedural), "{name}");
            let rest = atlas.rect(name, IconState::Rest);
            let sel = atlas.rect(name, IconState::Selected);
            let over = atlas.rect(name, IconState::Over);
            assert_ne!(rest.uv, sel.uv);
            assert_ne!(rest.uv, over.uv);
            // FA's convention: the selected texture is 4 px larger (2 px rim).
            assert_eq!(sel.size, [rest.size[0] + 4.0, rest.size[1] + 4.0], "{name}");
            for uv in [rest.uv, sel.uv] {
                assert!(uv[0] >= 0.0 && uv[0] < uv[2] && uv[2] <= 1.0);
                assert!(uv[1] >= 0.0 && uv[1] < uv[3] && uv[3] <= 1.0);
            }
            // Native pixel size: uv extent × atlas size.
            assert!(((rest.uv[2] - rest.uv[0]) * atlas.image.width as f32 - rest.size[0]).abs() < 1e-3);
        }
        assert_eq!(atlas.sources.get("farust_ship2_antinavy"), Some(&IconSource::Procedural));
        assert_eq!(atlas.sources.get("icon_custom_cruiser"), Some(&IconSource::Generic));
        assert!(atlas.rects.contains_key("icon_custom_cruiser:selover"));
        assert_eq!(atlas.rect("unknown_unit_icon", IconState::Rest), atlas.default_rect);
        assert!(atlas.digit_uvs().is_some());
    }

    #[test]
    fn map_decals_carry_their_lod_cutoff_as_negative_alpha() {
        assert_eq!(decal_lod_alpha(150.0), -150.0);
        // No usable cutoff: still a map decal (negative), never reached by a camera.
        for none in [0.0, -5.0, f32::NAN, f32::INFINITY] {
            assert_eq!(decal_lod_alpha(none), -NO_DECAL_CUTOFF);
        }
    }

    #[test]
    fn decal_quad_construction_drapes_rotates_and_caps_top_24() {
        use crate::scmap::{ScMapWaterParams, TerrainTextures, WaterInfo};

        let hm_w = 4u32;
        let hm_h = 4u32;
        let mut heights = Vec::with_capacity(25);
        for iz in 0..=hm_h {
            for ix in 0..=hm_w {
                heights.push((ix * 4 + iz * 2) as u16);
            }
        }

        let decals = vec![
            ScMapDecal {
                id: 1,
                decal_type: 1,
                textures: vec!["/env/common/decals/crater_albedo.dds".to_string()],
                scale: [8.0, 1.0, 4.0],
                position: [32.0, 0.0, 32.0],
                rotation: [0.0, 0.0, 0.0],
                cutoff_lod: 500.0,
                near_cutoff_lod: 0.0,
            },
            ScMapDecal {
                id: 2,
                decal_type: 1,
                textures: vec!["/env/common/decals/crater_albedo.dds".to_string()],
                scale: [8.0, 1.0, 4.0],
                position: [32.0, 0.0, 32.0],
                rotation: [0.0, std::f32::consts::FRAC_PI_2, 0.0],
                cutoff_lod: 500.0,
                near_cutoff_lod: 0.0,
            },
            ScMapDecal {
                id: 3,
                decal_type: 2,
                textures: vec!["/env/common/decals/crater_normals.dds".to_string()],
                scale: [8.0, 1.0, 4.0],
                position: [32.0, 0.0, 32.0],
                rotation: [0.0, 0.0, 0.0],
                cutoff_lod: 500.0,
                near_cutoff_lod: 0.0,
            },
            ScMapDecal {
                id: 4,
                decal_type: 0,
                textures: vec!["".to_string(), "/env/common/decals/scorch.dds".to_string()],
                scale: [6.0, 1.0, 6.0],
                position: [24.0, 0.0, 24.0],
                rotation: [0.0, std::f32::consts::FRAC_PI_4, 0.0],
                cutoff_lod: 500.0,
                near_cutoff_lod: 0.0,
            },
        ];

        let mut scmap = ScMap {
            version_major: 2,
            version_minor: 60,
            map_width: 64.0,
            map_height: 64.0,
            preview_dds: Vec::new(),
            heightmap_width: hm_w,
            heightmap_height: hm_h,
            height_scale: 1.0,
            heightmap: heights,
            terrain_shader: "TTerrain".to_string(),
            background_path: String::new(),
            sky_cubemap_path: String::new(),
            cubemaps: Vec::new(),
            lighting: ScMapLighting::default(),
            water: WaterInfo { has_water: false, elevation: 0.0, elevation_deep: 0.0, elevation_abyss: 0.0 },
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
            terrain_textures: Some(TerrainTextures {
                strata_albedo: Vec::new(),
                strata_normal: Vec::new(),
                decals,
                texturemap0_dds: Vec::new(),
                texturemap1_dds: Vec::new(),
                normal_map_dds: Vec::new(),
                water_params: ScMapWaterParams::default(),
                props: Vec::new(),
                props_tail_range: None,
                terrain_type_tail_range: None,
                props_dirty: false,
                skybox: None,
                wave_generators: Vec::new(),
            }),
        };

        let batches = load_map_decals(Path::new("/nonexistent_farust_test"), &scmap);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].label, "env/common/decals/crater_albedo.dds");
        assert_eq!(batches[0].vertices.len(), 18);
        assert_eq!(batches[0].indices.len(), 48);
        assert_eq!(batches[1].label, "env/common/decals/scorch.dds");
        assert_eq!(batches[1].vertices.len(), 9);
        assert_eq!(batches[1].indices.len(), 24);

        for batch in &batches {
            for &idx in &batch.indices {
                assert!((idx as usize) < batch.vertices.len());
            }
            for v in &batch.vertices {
                let expected_y = sample_scmap_height(&scmap, v.position[0], v.position[2]) + 0.08;
                assert!((v.position[1] - expected_y).abs() < 1e-4);
                let nlen = (v.normal[0] * v.normal[0] + v.normal[1] * v.normal[1] + v.normal[2] * v.normal[2]).sqrt();
                assert!((nlen - 1.0).abs() < 1e-4);
                assert!(v.normal[1] > 0.8);
                assert!(v.normal[0] < -0.1);
            }
        }

        let rot_verts = &batches[0].vertices[9..18];
        let min_x = rot_verts.iter().map(|v| v.position[0]).fold(f32::INFINITY, f32::min);
        let max_x = rot_verts.iter().map(|v| v.position[0]).fold(f32::NEG_INFINITY, f32::max);
        let min_z = rot_verts.iter().map(|v| v.position[2]).fold(f32::INFINITY, f32::min);
        let max_z = rot_verts.iter().map(|v| v.position[2]).fold(f32::NEG_INFINITY, f32::max);
        assert!((min_x - 30.0).abs() < 1e-4 && (max_x - 34.0).abs() < 1e-4);
        assert!((min_z - 28.0).abs() < 1e-4 && (max_z - 36.0).abs() < 1e-4);

        let mut many_decals = Vec::new();
        for tex_idx in 0..26u32 {
            let count = 26 - tex_idx;
            for copy in 0..count {
                many_decals.push(ScMapDecal {
                    id: tex_idx * 100 + copy,
                    decal_type: 1,
                    textures: vec![format!("/env/decals/d_{tex_idx:02}_albedo.dds")],
                    scale: [4.0, 1.0, 4.0],
                    position: [16.0, 0.0, 16.0],
                    rotation: [0.0, 0.0, 0.0],
                    cutoff_lod: 500.0,
                    near_cutoff_lod: 0.0,
                });
            }
        }
        scmap.terrain_textures.as_mut().expect("terrain_textures").decals = many_decals;
        let capped = load_map_decals(Path::new("/nonexistent_farust_test"), &scmap);
        assert_eq!(capped.len(), 24);
        assert_eq!(capped[0].label, "env/decals/d_00_albedo.dds");
        assert_eq!(capped[23].label, "env/decals/d_23_albedo.dds");
    }

    #[test]
    fn faction_theme_returns_distinct_valid_palettes() {
        let uef = faction_theme("uef");
        let cybran = faction_theme("Cybran");
        let aeon = faction_theme("AEON");
        let seraphim = faction_theme("seraphim");
        let neutral = faction_theme("unknown");

        assert_eq!(uef.name, "UEF");
        assert_eq!(cybran.name, "Cybran");
        assert_eq!(aeon.name, "Aeon");
        assert_eq!(seraphim.name, "Seraphim");
        assert_eq!(neutral.name, "Neutral");

        let themes = [uef, cybran, aeon, seraphim, neutral];
        for (i, t) in themes.iter().enumerate() {
            for rgba in [t.primary, t.border, t.accent, t.panel_bg] {
                for c in rgba {
                    assert!(c.is_finite() && (0.0..=1.0).contains(&c));
                }
            }
            for other in themes.iter().skip(i + 1) {
                assert_ne!(t.primary, other.primary);
                assert_ne!(t.panel_bg, other.panel_bg);
            }
        }
    }

    #[test]
    fn prop_chunk_partitioning_8x8_and_aabb_bounds() {
        let make_prop = |x: f32, y: f32, z: f32| ScMapProp {
            blueprint_path: "/env/trees/pine_prop.bp".to_string(),
            position: [x, y, z],
            rot_x: [1.0, 0.0, 0.0],
            rot_y: [0.0, 1.0, 0.0],
            rot_z: [0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        };
        let props = [
            make_prop(10.0, 5.0, 12.0),
            make_prop(100.0, 8.0, 70.0),
            make_prop(112.0, 14.0, 80.0),
            make_prop(250.0, 20.0, 240.0),
        ];
        let refs: Vec<&ScMapProp> = props.iter().collect();
        let chunks = partition_prop_chunks(&refs, 256.0, 256.0);

        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].chunk_idx, 0);
        assert_eq!(chunks[0].bounds_min, [2.0, 1.0, 4.0]);
        assert_eq!(chunks[0].bounds_max, [18.0, 23.0, 20.0]);

        assert_eq!(chunks[1].chunk_idx, 2 * 8 + 3);
        assert_eq!(chunks[1].refs.len(), 2);
        assert_eq!(chunks[1].bounds_min, [92.0, 4.0, 62.0]);
        assert_eq!(chunks[1].bounds_max, [120.0, 32.0, 88.0]);

        assert_eq!(chunks[2].chunk_idx, 7 * 8 + 7);
        assert_eq!(chunks[2].bounds_min, [242.0, 16.0, 232.0]);
        assert_eq!(chunks[2].bounds_max, [258.0, 38.0, 248.0]);
    }

    #[test]
    fn parses_unit_display_anim_info() {
        let bp = blueprint::parse_blueprint(
            r#"UnitBlueprint {
                Display = {
                    AnimationWalk = '/units/uel0001/uel0001_a001.sca',
                    AnimationWalkRate = 1.7,
                    Mesh = { LODs = { { LODCutoff = 175 }, { LODCutoff = 400 } } },
                },
                Physics = { MaxSpeed = 1.7 },
            }"#,
        )
        .unwrap();
        let info = parse_unit_display_info(&bp);
        assert_eq!(info.walk_anim.as_deref(), Some("units/uel0001/uel0001_a001.sca"));
        assert_eq!(info.idle_anim, None);
        assert!((info.walk_rate - 1.7).abs() < 1e-6);
        assert!((info.max_speed - 1.7).abs() < 1e-6);
        assert!((info.lod0_cutoff - 175.0).abs() < 1e-6);

        let empty = parse_unit_display_info(&blueprint::parse_blueprint("UnitBlueprint { }").unwrap());
        assert_eq!(empty.walk_anim, None);
        assert_eq!(empty.walk_rate, 1.0);
        assert_eq!(empty.lod0_cutoff, 150.0);
        assert!(empty.weapons.is_empty() && empty.death_anims.is_empty());
        assert!(!empty.personal_shield && empty.bank_factor == 0.0 && !empty.winged);
    }

    #[test]
    fn parses_weapon_bones_death_clips_shield_and_air() {
        let bp = blueprint::parse_blueprint(
            r#"UnitBlueprint {
                Air = { BankFactor = 2, Winged = true, MaxAirspeed = 15 },
                Defense = { Shield = { PersonalShield = true, ShieldSize = 3 } },
                Display = {
                    AnimationBuild = '/units/urb0101/urb0101_abuild.sca',
                    AnimationDeath = {
                        { Animation = '/units/uel0106/uel0106_Adeath01.sca', AnimationRateMax = 1.25, AnimationRateMin = 0.75 },
                        { Animation = '/units/uel0106/uel0106_Adeath02.sca' },
                    },
                },
                Weapon = {
                    {
                        DamageRadius = 0,
                        Label = 'MainGun',
                        ProjectileId = '/projectiles/TDFGauss01/TDFGauss01_proj.bp',
                        RackBones = { { MuzzleBones = { 'Turret_Muzzle' }, RackBone = 'Turret_Barrel' } },
                        RackRecoilDistance = -2,
                        TurretBoneMuzzle = 'Turret_Muzzle',
                        TurretBonePitch = 'Turret_Barrel',
                        TurretBoneYaw = 'Turret',
                        TurretPitchRange = 45,
                        TurretYawSpeed = 100,
                    },
                    { DamageRadius = 2, Label = 'Arty', ProjectileId = '/projectiles/TIFMortar01/TIFMortar01_proj.bp' },
                },
            }"#,
        )
        .unwrap();
        let info = parse_unit_display_info(&bp);
        assert_eq!(info.weapons.len(), 2);
        let w = &info.weapons[0];
        assert_eq!(w.label, "MainGun");
        assert_eq!(w.yaw_bone.as_deref(), Some("Turret"));
        assert_eq!(w.pitch_bone.as_deref(), Some("Turret_Barrel"));
        assert_eq!(w.rack_bones, vec!["Turret_Barrel".to_string()]);
        assert_eq!(w.muzzle_bones, vec!["Turret_Muzzle".to_string()]);
        assert_eq!(w.recoil_distance, -2.0);
        assert_eq!(w.pitch_range_deg, 45.0);
        assert_eq!(w.yaw_speed_deg, 100.0);
        assert_eq!(w.projectile_id.as_deref(), Some("projectiles/tdfgauss01/tdfgauss01_proj.bp"));
        assert!(!w.splash && info.weapons[1].splash);
        assert_eq!(info.weapons[1].pitch_range_deg, 90.0);

        assert_eq!(info.death_anims.len(), 2);
        assert_eq!(info.death_anims[0].path, "units/uel0106/uel0106_Adeath01.sca");
        assert!((info.death_anims[0].rate - 1.0).abs() < 1e-6);
        assert_eq!(info.death_anims[1].rate, 1.0);
        assert_eq!(info.build_anim.as_deref(), Some("units/urb0101/urb0101_abuild.sca"));
        assert_eq!(info.open_anim, None);
        assert!(info.personal_shield);
        assert_eq!(info.bank_factor, 2.0);
        assert!(info.winged);
        assert_eq!(info.max_airspeed, 15.0);

        let proj = parse_projectile_blueprint(
            "ProjectileBlueprint { Categories = { 'UEF', 'MISSILE' }, Display = { UniformScale = 0.15 } }",
        )
        .unwrap();
        let p = parse_projectile_display_info(&proj);
        assert!(p.missile && (p.uniform_scale - 0.15).abs() < 1e-6);
    }

    #[test]
    fn parses_phase61_extended_anim_and_build_bone_fields() {
        let bp = blueprint::parse_blueprint(
            r#"UnitBlueprint {
                Display = {
                    AnimationBuild = '/units/ueb0101/ueb0101_abuild.sca',
                    AnimationBuildRate = 4,
                    AnimationFinishBuildLand = '/units/ueb0102/ueb0102_aplatform.sca',
                    AnimationUpgrade = '/units/ueb0102/ueb0102_aupgrade.sca',
                    AnimationActivate = '/units/uab1103/uab1103_apump.sca',
                    AnimationLand = '/units/uea0104/uea0104_atakeoff01.sca',
                    AnimationTakeOff = '/units/ura0104/ura0104_atakeoff.sca',
                    AnimationPermOpen = '/units/uaa0104/uaa0104_aopen01.sca',
                    AnimationFire = '/units/xeb2306/xeb2306_afire.sca',
                    AnimationReload = '/units/xel0306/xel0306_aload.sca',
                    AnimationWater = '/units/uel0105/uel0105_awheels.sca',
                    MovementEffects = {
                        Land = {
                            Treads = { ScrollTreads = true },
                            Effects = { { Type = 'SeraphimGroundFX02' } },
                        },
                    },
                },
                General = {
                    BuildBones = {
                        BuildAttachBone = 'Attachpoint',
                        BuildEffectBones = { 'Muzzle01', 'Muzzle02' },
                    },
                },
                Physics = { MotionType = 'RULEUMT_Land' },
                Weapon = {
                    {
                        Label = 'HeavyGun',
                        RackRecoilDistance = -4,
                        RackRecoilReturnSpeed = 8,
                        WeaponUnpackAnimation = '/units/uel0304/uel0304_aactivate.sca',
                        WeaponUnpackAnimationRate = 2,
                    },
                },
            }"#,
        )
        .unwrap();
        let info = parse_unit_display_info(&bp);
        assert_eq!(info.build_rate, 4.0);
        assert_eq!(info.finish_build_anim.as_deref(), Some("units/ueb0102/ueb0102_aplatform.sca"));
        assert_eq!(info.upgrade_anim.as_deref(), Some("units/ueb0102/ueb0102_aupgrade.sca"));
        assert_eq!(info.activate_anim.as_deref(), Some("units/uab1103/uab1103_apump.sca"));
        assert_eq!(info.land_anim.as_deref(), Some("units/uea0104/uea0104_atakeoff01.sca"));
        assert_eq!(info.takeoff_anim.as_deref(), Some("units/ura0104/ura0104_atakeoff.sca"));
        assert_eq!(info.perm_open_anim.as_deref(), Some("units/uaa0104/uaa0104_aopen01.sca"));
        assert_eq!(info.fire_anim.as_deref(), Some("units/xeb2306/xeb2306_afire.sca"));
        assert_eq!(info.reload_anim.as_deref(), Some("units/xel0306/xel0306_aload.sca"));
        assert_eq!(info.water_anim.as_deref(), Some("units/uel0105/uel0105_awheels.sca"));
        assert_eq!(info.build_attach_bone.as_deref(), Some("Attachpoint"));
        assert_eq!(info.build_effect_bones, vec!["Muzzle01".to_string(), "Muzzle02".to_string()]);
        assert!(info.has_treads && info.has_hover_fx);
        assert_eq!(info.weapons[0].unpack_anim.as_deref(), Some("units/uel0304/uel0304_aactivate.sca"));
        assert_eq!(info.weapons[0].unpack_rate, 2.0);
        assert_eq!(info.weapons[0].recoil_return_speed, 8.0);
    }
}
