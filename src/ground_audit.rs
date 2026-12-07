//! Phase 139: ground contact audit (`farust ground-audit`).
//!
//! Spawns every roster unit and structure of each faction on two synthetic maps (flat and a
//! uniform 15° slope), builds real render frames with [`crate::play::build_skirmish_render_frame`]
//! (the code path the game uses to place, pose and skin units), applies the frame's bone
//! palette to the mesh template on the CPU exactly like the instanced vertex shader, and reports
//! the gap between the lowest rendered vertex and the terrain surface under it.
//!
//! Render-side only: the sim is only stepped to settle spawn state; nothing here changes it.

use std::collections::BTreeMap;
use std::path::Path;

use crate::camera::OrbitCamera;
use crate::flowfield::NavDomain;
use crate::play::{PlaySession, UnitMeshCache, sample_terrain_y};
use crate::scmap::{ScMap, WaterInfo};
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Catalog, Command, MotionKind, Skirmish};

/// Contact bar of the Phase 139 exit: lowest rendered vertex at most this far above the terrain.
pub const CONTACT_TOLERANCE: f32 = 0.02;
/// Slope of the inclined audit map (degrees).
pub const AUDIT_SLOPE_DEG: f32 = 15.0;

/// Synthetic map edge (world units, one heightmap sample per unit like FA).
const MAP_SIZE: u32 = 1024;
/// Spacing of the spawn grid (world units); wide enough for experimentals.
const CELL: f32 = 72.0;
/// Base height of both maps (keeps the slope above zero).
const BASE_Y: f32 = 40.0;

/// What the unit is expected to do relative to the ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContactClass {
    /// Land units and structures: must touch the ground (gap within the tolerance).
    Ground,
    /// Hover units: keep their intended hover height (reported, not in the bar).
    Hover,
    /// Aircraft: keep their flight altitude (reported, not in the bar).
    Air,
    /// Ships: float on water (the dry audit maps do not apply).
    Naval,
}

impl ContactClass {
    pub fn label(self) -> &'static str {
        match self {
            ContactClass::Ground => "ground",
            ContactClass::Hover => "hover",
            ContactClass::Air => "air",
            ContactClass::Naval => "naval",
        }
    }
}

/// One unit on one map.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Contact {
    /// Lowest rendered vertex minus the terrain under it (positive = floating).
    pub gap: f32,
    /// Largest height above the terrain of the four corners of the hull's base plane (the
    /// template `y = 0` plane through the mesh origin; positive = a corner hangs in the air,
    /// e.g. an unpitched hull on a slope or a level structure over falling ground).
    pub hole: f32,
    /// Lowest vertex of the rest pose above the mesh origin (world units). `> 0` only for meshes
    /// FA itself draws above the ground (hovering bots, Seraphim air factories).
    pub rest_floor: f32,
    /// Angle between the hull up axis and the terrain normal (degrees).
    pub tilt_err_deg: f32,
    /// The bone palette was applied (animated rig posed this frame).
    pub posed: bool,
}

/// One audited unit type.
#[derive(Debug, Clone)]
pub struct GroundRow {
    pub id: String,
    pub faction: String,
    pub class: ContactClass,
    pub structure: bool,
    pub flat: Option<Contact>,
    pub slope: Option<Contact>,
    /// Worst frame while driving / walking on flat ground (mobile units only).
    pub moving: Option<Contact>,
    /// The unit's settled wreck on the flat / sloped map.
    pub wreck_flat: Option<Contact>,
    pub wreck_slope: Option<Contact>,
}

impl GroundRow {
    /// A wreck corner or its lowest vertex hangs above the terrain.
    pub fn wreck_fails(&self) -> bool {
        [self.wreck_flat, self.wreck_slope]
            .iter()
            .flatten()
            .any(|c| c.gap - c.rest_floor.max(0.0) > CONTACT_TOLERANCE || c.hole > CONTACT_TOLERANCE)
    }
}

impl GroundRow {
    /// In the Phase 139 bar: land units and structures.
    pub fn in_bar(&self) -> bool {
        self.class == ContactClass::Ground
    }

    /// The FA mesh itself sits above its origin (drawn hovering by FA too): its lowest vertex
    /// is held at that design height instead of the terrain.
    pub fn fa_elevated(&self) -> bool {
        [self.flat, self.slope].iter().flatten().any(|c| c.rest_floor > CONTACT_TOLERANCE)
    }

    /// Fails the bar on any map: the lowest vertex more than the tolerance above the terrain
    /// (above its FA design height for [`Self::fa_elevated`] meshes), or a base corner hanging
    /// in the air by more than the tolerance.
    pub fn fails(&self) -> bool {
        self.in_bar()
            && [self.flat, self.slope, self.moving]
                .iter()
                .flatten()
                .any(|c| c.gap - c.rest_floor.max(0.0) > CONTACT_TOLERANCE || c.hole > CONTACT_TOLERANCE)
    }
}

/// Synthetic audit map: flat (`slope_deg == 0`) or rising along +X at `slope_deg`.
pub fn synthetic_scmap(slope_deg: f32) -> ScMap {
    let n = MAP_SIZE;
    let stride = n as usize + 1;
    let tan = slope_deg.to_radians().tan();
    // Integer height steps per sample so the slope is exactly uniform.
    let (scale, step) = if tan > 0.0 { (tan / 64.0, 64u32) } else { (1.0 / 128.0, 0) };
    let base = (BASE_Y / scale).round() as u32;
    let mut hm = vec![0u16; stride * stride];
    for z in 0..stride {
        for x in 0..stride {
            hm[z * stride + x] = (base + step * x as u32).min(u16::MAX as u32) as u16;
        }
    }
    ScMap {
        version_major: 2,
        version_minor: 60,
        map_width: n as f32,
        map_height: n as f32,
        preview_dds: vec![],
        heightmap_width: n,
        heightmap_height: n,
        height_scale: scale,
        heightmap: hm,
        terrain_shader: String::new(),
        background_path: String::new(),
        sky_cubemap_path: String::new(),
        cubemaps: vec![],
        lighting: crate::scmap::ScMapLighting::default(),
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
        terrain_textures: None,
    }
}

/// Height of the drawn terrain at `(wx, wz)` (the mesh triangles, water surface on top).
pub fn terrain_mesh_y(scmap: &ScMap, wx: f32, wz: f32) -> f32 {
    let y = crate::scene::sample_terrain_mesh_height(scmap, wx, wz);
    if scmap.water.has_water { y.max(scmap.water.elevation) } else { y }
}

/// The unit's contact class as the renderer draws it (hover: the sim's hover motion type or
/// the renderer's hover model, e.g. FA's hovering Seraphim sniper bot).
fn classify(t: &crate::skirmish::UnitType, meshes: &UnitMeshCache) -> ContactClass {
    match t.domain {
        NavDomain::Air => ContactClass::Air,
        NavDomain::Naval => ContactClass::Naval,
        _ if t.motion.motion_kind == MotionKind::Hover || meshes.living.is_hover_model(&t.id) => ContactClass::Hover,
        _ => ContactClass::Ground,
    }
}

/// Spawn positions of `n` units on the audit grid.
fn grid_positions(n: usize) -> Vec<(f32, f32)> {
    let cols = ((MAP_SIZE as f32 - CELL) / CELL).floor().max(1.0) as usize;
    (0..n).map(|i| (CELL * (1 + i % cols) as f32, CELL * (1 + i / cols) as f32)).collect()
}

/// Measures every type in `ids` on `scmap`: one world, the camera on each unit in turn.
/// `moving`: mobile units drive / walk (+X) and the worst of several animation frames counts.
fn measure_world(
    catalog: &Catalog,
    meshes: &UnitMeshCache,
    scmap: &ScMap,
    faction: usize,
    ids: &[String],
    moving: bool,
) -> BTreeMap<String, Contact> {
    let mut out: BTreeMap<String, Contact> = BTreeMap::new();
    let positions = grid_positions(ids.len());
    let rows = positions.iter().map(|p| p.1).fold(0.0f32, f32::max);
    if rows + CELL > MAP_SIZE as f32 {
        eprintln!("ground-audit: {} units do not fit the audit map", ids.len());
    }
    let n = MAP_SIZE as i64;
    let other = (faction + 1) % catalog.factions.len().max(1);
    let Ok(mut w) = Skirmish::new(
        catalog.clone(),
        crate::pathfinding::PathGrid::new((n / 4) as u32, (n / 4) as u32, 4 * SCALE),
        (n * SCALE, n * SCALE),
        vec![],
        &[
            ArmySetup { name: "A".into(), faction, start: (8 * SCALE, 8 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: other, start: ((n - 8) * SCALE, (n - 8) * SCALE), team: 1 },
        ],
        139,
    ) else {
        return out;
    };
    let mut spawned = Vec::new();
    for (id, &(x, z)) in ids.iter().zip(&positions) {
        let pos = ((x * SCALE as f32) as i64, (z * SCALE as f32) as i64);
        if let Some(uid) = w.spawn_unit(0, id, pos) {
            if moving && w.unit(uid).is_some_and(|u| u.speed > 0 && !u.role.is_structure()) {
                let dest = (pos.0 + 30 * SCALE, pos.1);
                w.issue(0, Command::Move { units: vec![uid], x: dest.0, y: dest.1, queue: false });
            }
            spawned.push((id.clone(), uid));
        }
    }
    let mut sess = PlaySession::new(w, 0, false, 1);
    sess.selected.clear();
    let mut cam = OrbitCamera::for_map(MAP_SIZE as f32, MAP_SIZE as f32, BASE_Y, 16.0 / 9.0);
    cam.distance = 60.0;
    cam.pitch = 0.9;
    let step = |sess: &mut PlaySession, ticks: usize| {
        for _ in 0..ticks {
            sess.interp.borrow_mut().capture_before_step(&sess.world);
            sess.world.step();
        }
    };
    // Settle spawn state (aircraft lift off, rigs pick their clip, movers reach speed).
    step(&mut sess, if moving { 12 } else { 6 });
    let samples = if moving { 5 } else { 1 };
    for k in 0..samples {
        if k > 0 {
            step(&mut sess, 1);
        }
        sess.interp.borrow_mut().set_alpha(if moving { 0.2 * k as f32 } else { 1.0 });
        for (id, uid) in &spawned {
            let Some(u) = sess.world.unit(*uid) else { continue };
            if moving && (u.speed == 0 || u.role.is_structure()) {
                continue;
            }
            let Some(c) = measure_unit(&sess, meshes, scmap, &mut cam, *uid) else { continue };
            out.entry(id.clone())
                .and_modify(|w| {
                    w.gap = w.gap.max(c.gap);
                    w.hole = w.hole.max(c.hole);
                    w.tilt_err_deg = w.tilt_err_deg.max(c.tilt_err_deg);
                    w.posed |= c.posed;
                })
                .or_insert(c);
        }
    }
    out
}

/// Renders one frame with the camera on unit `uid` and measures its mesh instance (the record
/// the frame builder emitted for it, its bone palette applied like the vertex shader).
pub(crate) fn measure_unit(
    sess: &PlaySession,
    meshes: &UnitMeshCache,
    scmap: &ScMap,
    cam: &mut OrbitCamera,
    uid: crate::skirmish::UnitId,
) -> Option<Contact> {
    let u = sess.world.unit(uid)?;
    let (ux, uz) = (u.pos.x as f32 / SCALE as f32, u.pos.y as f32 / SCALE as f32);
    cam.target = [ux, sample_terrain_y(scmap, ux, uz), uz];
    // Two frames: the first primes the per-unit animation / motion state.
    let _ = crate::play::build_skirmish_render_frame(sess, scmap, meshes, cam);
    let (batches, _) = crate::play::build_skirmish_render_frame(sess, scmap, meshes, cam);
    let palette = meshes.living.palette_snapshot();
    // Unit records follow the wreck records in live-unit order (none die in the audit worlds);
    // fall back to the type's first record.
    let is_unit_key =
        |r: &&crate::gpu_cull::CullRecord| batches.keys.get(r.lod[0] as usize).is_some_and(|k| *k == u.type_id);
    let idx = sess.world.units().position(|w| w.id == uid)?;
    let rec = batches.records.get(idx).filter(is_unit_key).or_else(|| batches.records.iter().find(is_unit_key))?;
    let mesh = meshes.mesh_for(&u.type_id, u.role);
    measure_instance(scmap, &rec.inst, &mesh.positions, &palette, |vi| meshes.living.vertex_bone(&u.type_id, vi))
}

/// Settled wrecks of every type in `ids` on `scmap`, placed by [`crate::play::wreck_placement`]
/// with the pose [`crate::render_prep::LivingBattlefield::wreck_pose`] gives them.
fn measure_wrecks(
    catalog: &Catalog,
    meshes: &UnitMeshCache,
    scmap: &ScMap,
    ids: &[String],
) -> BTreeMap<String, Contact> {
    let mut out = BTreeMap::new();
    for (i, (id, (x, z))) in ids.iter().zip(grid_positions(ids.len())).enumerate() {
        let Some(t) = catalog.get(id) else { continue };
        let w = crate::skirmish::Wreck {
            id: 100_000 + i as u32,
            type_id: id.clone(),
            pos: crate::sim::Vec2 { x: (x * SCALE as f32) as i64, y: (z * SCALE as f32) as i64 },
            mass_left: 1,
        };
        let Some(wt) = meshes.living.wreck_pose(&w, scmap) else { continue };
        let mesh = meshes.mesh_for(id, t.role);
        let (pos, l, up, fw, s) = crate::play::wreck_placement(scmap, catalog, &w, &wt, Some(mesh.half_ext), 1.0);
        let inst = crate::viewer::GpuUnitInstance::from_basis(pos, l, up, fw, [s; 3], [1.0; 4], [0.0; 4]);
        if let Some(c) = measure_instance(scmap, &inst, &mesh.positions, &[], |_| 0.0) {
            out.insert(id.clone(), c);
        }
    }
    out
}

/// Applies the instanced vertex shader (bone palette, then the instance's 3x4 rows) to every
/// template vertex and measures it against the rendered terrain.
pub(crate) fn measure_instance(
    scmap: &ScMap,
    inst: &crate::viewer::GpuUnitInstance,
    positions: &[[f32; 3]],
    palette: &[[[f32; 4]; 4]],
    bone_of: impl Fn(usize) -> f32,
) -> Option<Contact> {
    if positions.is_empty() {
        return None;
    }
    let posed = inst.extra[0] >= 0.5;
    let base = (inst.extra[0] - 0.75).max(0.0) as usize;
    let world = |p: [f32; 3]| {
        [
            inst.row0[0] * p[0] + inst.row0[1] * p[1] + inst.row0[2] * p[2] + inst.row0[3],
            inst.row1[0] * p[0] + inst.row1[1] * p[1] + inst.row1[2] * p[2] + inst.row1[3],
            inst.row2[0] * p[0] + inst.row2[1] * p[1] + inst.row2[2] * p[2] + inst.row2[3],
        ]
    };
    let mut gap = f32::INFINITY;
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    let mut rest_min = f32::INFINITY;
    for (vi, &p) in positions.iter().enumerate() {
        rest_min = rest_min.min(p[1]);
        let lp = if posed {
            let b = base + (bone_of(vi).max(0.0) + 0.5) as usize;
            palette.get(b).map_or(p, |m| crate::sca::skin_point(m, p))
        } else {
            p
        };
        for k in 0..3 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
        let wp = world(lp);
        gap = gap.min(wp[1] - terrain_mesh_y(scmap, wp[0], wp[2]));
    }
    // Hull base: the four rest-pose footprint corners of the template on its origin plane.
    let hole = [[min[0], min[2]], [max[0], min[2]], [min[0], max[2]], [max[0], max[2]]]
        .iter()
        .map(|c| {
            let wp = world([c[0], 0.0, c[1]]);
            wp[1] - terrain_mesh_y(scmap, wp[0], wp[2])
        })
        .fold(f32::NEG_INFINITY, f32::max);
    let scale = (inst.row0[0] * inst.row0[0] + inst.row1[0] * inst.row1[0] + inst.row2[0] * inst.row2[0]).sqrt();
    let rest_floor = rest_min * scale;
    let up = normalize([inst.row0[1], inst.row1[1], inst.row2[1]]);
    let (cx, cz) = (inst.row0[3], inst.row2[3]);
    let e = 1.0;
    let n = normalize([
        terrain_mesh_y(scmap, cx - e, cz) - terrain_mesh_y(scmap, cx + e, cz),
        2.0 * e,
        terrain_mesh_y(scmap, cx, cz - e) - terrain_mesh_y(scmap, cx, cz + e),
    ]);
    let tilt_err_deg = (up[0] * n[0] + up[1] * n[1] + up[2] * n[2]).clamp(-1.0, 1.0).acos().to_degrees();
    Some(Contact { gap, hole, rest_floor, tilt_err_deg, posed })
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / l, v[1] / l, v[2] / l]
}

/// Audits every faction (or only `only`, a faction key prefix) of `catalog`.
pub fn audit(game_dir: Option<&Path>, catalog: &Catalog, only: Option<&str>) -> Vec<GroundRow> {
    let meshes = UnitMeshCache::load(game_dir, catalog);
    let flat = synthetic_scmap(0.0);
    let slope = synthetic_scmap(AUDIT_SLOPE_DEG);
    let mut rows = Vec::new();
    for (fi, f) in catalog.factions.iter().enumerate() {
        if only.is_some_and(|o| !f.key.to_ascii_lowercase().starts_with(&o.to_ascii_lowercase())) {
            continue;
        }
        let ids: Vec<String> = catalog.faction_roster(fi).iter().map(|t| t.id.clone()).collect();
        if ids.is_empty() {
            continue;
        }
        let on_flat = measure_world(catalog, &meshes, &flat, fi, &ids, false);
        let on_slope = measure_world(catalog, &meshes, &slope, fi, &ids, false);
        let on_move = measure_world(catalog, &meshes, &flat, fi, &ids, true);
        let wreck_flat = measure_wrecks(catalog, &meshes, &flat, &ids);
        let wreck_slope = measure_wrecks(catalog, &meshes, &slope, &ids);
        for id in &ids {
            let Some(t) = catalog.get(id) else { continue };
            rows.push(GroundRow {
                id: id.clone(),
                faction: f.key.clone(),
                class: classify(t, &meshes),
                structure: t.role.is_structure(),
                flat: on_flat.get(id).copied(),
                slope: on_slope.get(id).copied(),
                moving: on_move.get(id).copied(),
                wreck_flat: wreck_flat.get(id).copied(),
                wreck_slope: wreck_slope.get(id).copied(),
            });
        }
    }
    rows
}

/// Real-map surface check of one `.scmap` on a grid of land points: how far the pre-Phase-139
/// placement (the bilinear heightmap) and the current one ([`sample_terrain_y`]) sit above the
/// drawn terrain mesh ([`terrain_mesh_y`]), and how far the map's props sit above it.
#[derive(Debug, Clone, Default)]
pub struct MapSurface {
    pub map: String,
    pub heightmap: u32,
    pub mesh_step: u32,
    /// Largest `bilinear - terrain_mesh_y` (positive = units floated above the mesh before).
    pub max_above: f32,
    /// Mean `|bilinear - terrain_mesh_y|`.
    pub mean_abs: f32,
    /// Largest `|sample_terrain_y - terrain_mesh_y|` (current placement; 0 when exact).
    pub placement_err: f32,
    pub props: usize,
    /// Largest prop origin height above the drawn terrain.
    pub prop_max_above: f32,
    /// Props whose origin is more than [`CONTACT_TOLERANCE`] above / below the drawn terrain.
    pub props_above: usize,
    pub props_below: usize,
}

/// Placement sampler vs drawn terrain on `scmap` (land points, quarter-cell grid).
pub fn map_surface(name: &str, scmap: &ScMap) -> MapSurface {
    let (hw, hh) = (scmap.heightmap_width, scmap.heightmap_height);
    let mut out = MapSurface {
        map: name.to_string(),
        heightmap: hw.max(hh),
        mesh_step: (hw.max(hh) / 512).max(1),
        ..Default::default()
    };
    if hw == 0 || hh == 0 {
        return out;
    }
    let (mw, mh) = (scmap.map_width.max(1.0), scmap.map_height.max(1.0));
    let water = if scmap.water.has_water { scmap.water.elevation } else { f32::NEG_INFINITY };
    let n = 400usize;
    let (mut sum, mut cnt) = (0.0f64, 0usize);
    out.max_above = f32::NEG_INFINITY;
    for iz in 0..n {
        for ix in 0..n {
            let x = (ix as f32 + 0.37) * mw / n as f32;
            let z = (iz as f32 + 0.61) * mh / n as f32;
            let m = terrain_mesh_y(scmap, x, z);
            if m <= water + 0.05 {
                continue;
            }
            let d = crate::scene::sample_scmap_height(scmap, x, z).max(water) - m;
            out.placement_err = out.placement_err.max((sample_terrain_y(scmap, x, z) - m).abs());
            out.max_above = out.max_above.max(d);
            sum += d.abs() as f64;
            cnt += 1;
        }
    }
    out.mean_abs = (sum / cnt.max(1) as f64) as f32;
    if cnt == 0 {
        out.max_above = 0.0;
    }
    if let Some(tt) = &scmap.terrain_textures {
        out.props = tt.props.len();
        out.prop_max_above = tt
            .props
            .iter()
            .map(|p| p.position[1] - terrain_mesh_y(scmap, p.position[0], p.position[2]))
            .fold(0.0f32, f32::max);
        for p in &tt.props {
            let d = p.position[1] - terrain_mesh_y(scmap, p.position[0], p.position[2]);
            if d > CONTACT_TOLERANCE {
                out.props_above += 1;
            } else if d < -CONTACT_TOLERANCE {
                out.props_below += 1;
            }
        }
    }
    out
}

/// Per-faction summary of the Phase 139 bar.
#[derive(Debug, Clone, Default)]
pub struct FactionSummary {
    pub faction: String,
    /// Land units and structures (the bar).
    pub units: usize,
    /// Largest / mean lowest-vertex gap over flat, slope and moving (above the FA design height
    /// for [`GroundRow::fa_elevated`] meshes).
    pub max_gap: f32,
    pub mean_gap: f32,
    /// Largest base-corner hang over flat, slope and moving.
    pub max_hole: f32,
    pub failures: usize,
    /// Meshes FA draws above their origin (held at that height, listed, not failures).
    pub fa_elevated: Vec<String>,
    /// Wrecks of every type of the faction (all classes) and those with a hanging corner / gap.
    pub wrecks: usize,
    pub wreck_max_gap: f32,
    pub wreck_failures: usize,
}

fn excess(c: &Contact) -> f32 {
    c.gap - c.rest_floor.max(0.0)
}

/// Per-faction summary in faction order of `rows`.
pub fn summarize(rows: &[GroundRow]) -> Vec<FactionSummary> {
    let mut order: Vec<String> = Vec::new();
    for r in rows {
        if !order.contains(&r.faction) {
            order.push(r.faction.clone());
        }
    }
    order
        .into_iter()
        .map(|f| {
            let all: Vec<&GroundRow> = rows.iter().filter(|r| r.faction == f).collect();
            let bar: Vec<&&GroundRow> = all.iter().filter(|r| r.in_bar()).collect();
            let cs: Vec<Contact> = bar.iter().flat_map(|r| [r.flat, r.slope, r.moving]).flatten().collect();
            let ws: Vec<Contact> = all.iter().flat_map(|r| [r.wreck_flat, r.wreck_slope]).flatten().collect();
            FactionSummary {
                units: bar.len(),
                max_gap: cs.iter().map(excess).fold(f32::NEG_INFINITY, f32::max),
                mean_gap: cs.iter().map(excess).sum::<f32>() / cs.len().max(1) as f32,
                max_hole: cs.iter().map(|c| c.hole).fold(f32::NEG_INFINITY, f32::max),
                failures: bar.iter().filter(|r| r.fails()).count(),
                fa_elevated: bar.iter().filter(|r| r.fa_elevated()).map(|r| r.id.clone()).collect(),
                wrecks: all.iter().filter(|r| r.wreck_flat.is_some() || r.wreck_slope.is_some()).count(),
                wreck_max_gap: ws.iter().map(|c| excess(c).max(c.hole)).fold(f32::NEG_INFINITY, f32::max),
                wreck_failures: all.iter().filter(|r| r.wreck_fails()).count(),
                faction: f,
            }
        })
        .collect()
}

fn fmt_c(c: Option<Contact>) -> String {
    match c {
        Some(c) => format!("{:>7.3} {:>7.3} {:>5.1}", c.gap, c.hole, c.tilt_err_deg),
        None => format!("{:>7} {:>7} {:>5}", "-", "-", "-"),
    }
}

fn json_c(c: Option<Contact>) -> String {
    match c {
        Some(c) => format!(
            "{{\"gap\":{:.4},\"hole\":{:.4},\"rest_floor\":{:.4},\"tilt_err_deg\":{:.2},\"posed\":{}}}",
            c.gap, c.hole, c.rest_floor, c.tilt_err_deg, c.posed
        ),
        None => "null".into(),
    }
}

/// `farust ground-audit [GAME_DIR] [--json] [--faction F] [--all] [--maps ID,..|all]`
pub fn cmd_ground_audit(args: &[String]) -> Result<(), String> {
    let mut game_dir = None;
    let mut json = false;
    let mut all = false;
    let mut only: Option<String> = None;
    let mut maps: Vec<String> = Vec::new();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--all" => all = true,
            "--faction" => {
                only = args.get(i + 1).cloned();
                i += 1;
            }
            "--maps" => {
                maps = args.get(i + 1).map(|m| m.split(',').map(str::to_string).collect()).unwrap_or_default();
                i += 1;
            }
            a if !a.starts_with("--") => game_dir = Some(std::path::PathBuf::from(a)),
            a => return Err(format!("ground-audit: unknown flag {a}")),
        }
        i += 1;
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return Err(format!("ground-audit needs the FA install (no units.scd under {})", game_dir.display()));
    }
    if !maps.is_empty() {
        return cmd_map_surfaces(&game_dir, &maps, json);
    }
    let catalog = Catalog::load(&game_dir)?;
    let rows = audit(Some(game_dir.as_path()), &catalog, only.as_deref());
    let summary = summarize(&rows);
    let fails: usize = summary.iter().map(|s| s.failures + s.wreck_failures).sum();
    if json {
        let items: Vec<String> = rows
            .iter()
            .filter(|r| all || r.in_bar())
            .map(|r| {
                format!(
                    "{{\"id\":\"{}\",\"faction\":\"{}\",\"class\":\"{}\",\"structure\":{},\"fa_elevated\":{},\"flat\":{},\"slope\":{},\"moving\":{},\"wreck_flat\":{},\"wreck_slope\":{},\"fails\":{},\"wreck_fails\":{}}}",
                    r.id,
                    r.faction,
                    r.class.label(),
                    r.structure,
                    r.fa_elevated(),
                    json_c(r.flat),
                    json_c(r.slope),
                    json_c(r.moving),
                    json_c(r.wreck_flat),
                    json_c(r.wreck_slope),
                    r.fails(),
                    r.wreck_fails()
                )
            })
            .collect();
        let sums: Vec<String> = summary
            .iter()
            .map(|s| {
                format!(
                    "{{\"faction\":\"{}\",\"units\":{},\"max_gap\":{:.4},\"mean_gap\":{:.4},\"max_hole\":{:.4},\"failures\":{},\"fa_elevated\":[{}],\"wrecks\":{},\"wreck_max_gap\":{:.4},\"wreck_failures\":{}}}",
                    s.faction,
                    s.units,
                    s.max_gap,
                    s.mean_gap,
                    s.max_hole,
                    s.failures,
                    s.fa_elevated.iter().map(|id| format!("\"{id}\"")).collect::<Vec<_>>().join(","),
                    s.wrecks,
                    s.wreck_max_gap,
                    s.wreck_failures
                )
            })
            .collect();
        println!(
            "{{\"tolerance\":{CONTACT_TOLERANCE},\"slope_deg\":{AUDIT_SLOPE_DEG},\"failures\":{fails},\"factions\":[{}],\"units\":[{}]}}",
            sums.join(","),
            items.join(",")
        );
    } else {
        println!(
            "{:<22} {:<9} {:<6} {:>7} {:>7} {:>5} | {:>7} {:>7} {:>5} | {:>7} {:>7} {:>5}",
            "id", "faction", "class", "flat", "hole", "tilt", "slope", "hole", "tilt", "moving", "hole", "tilt"
        );
        for r in rows.iter().filter(|r| all || r.in_bar() || r.wreck_fails()) {
            println!(
                "{:<22} {:<9} {:<6} {} | {} | {}{}{}{}",
                r.id,
                r.faction,
                if r.structure { "struct" } else { r.class.label() },
                fmt_c(r.flat),
                fmt_c(r.slope),
                fmt_c(r.moving),
                if r.fa_elevated() { "  fa-elevated" } else { "" },
                if r.fails() { "  FAIL" } else { "" },
                if r.wreck_fails() { "  WRECK" } else { "" }
            );
        }
        println!();
        println!(
            "faction    units  max_gap  mean_gap  max_hole  failures | wrecks  max_gap  failures   (tolerance {CONTACT_TOLERANCE}, slope {AUDIT_SLOPE_DEG} deg)"
        );
        for s in &summary {
            println!(
                "{:<9} {:>6}  {:>7.3}  {:>8.4}  {:>8.3}  {:>8} | {:>6}  {:>7.3}  {:>8}",
                s.faction,
                s.units,
                s.max_gap,
                s.mean_gap,
                s.max_hole,
                s.failures,
                s.wrecks,
                s.wreck_max_gap,
                s.wreck_failures
            );
        }
        for s in summary.iter().filter(|s| !s.fa_elevated.is_empty()) {
            println!(
                "{}: FA draws these meshes above their origin (held at that height): {}",
                s.faction,
                s.fa_elevated.join(" ")
            );
        }
        let others = rows.iter().filter(|r| !r.in_bar()).count();
        println!("ground-contact failures: {fails} ({others} hover / air / naval units listed with --all)");
    }
    if fails > 0 { Err(format!("ground-audit: {fails} unit types do not touch the ground")) } else { Ok(()) }
}

/// `farust ground-audit --maps ID,ID|all`: placement sampler vs drawn terrain on real maps.
fn cmd_map_surfaces(game_dir: &Path, maps: &[String], json: bool) -> Result<(), String> {
    let listed = crate::scenario::list_maps(game_dir)?;
    let all = maps.iter().any(|m| m == "all");
    let mut rows = Vec::new();
    for m in &listed {
        if !all && !maps.iter().any(|w| w.eq_ignore_ascii_case(&m.id)) {
            continue;
        }
        let Some(path) = m.scmap_path.as_deref() else { continue };
        let Ok(sm) = ScMap::parse_file(path) else { continue };
        rows.push(map_surface(&m.id, &sm));
    }
    if json {
        let items: Vec<String> = rows
            .iter()
            .map(|r| {
                format!(
                    "{{\"map\":\"{}\",\"heightmap\":{},\"mesh_step\":{},\"old_max_above\":{:.4},\"old_mean_abs\":{:.4},\"placement_err\":{:.5},\"props\":{},\"prop_max_above\":{:.4},\"props_above\":{},\"props_below\":{}}}",
                    r.map,
                    r.heightmap,
                    r.mesh_step,
                    r.max_above,
                    r.mean_abs,
                    r.placement_err,
                    r.props,
                    r.prop_max_above,
                    r.props_above,
                    r.props_below
                )
            })
            .collect();
        println!("[{}]", items.join(","));
    } else {
        println!(
            "{:<28} {:>5} {:>4} {:>9} {:>9} {:>9} {:>6} {:>9} {:>6} {:>6}",
            "map", "hm", "step", "old_max", "old_mean", "now_err", "props", "prop_max", "above", "below"
        );
        for r in &rows {
            println!(
                "{:<28} {:>5} {:>4} {:>9.3} {:>9.4} {:>9.5} {:>6} {:>9.3} {:>6} {:>6}",
                r.map,
                r.heightmap,
                r.mesh_step,
                r.max_above,
                r.mean_abs,
                r.placement_err,
                r.props,
                r.prop_max_above,
                r.props_above,
                r.props_below
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1024-sample map (drawn with mesh step 2, like FA 20 km maps) with bumpy heights.
    fn bumpy_scmap() -> ScMap {
        let mut sm = synthetic_scmap(0.0);
        let stride = sm.heightmap_width as usize + 1;
        let mut seed = 0x9e37_79b9_u32;
        for h in sm.heightmap.iter_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *h = 5000 + (seed % 2000) as u16;
        }
        assert_eq!(sm.heightmap.len(), stride * stride);
        sm
    }

    fn test_world(scmap_size: i64) -> Skirmish {
        Skirmish::new(
            crate::skirmish::tests::test_catalog(),
            crate::pathfinding::PathGrid::new((scmap_size / 4) as u32, (scmap_size / 4) as u32, 4 * SCALE),
            (scmap_size * SCALE, scmap_size * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (8 * SCALE, 8 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (1000 * SCALE, 1000 * SCALE), team: 1 },
            ],
            139,
        )
        .unwrap()
    }

    #[test]
    fn placement_sampler_matches_the_drawn_terrain_triangles() {
        let sm = bumpy_scmap();
        assert_eq!(crate::scene::terrain_mesh_step(&sm), 2);
        let (verts, idx) = crate::scene::build_terrain_mesh(&sm, None);
        // Every drawn triangle: its centroid and an edge midpoint sit exactly on the sampler.
        let mut max_err = 0.0f32;
        for tri in idx.chunks(3).step_by(97).take(4000) {
            let p: Vec<[f32; 3]> = tri.iter().map(|&i| verts[i as usize].position).collect();
            for w in [[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0], [0.5, 0.5, 0.0], [0.2, 0.1, 0.7]] {
                let q: [f32; 3] = std::array::from_fn(|k| p[0][k] * w[0] + p[1][k] * w[1] + p[2][k] * w[2]);
                max_err = max_err.max((sample_terrain_y(&sm, q[0], q[2]) - q[1]).abs());
            }
        }
        assert!(max_err < 1e-3, "placement differs from the drawn terrain by {max_err}");
        // The bilinear heightmap does not (the pre-Phase-139 placement).
        let x = 101.0;
        let z = 33.0;
        let bilinear = crate::scene::sample_scmap_height(&sm, x, z);
        assert!((bilinear - sample_terrain_y(&sm, x, z)).abs() > 1e-3);
    }

    #[test]
    fn ground_tilt_follows_a_planar_slope() {
        let sm = synthetic_scmap(AUDIT_SLOPE_DEG);
        let t = AUDIT_SLOPE_DEG.to_radians();
        // Facing +X (up the slope): nose up by the slope, no roll.
        let (p, r) = crate::render_prep::ground_tilt(&sm, [300.0, 300.0], std::f32::consts::FRAC_PI_2, [1.5, 2.5]);
        assert!((p - t).abs() < 1e-3 && r.abs() < 1e-3, "{p} {r}");
        // Facing +Z: the local +X side is uphill, so the roll raises it (negative roll).
        let (p, r) = crate::render_prep::ground_tilt(&sm, [300.0, 300.0], 0.0, [1.5, 2.5]);
        assert!(p.abs() < 1e-3 && (r + t).abs() < 1e-3, "{p} {r}");
        // The tilted base plane meets the slope at every corner; a level one hangs.
        for yaw in [0.0f32, 0.7, 2.0, 4.0] {
            let (p, r) = crate::render_prep::ground_tilt(&sm, [300.0, 300.0], yaw, [1.5, 2.5]);
            let (l, _, fw) = crate::render_prep::ypr_basis(yaw, p, r);
            let y = sample_terrain_y(&sm, 300.0, 300.0);
            let hang = crate::render_prep::footprint_hang(&sm, [300.0, y, 300.0], l, fw, [1.5, 2.5]);
            assert!(hang.abs() < 0.01, "yaw {yaw}: hang {hang}");
            let (l0, _, f0) = crate::render_prep::ypr_basis(yaw, 0.0, 0.0);
            assert!(crate::render_prep::footprint_hang(&sm, [300.0, y, 300.0], l0, f0, [1.5, 2.5]) > 0.3);
        }
        // A level structure drops onto the low side of its footprint.
        let drop = crate::render_prep::footprint_drop(&sm, [300.0, 300.0], [2.0, 2.0]);
        assert!((drop + 2.0 * t.tan()).abs() < 1e-3, "{drop}");
    }

    #[test]
    fn units_and_structures_touch_flat_and_sloped_ground_without_fa() {
        // Same code path as the game: the frame builder places the instance, measured on CPU.
        for slope in [0.0, AUDIT_SLOPE_DEG] {
            let sm = synthetic_scmap(slope);
            let mut w = test_world(MAP_SIZE as i64);
            let tank = w.spawn_unit(0, "RT", (200 * SCALE, 200 * SCALE)).unwrap();
            let pgen = w.spawn_unit(0, "RP", (300 * SCALE, 200 * SCALE)).unwrap();
            let fac = w.spawn_unit(0, "RF", (400 * SCALE, 300 * SCALE)).unwrap();
            w.issue(0, Command::Move { units: vec![tank], x: 200 * SCALE, y: 260 * SCALE, queue: false });
            let mut sess = PlaySession::new(w, 0, false, 1);
            sess.selected.clear();
            for _ in 0..8 {
                sess.interp.borrow_mut().capture_before_step(&sess.world);
                sess.world.step();
            }
            let meshes = UnitMeshCache::load(None, sess.world.catalog());
            let mut cam = OrbitCamera::for_map(MAP_SIZE as f32, MAP_SIZE as f32, BASE_Y, 16.0 / 9.0);
            cam.distance = 60.0;
            for uid in [tank, pgen, fac] {
                let c = measure_unit(&sess, &meshes, &sm, &mut cam, uid).expect("unit measured");
                // Never above the ground; exactly on it when flat (a structure on the slope
                // rests on its low side and is buried on the high side).
                assert!(c.gap <= CONTACT_TOLERANCE, "slope {slope}: unit {uid} floats {}", c.gap);
                if slope == 0.0 {
                    assert!(c.gap.abs() <= CONTACT_TOLERANCE, "flat: unit {uid} gap {}", c.gap);
                }
                assert!(c.hole <= CONTACT_TOLERANCE, "slope {slope}: unit {uid} hangs {}", c.hole);
            }
            // The moving tank pitches / rolls with the slope.
            let c = measure_unit(&sess, &meshes, &sm, &mut cam, tank).unwrap();
            assert!(c.tilt_err_deg < 1.0, "slope {slope}: tank tilt error {}", c.tilt_err_deg);
        }
    }

    #[test]
    fn wrecks_never_hang_over_the_terrain() {
        let cat = crate::skirmish::tests::test_catalog();
        let meshes = UnitMeshCache::load(None, &cat);
        for slope in [0.0, AUDIT_SLOPE_DEG] {
            let sm = synthetic_scmap(slope);
            for (i, tilt) in [(0.0f32, 0.0f32), (0.17, -0.19), (-0.17, 0.19)].into_iter().enumerate() {
                let w = crate::skirmish::Wreck {
                    id: 7 + i as u32,
                    type_id: "RT".into(),
                    pos: crate::sim::Vec2 { x: 300 * SCALE, y: 300 * SCALE },
                    mass_left: 1,
                };
                let wt = crate::render_prep::WreckTransform { dy: -0.16, yaw: Some(0.6), pitch: tilt.0, roll: tilt.1 };
                for zb in [1.0, 2.5] {
                    let (pos, l, up, fw, s) = crate::play::wreck_placement(&sm, &cat, &w, &wt, None, zb);
                    let inst = crate::viewer::GpuUnitInstance::from_basis(pos, l, up, fw, [s; 3], [1.0; 4], [0.0; 4]);
                    let c = measure_instance(
                        &sm,
                        &inst,
                        &meshes.mesh_for("RT", crate::skirmish::Role::Mobile).positions,
                        &[],
                        |_| 0.0,
                    )
                    .unwrap();
                    assert!(
                        c.hole <= CONTACT_TOLERANCE && c.gap <= CONTACT_TOLERANCE,
                        "slope {slope} tilt {tilt:?}: {c:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn measure_applies_the_bone_palette_like_the_shader() {
        let sm = synthetic_scmap(0.0);
        let y0 = sample_terrain_y(&sm, 100.0, 100.0);
        let mut inst =
            crate::viewer::GpuUnitInstance::from_pos_yaw_scale([100.0, y0, 100.0], 0.0, 0.0, 1.0, [1.0; 4], [0.0; 4]);
        let pts = [[0.0, 0.0, 0.0], [1.0, 2.0, 0.5]];
        let lifted = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.4, 0.0, 1.0]];
        // Unposed: the template sits on the ground.
        assert!(measure_instance(&sm, &inst, &pts, &[lifted], |_| 0.0).unwrap().gap.abs() < 1e-4);
        // Posed (`extra.x` = palette base + 1): bone 0 lifts it by 0.4.
        inst.extra[0] = 1.0;
        let c = measure_instance(&sm, &inst, &pts, &[lifted], |_| 0.0).unwrap();
        assert!((c.gap - 0.4).abs() < 1e-4 && c.posed, "{c:?}");
    }

    /// Phase 139 exit on the real data: every land unit and structure of the four FA factions
    /// touches flat and sloped ground (idle and moving) and so does every wreck.
    #[test]
    fn phase139_fa_roster_touches_the_ground() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            eprintln!("skipping phase139_fa_roster_touches_the_ground: no FA install (set FA_PATH)");
            return;
        }
        let cat = Catalog::load_with_mods(&game_dir, &[]).unwrap();
        let rows = audit(Some(&game_dir), &cat, None);
        let fails: Vec<&str> = rows.iter().filter(|r| r.fails() || r.wreck_fails()).map(|r| r.id.as_str()).collect();
        assert!(fails.is_empty(), "units off the ground: {fails:?}");
        let in_bar = rows.iter().filter(|r| r.in_bar() && r.flat.is_some() && r.slope.is_some()).count();
        assert!(in_bar >= 250, "only {in_bar} land units / structures measured");
        for s in summarize(&rows) {
            assert!(s.max_gap <= CONTACT_TOLERANCE && s.max_hole <= CONTACT_TOLERANCE, "{s:?}");
        }
        // Hover units ride above the ground, aircraft fly.
        for r in rows.iter().filter(|r| r.class == ContactClass::Hover) {
            assert!(r.flat.is_some_and(|c| c.gap > 0.05), "{} hover too low: {:?}", r.id, r.flat);
        }
        for r in rows.iter().filter(|r| r.class == ContactClass::Air) {
            assert!(r.flat.is_some_and(|c| c.gap > 2.0), "{} not flying: {:?}", r.id, r.flat);
        }
    }

    /// Phase 159 exit: the drawn meshes of the ACU, the engineer and the other T1 land units keep
    /// FA's size ratios (raw mesh × `Display.UniformScale`) within 10 %, per faction; before, every
    /// mesh was fitted to its footprint (≥ 1.6 m) and engineers came out larger than the ACU.
    /// Prints the measured table (`cargo test phase159 -- --nocapture`).
    #[test]
    fn phase159_unit_scale_matches_fa_ratios() {
        let game_dir = crate::scd::default_game_dir();
        let units_scd = crate::scd::gamedata_dir(&game_dir).join("units.scd");
        if !units_scd.is_file() {
            eprintln!("skipping phase159_unit_scale_matches_fa_ratios: no FA install (set FA_PATH)");
            return;
        }
        let cat = Catalog::load_with_mods(&game_dir, &[]).unwrap();
        let meshes = UnitMeshCache::load(Some(&game_dir), &cat);
        let sets: [&[&str]; 4] = [
            &["UEL0001", "UEL0105", "UEL0101", "UEL0106", "UEL0201", "UEL0103", "UEL0104"],
            &["URL0001", "URL0105", "URL0101", "URL0106", "URL0107", "URL0103", "URL0104"],
            &["UAL0001", "UAL0105", "UAL0101", "UAL0106", "UAL0201", "UAL0103", "UAL0104"],
            &["XSL0001", "XSL0105", "XSL0101", "XSL0201", "XSL0103", "XSL0104"],
        ];
        // (horizontal span, height) of drawn vertices.
        let drawn = |id: &str| -> (f32, f32) {
            let t = cat.get(id).unwrap();
            let m = meshes.mesh_for(id, t.role);
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for p in &m.positions {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            ((hi[0] - lo[0]).max(hi[2] - lo[2]), hi[1])
        };
        // FA: raw `.scm` span × `UniformScale` (and that scale); old: the footprint fit.
        let fa = |id: &str| -> (f32, f32, f32) {
            let l = id.to_ascii_lowercase();
            let read = |suf: &str| crate::scd::read_scd_file_ci(&units_scd, &format!("units/{l}/{l}{suf}")).unwrap().1;
            let scm = crate::scm::ScmMesh::parse(&read("_lod0.scm")).unwrap();
            let bp = crate::blueprint::parse_blueprint(&String::from_utf8_lossy(&read("_unit.bp"))).unwrap();
            let s = crate::scene::bp_uniform_scale(&bp).unwrap();
            let b = scm.bounds.unwrap();
            let old = crate::render_prep::footprint_mesh_span(cat.get(id).unwrap());
            (crate::render_prep::raw_mesh_span(b.min, b.max) * s, s, old)
        };
        println!(
            "{:<8} {:>6} {:>6} {:>6} {:>6} | {:>6} {:>6} | {:>6} {:>7}",
            "unit", "scale", "span", "height", "FA", "ratio", "FA", "old", "old rat"
        );
        for set in sets {
            let (acu_span, acu_h) = drawn(set[0]);
            let (fa_acu, _, old_acu) = fa(set[0]);
            for &id in set {
                let (span, h) = drawn(id);
                let (fa_span, scale, old) = fa(id);
                let (ratio, fa_ratio) = (span / acu_span, fa_span / fa_acu);
                println!(
                    "{id:<8} {scale:>6.3} {span:>6.2} {h:>6.2} {fa_span:>6.2} | {ratio:>6.3} {fa_ratio:>6.3} | {old:>6.2} {:>7.3}",
                    old / old_acu
                );
                assert!((ratio / fa_ratio - 1.0).abs() <= 0.10, "{id}: drawn ratio {ratio:.3} vs FA {fa_ratio:.3}");
                assert!((span / fa_span - 1.0).abs() <= 0.10, "{id}: drawn span {span:.2} vs FA {fa_span:.2}");
            }
            let (eng_span, eng_h) = drawn(set[1]);
            assert!(eng_span < acu_span && eng_h < acu_h, "{}: engineer drawn larger than the ACU", set[1]);
        }
        // For the record: structures (FA draws them at mesh × scale too; the skirt can be larger)
        // next to FA's own `Physics.MeshExtentsX/Z` where a blueprint states them (UEL0105 0.65,
        // UEL0201 0.95, UEB1101 1.0, UEB0101 5.45; drawn 0.72, 0.84, 0.82, 5.37).
        let ids = sets.iter().flat_map(|s| s.iter().copied());
        for id in ids.chain(["UEB1101", "UEB0101", "URB1103", "URB1106", "UAB1101", "UAB1105", "XSB1101", "XSB1106"]) {
            let (span, h) = drawn(id);
            let (fa_span, scale, old) = fa(id);
            let t = cat.get(id).unwrap();
            let l = id.to_ascii_lowercase();
            let bp = crate::scd::read_scd_file_ci(&units_scd, &format!("units/{l}/{l}_unit.bp")).unwrap().1;
            let bp = crate::blueprint::parse_blueprint(&String::from_utf8_lossy(&bp)).unwrap();
            let ext = |k: &str| bp.get("Physics").and_then(|p| p.get_f64(k)).map(|v| v as f32);
            let extents = ext("MeshExtentsX").zip(ext("MeshExtentsZ")).map(|(x, z)| x.max(z));
            // Hand-authored body boxes (barrels stick out), so printed for the record only.
            let skirt = t.skirt_cells.0.max(t.skirt_cells.1);
            println!(
                "{id:<8} {scale:>6.3} {span:>6.2} {h:>6.2} {fa_span:>6.2} | skirt {skirt} m | old {old:>6.2} | extents {extents:?}"
            );
        }
    }
}
