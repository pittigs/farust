//! Phase 5 parallel render-frame preparation from a read-only simulation snapshot.
//!
//! The bridge from the simulation to the GPU. Each frame, [`prepare_render_frame_pool`]
//! takes a snapshot of the world (units, wrecks, projectiles; never a mutable borrow) and
//! builds a [`PreparedFrame`]: one [`RenderInstance`] per visible mesh with its LOD, team
//! colour, animation phase and interpolated transform, plus overlays (selection, range rings,
//! fog-of-war mask, vision circles, effects, strategic icons). Work is split across the job
//! pool and must give the same result on 1 and N threads (the frame carries an FNV-1a
//! digest that `bench-multicore` compares). Small pure helpers for unit motion
//! presentation (banking, air pitch, take-off / landing curves, ballistic arcs) live here
//! too. Nothing in this module can change the sim hash.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{BuildHasherDefault, Hasher};
use std::path::Path;
use std::sync::Arc;

use crate::camera::OrbitCamera;
use crate::jobs::{WorkerPool, par_map_ordered};
use crate::scm::ScmMesh;
use crate::scmap::ScMap;
use crate::sim::SimUnitSnapshot;
use crate::viewer::{GpuMeshTemplate, GpuSceneResources, GpuUnitInstance};

const FNV_OFFSET_BASIS: u64 = 0xCBF2_9CE4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

#[derive(Default)]
struct U32Hasher(u64);

impl Hasher for U32Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut v = 0u64;
        for &b in bytes {
            v = (v << 8) | u64::from(b);
        }
        self.0 = v.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = u64::from(i).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

type U32Map<V> = HashMap<u32, V, BuildHasherDefault<U32Hasher>>;

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct RenderInstance {
    pub unit_id: u32,
    pub model_matrix: [[f32; 4]; 4],
    pub world_pos: [f32; 3],
    pub health_ratio: f32,
    pub lod: u8,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct PreparedFrame {
    pub instances: Vec<RenderInstance>,
    pub culled_count: usize,
    pub lod_counts: [usize; 3],
    pub digest_fnv1a: u64,
}

#[inline]
fn fnv1a_extend(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn evaluate_unit_instance(
    u: &SimUnitSnapshot,
    scmap: Option<&ScMap>,
    view_proj: &[[f32; 4]; 4],
    camera_eye: &[f32; 3],
    scale: f32,
) -> Option<RenderInstance> {
    let wx = u.x as f32 / scale;
    let wz = u.y as f32 / scale;
    let wy = if let Some(map) = scmap {
        let gx = (wx.round() as i64).clamp(0, map.heightmap_width as i64) as u32;
        let gz = (wz.round() as i64).clamp(0, map.heightmap_height as i64) as u32;
        let terrain_y = map.height_at(gx, gz).unwrap_or(0.0);
        if map.water.has_water { terrain_y.max(map.water.elevation) } else { terrain_y }
    } else {
        0.0
    };

    let clip_row =
        |r: usize| -> f32 { view_proj[0][r] * wx + view_proj[1][r] * wy + view_proj[2][r] * wz + view_proj[3][r] };

    let clip_x = clip_row(0);
    let clip_y = clip_row(1);
    let clip_z = clip_row(2);
    let clip_w = clip_row(3);

    let m = 4.0_f32;
    let visible = clip_w > 0.0
        && clip_x >= -clip_w - m
        && clip_x <= clip_w + m
        && clip_y >= -clip_w - m
        && clip_y <= clip_w + m
        && clip_z >= -m
        && clip_z <= clip_w + m;

    if !visible {
        return None;
    }

    let dx = wx - camera_eye[0];
    let dy = wy - camera_eye[1];
    let dz = wz - camera_eye[2];
    let dist_sq = dx * dx + dy * dy + dz * dz;

    let lod = if dist_sq < 80.0 * 80.0 {
        0
    } else if dist_sq < 260.0 * 260.0 {
        1
    } else {
        2
    };

    let health_ratio = if u.max_hp > 0 { (u.hp as f32 / u.max_hp as f32).clamp(0.0, 1.0) } else { 0.0 };

    let model_matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [wx, wy, wz, 1.0]];

    Some(RenderInstance { unit_id: u.id, model_matrix, world_pos: [wx, wy, wz], health_ratio, lod })
}

fn finalize_prepared_frame(units: &[SimUnitSnapshot], results: Vec<Option<RenderInstance>>) -> PreparedFrame {
    let mut instances = Vec::with_capacity(units.len());
    let mut culled_count = 0usize;
    let mut lod_counts = [0usize; 3];

    for opt in &results {
        if let Some(inst) = opt {
            lod_counts[inst.lod as usize] += 1;
            instances.push(inst.clone());
        } else {
            culled_count += 1;
        }
    }

    let mut hash = FNV_OFFSET_BASIS;
    hash = fnv1a_extend(hash, &(culled_count as u64).to_le_bytes());

    for (u, opt) in units.iter().zip(results.iter()) {
        if let Some(inst) = opt {
            hash = fnv1a_extend(hash, &inst.unit_id.to_le_bytes());
            hash = fnv1a_extend(hash, &[inst.lod]);
            hash = fnv1a_extend(hash, &u.x.to_le_bytes());
            hash = fnv1a_extend(hash, &u.y.to_le_bytes());
            hash = fnv1a_extend(hash, &u.hp.to_le_bytes());
        }
    }

    PreparedFrame { instances, culled_count, lod_counts, digest_fnv1a: hash }
}

pub fn prepare_render_frame(
    units: &[SimUnitSnapshot],
    scmap: Option<&ScMap>,
    view_proj: [[f32; 4]; 4],
    camera_eye: [f32; 3],
    threads: usize,
) -> PreparedFrame {
    let scale = crate::sim::SCALE as f32;
    let results =
        par_map_ordered(units, threads, |_, u| evaluate_unit_instance(u, scmap, &view_proj, &camera_eye, scale));
    finalize_prepared_frame(units, results)
}

/// Persistent worker-pool variant of [`prepare_render_frame`] yielding identical digests.
pub fn prepare_render_frame_pool(
    units: &Arc<Vec<SimUnitSnapshot>>,
    scmap: Option<&Arc<ScMap>>,
    view_proj: [[f32; 4]; 4],
    camera_eye: [f32; 3],
    pool: &WorkerPool,
) -> PreparedFrame {
    let scale = crate::sim::SCALE as f32;
    let map_opt = scmap.cloned();

    let results = pool.par_map_ordered_arc(
        Arc::clone(units),
        Arc::new(move |_: usize, u: &SimUnitSnapshot| {
            evaluate_unit_instance(u, map_opt.as_deref(), &view_proj, &camera_eye, scale)
        }),
    );

    finalize_prepared_frame(units, results)
}

// ---------------------------------------------------------------------------
// Phase 11 "Living Battlefield" + Phase 17 visual fidelity: blended skeletal animation (walk/idle/
// rest crossfades, death & factory work clips, turret yaw/pitch tracking with barrel recoil), LOD1
// meshes, shield domes with impact ripples, projectile meshes & missile arcs, aircraft banking and
// contrails, ship wakes & sinking wrecks, construction build-up, VFX director, FoW terrain mask and
// strategic icons. Everything here only *reads* the simulation.
// ---------------------------------------------------------------------------

/// Phase 77: template key of LOD level `level` of unit type `id` (`<ID>` for LOD0).
pub fn lod_key(id: &str, level: usize) -> String {
    if level == 0 { id.to_string() } else { format!("{id}#lod{level}") }
}
/// Batch-key prefix for projectile mesh templates (`proj#<name>`).
pub const PROJ_PREFIX: &str = "proj#";
/// Ticks a turret keeps facing its last target after firing.
const TURRET_HOLD_TICKS: u64 = 40;
/// Crossfade between walk/idle/rest clips.
const ANIM_BLEND_SECS: f32 = 0.2;
/// Barrel recoil return time after the instant kick.
const RECOIL_RETURN_SECS: f32 = 0.45;
/// Shield impact ripple/flash lifetime.
const SHIELD_HIT_SECS: f32 = 0.7;
/// Naval wrecks settle on the sea floor over this many seconds.
const WRECK_SINK_SECS: f32 = 6.0;
/// Land wrecks tilt and settle into the ground over this many seconds.
const WRECK_LAND_SETTLE_SECS: f32 = 1.15;
/// Crashing air wrecks tumble from cruise altitude to the ground over this many seconds.
const WRECK_AIR_FALL_SECS: f32 = 1.35;
/// Newly built / undocked aircraft climb from the pad to cruise altitude over this many seconds.
const TAKEOFF_SECS: f32 = 2.1;
/// Factory launch doors stay open this long after each produced unit rolls off.
const FACTORY_DOOR_HOLD_SECS: f32 = 2.2;
/// Death clips are capped / held on their last frame this long before the wreck appears.
const DEATH_MAX_SECS: f32 = 5.0;
const DEATH_HOLD_SECS: f32 = 0.25;
/// Phase 217: FA plays death clips at their full length; this only bounds a broken clip.
const DEATH_FA_MAX_SECS: f32 = 60.0;
/// Trailing sim ticks a PNG snapshot pre-builds (CPU only) so diff-derived effects have history.
pub const SNAPSHOT_WARMUP_TICKS: u64 = 40;

/// Normalization `(offset, scale)` mapping raw `.scm` space onto the play template space
/// (`p_norm = (p_raw - offset) * scale`): XZ-centered, footprint `target_span`, and (Phase 139)
/// the mesh origin on `y = 0` like FA, which puts the model origin on the terrain: structure
/// foundations below the origin stay underground and a mesh authored above its origin keeps
/// its height (before, the lowest vertex sat on the ground and lifted every foundation).
/// Phase 159: the vision and omni circles of an army's team, for culling shot effects in the fog
/// the same way units are (`Skirmish::intel_visibility`: vision, or omni while powered).
pub struct VisionCircles {
    /// `(x, z, r²)` in world units.
    circles: Vec<(f32, f32, f32)>,
}

impl VisionCircles {
    pub fn of(world: &crate::skirmish::Skirmish, army: crate::skirmish::ArmyId) -> Self {
        let s = crate::sim::SCALE as f32;
        let circles = world
            .units()
            .filter(|u| u.alive && u.carried_by.is_none() && world.are_allies(army, u.army))
            .map(|u| {
                let omni = if u.maint_stalled { 0 } else { u.omni_radius };
                let r = u.vision_radius.max(omni) as f32 / s;
                (u.pos.x as f32 / s, u.pos.y as f32 / s, r * r)
            })
            .filter(|c| c.2 > 0.0)
            .collect();
        Self { circles }
    }

    /// `true` when world point `(x, z)` lies inside any circle.
    pub fn sees(&self, x: f32, z: f32) -> bool {
        self.circles.iter().any(|&(cx, cz, r2)| (x - cx) * (x - cx) + (z - cz) * (z - cz) <= r2)
    }
}

/// Footprint fit used when a unit has no blueprint `UniformScale` (content art, procedural
/// fallback meshes): the widest footprint side, at least 1.6 m.
pub fn footprint_mesh_span(utype: &crate::skirmish::UnitType) -> f32 {
    (utype.size[0].max(utype.size[2]) as f32 / crate::sim::SCALE as f32).max(1.6)
}

/// Phase 159: horizontal world span a unit mesh is normalised to. FA draws every mesh at its
/// raw size × `Display.UniformScale`, so with a blueprint scale the span is exactly that (the
/// engineer at 0.075 stays smaller than the ACU at 0.105). Before, every mesh was fitted to its
/// footprint with a 1.6 m floor, which blew small units (engineers) up past the ACU. Without a
/// blueprint scale the footprint fit is kept ([`footprint_mesh_span`]).
pub fn unit_mesh_span(utype: &crate::skirmish::UnitType, raw_span: f32, uniform_scale: Option<f32>) -> f32 {
    match uniform_scale {
        Some(s) if s.is_finite() && s > 0.0 && raw_span.is_finite() && raw_span > 1e-3 => raw_span * s,
        _ => footprint_mesh_span(utype),
    }
}

/// Widest horizontal extent (X or Z) of raw mesh bounds.
pub fn raw_mesh_span(min: [f32; 3], max: [f32; 3]) -> f32 {
    (max[0] - min[0]).abs().max((max[2] - min[2]).abs())
}

pub fn normalization_for_bounds(min: [f32; 3], max: [f32; 3], target_span: f32) -> ([f32; 3], f32) {
    let cx = (min[0] + max[0]) * 0.5;
    let cz = (min[2] + max[2]) * 0.5;
    let ex = (max[0] - min[0]).abs();
    let ez = (max[2] - min[2]).abs();
    let span = ex.max(ez).max(1e-3);
    ([cx, 0.0, cz], target_span / span)
}

/// Deterministic per-unit animation phase in `[0, 1)` so neighbours don't walk in lock-step.
pub fn unit_anim_phase(id: u32) -> f32 {
    (id.wrapping_mul(2_654_435_761) >> 8) as f32 / (1u32 << 24) as f32
}

/// `true` when a shot fired at `shot_tick` has not been visualised yet. Without history
/// (`seen == None`), only shots from the last few ticks count, so a fresh renderer (snapshot)
/// still shows the current volley but never replays old ones.
pub fn is_new_shot(shot_tick: u64, seen: Option<u64>, now_tick: u64) -> bool {
    match seen {
        Some(s) => shot_tick > s,
        None => shot_tick + 3 >= now_tick,
    }
}

/// Keys present in `prev` but absent from `now` (units/projectiles that disappeared).
#[cfg(test)]
pub fn vanished<K: Ord + Copy, V: Clone>(prev: &BTreeMap<K, V>, now: &BTreeMap<K, V>) -> Vec<(K, V)> {
    prev.iter().filter(|(k, _)| !now.contains_key(k)).map(|(k, v)| (*k, v.clone())).collect()
}

/// Builds the 128x128 RGBA fog-of-war mask (`255` = in vision, `110` = radar only, `0` = unseen)
/// from `(x, z, vision_radius, radar_radius)` circles in world units over a `map_w x map_h` map.
pub fn build_fow_mask(map_w: f32, map_h: f32, circles: &[(f32, f32, f32, f32)]) -> Vec<u8> {
    const N: usize = 128;
    let mut level = vec![0u8; N * N];
    let cw = map_w.max(1.0) / N as f32;
    let ch = map_h.max(1.0) / N as f32;
    for &(x, z, vis, radar) in circles {
        for (r, val) in [(radar, 110u8), (vis, 255u8)] {
            if r <= 0.0 {
                continue;
            }
            let i0 = (((x - r) / cw).floor().max(0.0) as usize).min(N - 1);
            let i1 = (((x + r) / cw).ceil().max(0.0) as usize).min(N - 1);
            let j0 = (((z - r) / ch).floor().max(0.0) as usize).min(N - 1);
            let j1 = (((z + r) / ch).ceil().max(0.0) as usize).min(N - 1);
            let r2 = r * r;
            for j in j0..=j1 {
                let cz = (j as f32 + 0.5) * ch - z;
                for i in i0..=i1 {
                    let cx = (i as f32 + 0.5) * cw - x;
                    if cx * cx + cz * cz <= r2 {
                        let l = &mut level[j * N + i];
                        *l = (*l).max(val);
                    }
                }
            }
        }
    }
    let mut out = vec![0u8; N * N * 4];
    for (i, &l) in level.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&[l, l, l, 255]);
    }
    out
}

/// Render-side trajectory family of a projectile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArcKind {
    /// Overcharge bolts / no arc.
    Flat,
    /// Artillery shells: symmetric parabola.
    Ballistic,
    /// Tactical missiles: steep climb, long glide, dive.
    Missile,
    /// Strategic missiles: near-vertical launch, very early apex.
    Strategic,
}

impl ArcKind {
    pub fn of(p: &crate::skirmish::Projectile) -> Self {
        if p.is_overcharge || p.arc_height <= 0 {
            ArcKind::Flat
        } else if p.is_nuke {
            ArcKind::Strategic
        } else if p.is_missile {
            ArcKind::Missile
        } else {
            ArcKind::Ballistic
        }
    }
}

/// Normalized arc height `h(t)` (`0` at both ends, peak `1`) and slope `dh/dt` at flight fraction
/// `t`. Missiles re-time the parabola with `s = t^0.6` (strategic: `t^0.5`) so they climb almost
/// vertically, peak early and dive onto the target.
pub fn arc_profile(kind: ArcKind, t: f32) -> (f32, f32) {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let e = match kind {
        ArcKind::Flat => return (0.0, 0.0),
        ArcKind::Ballistic => 1.0,
        ArcKind::Missile => 0.6,
        ArcKind::Strategic => 0.5,
    };
    let tc = t.max(1e-3);
    let s = tc.powf(e);
    let ds = e * tc.powf(e - 1.0);
    let h = if t <= 0.0 { 0.0 } else { 4.0 * s * (1.0 - s) };
    (h.clamp(0.0, 1.0), (4.0 - 8.0 * s) * ds)
}

/// Bank (roll, radians) for a heading rate in rad/s: aircraft lean into the turn, scaled by the
/// blueprint `Air.BankFactor` and clamped to `max_bank`.
pub fn bank_for_turn(yaw_rate: f32, bank_factor: f32, max_bank: f32) -> f32 {
    if !yaw_rate.is_finite() {
        return 0.0;
    }
    (yaw_rate * 0.32 * bank_factor.clamp(0.5, 6.0)).clamp(-max_bank, max_bank)
}

/// Aircraft nose pitch (radians, positive = nose up) derived purely from observed climb/dive rate,
/// ground speed, longitudinal acceleration and turn bank (works with any sim flight model).
pub fn air_pitch_for_motion(vy: f32, speed: f32, accel: f32, bank: f32, winged: bool) -> f32 {
    if !vy.is_finite() || !speed.is_finite() || !accel.is_finite() || !bank.is_finite() {
        return 0.0;
    }
    let climb = (vy / speed.max(2.5)).atan().clamp(-0.42, 0.48);
    if winged {
        // Fixed-wing aircraft pitch into climbs/dives, pull slight nose-up in hard banks and flare on decel.
        (climb + bank.abs() * 0.10 + (-accel * 0.015).clamp(-0.10, 0.12)).clamp(-0.48, 0.52)
    } else {
        // Gunships and transports tilt nose-down in forward flight/acceleration and flare when braking.
        (climb - (speed / 12.0).clamp(0.0, 0.16) - (accel * 0.035).clamp(-0.18, 0.18)).clamp(-0.38, 0.40)
    }
}

/// Smoothstep takeoff altitude factor `0..=1` `elapsed` seconds after liftoff.
pub fn takeoff_climb_factor(elapsed: f32, duration: f32) -> f32 {
    crate::sca::crossfade_weight(elapsed.max(0.0), duration.max(0.1))
}

/// Smooth landing-approach altitude factor `0.05..=1.0` as an aircraft approaches a pad at distance `dist`.
pub fn approach_descent_factor(dist: f32, pad_r: f32, approach_r: f32) -> f32 {
    if !dist.is_finite() || approach_r <= pad_r + 1e-3 {
        return 1.0;
    }
    let u = ((dist - pad_r) / (approach_r - pad_r)).clamp(0.0, 1.0);
    let s = u * u * (3.0 - 2.0 * u);
    0.05 + 0.95 * s
}

/// Size-scaled multi-harmonic naval rocking: returns `(pitch_rad, roll_rad, heave_y)` including
/// outward turn heel and broadside firing recoil rock.
pub fn naval_rocking(t: f32, phase: f32, radius: f32, yaw_rate: f32, shot_age: f32) -> (f32, f32, f32) {
    let sz = (2.6 / radius.max(0.9)).clamp(0.45, 1.35);
    let freq = 0.65 + 0.35 * sz;
    let pitch = ((t * freq * 0.85 + phase).sin() * 0.022 + (t * freq * 1.45 + phase * 1.7).cos() * 0.009) * sz;
    let mut roll = ((t * freq * 1.05 + phase * 1.3).sin() * 0.048 + (t * freq * 1.75 + phase * 0.7).cos() * 0.016) * sz;
    let heave =
        ((t * freq * 0.95 + phase * 0.5).sin() * 0.11 + (t * freq * 1.6 + phase * 1.9).cos() * 0.04) * sz.sqrt();
    if yaw_rate.is_finite() {
        // Ships heel outward under rudder torque.
        roll += (-yaw_rate * 0.14).clamp(-0.14, 0.14);
    }
    if shot_age.is_finite() && (0.0..1.2).contains(&shot_age) {
        let dir = if phase > std::f32::consts::PI { 1.0 } else { -1.0 };
        roll += dir * (-shot_age * 3.8).exp() * (shot_age * 11.0).sin() * 0.045 * sz;
    }
    (pitch, roll, heave)
}

/// Hover / gliding land-unit motion: returns `(pitch_rad, roll_rad, hover_lift)`.
pub fn hover_motion(t: f32, phase: f32, speed: f32, accel: f32, yaw_rate: f32) -> (f32, f32, f32) {
    let lift = 0.22 + (t * 2.4 + phase).sin() * 0.10;
    let pitch = if speed.is_finite() && accel.is_finite() {
        (-(speed / 8.0).clamp(0.0, 0.09) - (accel * 0.025).clamp(-0.08, 0.08)).clamp(-0.16, 0.14)
    } else {
        0.0
    };
    let roll = if yaw_rate.is_finite() { (yaw_rate * 0.12).clamp(-0.22, 0.22) } else { 0.0 };
    (pitch, roll, lift)
}

/// Tracked / wheeled land-vehicle chassis suspension: returns `(pitch_rad, roll_rad)`.
pub fn vehicle_suspension(t: f32, phase: f32, speed: f32, accel: f32) -> (f32, f32) {
    if !speed.is_finite() || !accel.is_finite() {
        return (0.0, 0.0);
    }
    let drive = (speed / 3.0).clamp(0.0, 1.0);
    let pitch = (accel * 0.018).clamp(-0.08, 0.08) + (t * 7.5 + phase).sin() * 0.012 * drive;
    let roll = (t * 5.8 + phase * 1.4).sin() * 0.014 * drive;
    (pitch, roll)
}

/// Phase 74: the per-frame state [`LivingBattlefield::wreck_pose`] reads, shareable across the
/// render pool.
pub(crate) struct WreckView<'a> {
    time: f32,
    /// Ids still playing a death clip (sorted).
    dying: Vec<u32>,
    wrecks_seen: &'a U32Map<(f32, u64)>,
    dead_poses: &'a U32Map<DeadPose>,
}

impl WreckView<'_> {
    /// Wreck render transform (`dy`, preserved `yaw`, `pitch`, `roll`); `None` hides the wreck
    /// while its unit is still playing a death clip.
    /// - Crashing air wrecks tumble from their last airborne altitude onto the ground/water.
    /// - Land wrecks settle smoothly into their crater with resting tilt.
    /// - Deep-water wrecks list and sink from the surface to the sea floor.
    pub(crate) fn pose(&self, w: &crate::skirmish::Wreck, scmap: &crate::scmap::ScMap) -> Option<WreckTransform> {
        let f = self;
        if f.dying.binary_search(&w.id).is_ok() {
            return None;
        }
        let scale = crate::sim::SCALE as f32;
        let (wx, wz) = (w.pos.x as f32 / scale, w.pos.y as f32 / scale);
        let floor = crate::scene::sample_scmap_height(scmap, wx, wz);
        let since = f.wrecks_seen.get(&w.id).map(|&(s, _)| s).unwrap_or(f32::NEG_INFINITY);
        let age = f.time - since;
        let dp = f.dead_poses.get(&w.id).copied();

        let target_pitch = (((w.id % 5) as f32) - 2.0) * 0.085;
        let target_roll = ((((w.id / 5) % 5) as f32) - 2.0) * 0.095;
        let yaw_deflect = ((((w.id / 25) % 7) as f32) - 3.0) * 0.07;
        let preserved_yaw = dp.map(|p| crate::sca::wrap_angle_pi(p.yaw + yaw_deflect));

        let deep_water = scmap.water.has_water && floor < scmap.water.elevation - 0.5;
        let surface_y = if scmap.water.has_water { floor.max(scmap.water.elevation) } else { floor };

        // 1. Crashing air wreck: tumble from altitude before settling / sinking.
        if let Some(p) = dp
            && p.was_air
        {
            let start_dy = (p.world_y - surface_y).max(0.0);
            if start_dy > 0.5 && age < WRECK_AIR_FALL_SECS {
                let (dy, pitch, roll, _) = air_wreck_fall(age, WRECK_AIR_FALL_SECS, start_dy, w.id);
                return Some(WreckTransform { dy, yaw: preserved_yaw, pitch, roll });
            }
        }

        // 2. Deep-water naval / crashed wreck sinking to the sea floor.
        if deep_water {
            let sink_age = if dp.is_some_and(|p| p.was_air) { (age - WRECK_AIR_FALL_SECS).max(0.0) } else { age };
            let s = sink_fraction(sink_age, WRECK_SINK_SECS);
            let list_sign = if w.id.is_multiple_of(2) { 1.0 } else { -1.0 };
            let bed = floor - scmap.water.elevation;
            // Phase 209: a unit that died below the surface (a seabed walker on the bed, a
            // submerged sub) sinks from where it was drawn instead of popping up to the surface.
            let start = dp.filter(|p| !p.was_air).map_or(0.0, |p| (p.world_y - scmap.water.elevation).clamp(bed, 0.0));
            return Some(WreckTransform {
                dy: start + (bed - start) * s,
                yaw: preserved_yaw,
                pitch: target_pitch + 0.30 * s,
                roll: target_roll + list_sign * 0.42 * s,
            });
        }

        // 3. Land wreck settle into terrain crater.
        let settle_age = if dp.is_some_and(|p| p.was_air) { (age - WRECK_AIR_FALL_SECS).max(0.0) } else { age };
        let (sp, sr) = dp.map(|p| (p.pitch, p.roll)).unwrap_or((0.0, 0.0));
        let (dy, pitch, roll) =
            land_wreck_settle(settle_age, WRECK_LAND_SETTLE_SECS, sp, sr, target_pitch, target_roll, 0.16);
        Some(WreckTransform { dy, yaw: preserved_yaw, pitch, roll })
    }
}

/// Rendered wreck pose returned by [`LivingBattlefield::wreck_pose`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WreckTransform {
    /// Vertical offset relative to terrain/water sample (world units).
    pub dy: f32,
    /// Preserved heading yaw from the destroyed unit (if known; else caller hashes id).
    pub yaw: Option<f32>,
    /// Pitch tilt in radians.
    pub pitch: f32,
    /// Roll tilt in radians.
    pub roll: f32,
}

/// Land wreck settling curve over `secs`: eases `(dy, pitch, roll)` from impact attitude into
/// final charred resting tilt with a slight crater sink.
pub fn land_wreck_settle(
    age: f32,
    secs: f32,
    start_pitch: f32,
    start_roll: f32,
    target_pitch: f32,
    target_roll: f32,
    sink_depth: f32,
) -> (f32, f32, f32) {
    let s = sink_fraction(age, secs);
    // Damped settle oscillation during the middle of the settle.
    let bounce = if age.is_finite() && age >= 0.0 && age < secs {
        let u = (age / secs.max(1e-3)).clamp(0.0, 1.0);
        (u * std::f32::consts::PI * 2.0).sin() * (1.0 - u) * 0.05
    } else {
        0.0
    };
    let dy = -sink_depth * s;
    let pitch = start_pitch + (target_pitch - start_pitch) * s + bounce;
    let roll = start_roll + (target_roll - start_roll) * s - bounce * 0.7;
    (dy, pitch, roll)
}

/// Crashing air wreck trajectory: falls parabolically from `start_dy` to `0` over `fall_secs`
/// while tumbling; returns `(dy, pitch, roll, impacted)`.
pub fn air_wreck_fall(age: f32, fall_secs: f32, start_dy: f32, seed: u32) -> (f32, f32, f32, bool) {
    if !age.is_finite() || age >= fall_secs || start_dy <= 0.1 {
        return (0.0, 0.14, if seed.is_multiple_of(2) { 0.22 } else { -0.22 }, true);
    }
    let u = (age.max(0.0) / fall_secs.max(0.1)).clamp(0.0, 1.0);
    let dy = start_dy * (1.0 - u * u);
    let spin_dir = if seed.is_multiple_of(2) { 1.0 } else { -1.0 };
    let pitch = -0.35 - u * 0.55;
    let roll = spin_dir * u * std::f32::consts::TAU * 0.85;
    (dy, pitch, roll, false)
}

/// Transforms a normalized template-space point by an instance's 3x4 affine world matrix.
#[inline]
pub fn transform_inst_point(inst: &GpuUnitInstance, p: [f32; 3]) -> [f32; 3] {
    [
        inst.row0[0] * p[0] + inst.row0[1] * p[1] + inst.row0[2] * p[2] + inst.row0[3],
        inst.row1[0] * p[0] + inst.row1[1] * p[1] + inst.row1[2] * p[2] + inst.row1[3],
        inst.row2[0] * p[0] + inst.row2[1] * p[1] + inst.row2[2] * p[2] + inst.row2[3],
    ]
}

/// Fraction `0..=1` a wreck in deep water has sunk `age` seconds after it appeared (smoothstep;
/// wrecks without history, `age = inf`, already rest on the sea floor).
pub fn sink_fraction(age: f32, secs: f32) -> f32 {
    if age.is_nan() {
        return 1.0;
    }
    crate::sca::crossfade_weight(age.max(0.0), secs)
}

/// First point where the segment `from -> to` enters the sphere `(c, r)` from outside.
pub fn segment_sphere_entry(from: [f32; 3], to: [f32; 3], c: [f32; 3], r: f32) -> Option<[f32; 3]> {
    let d = sub3(to, from);
    let m = sub3(from, c);
    let a = dot3(d, d);
    let cc = dot3(m, m) - r * r;
    if a < 1e-9 || cc <= 0.0 {
        return None;
    }
    let b = 2.0 * dot3(m, d);
    let disc = b * b - 4.0 * a * cc;
    if disc < 0.0 {
        return None;
    }
    let s = (-b - disc.sqrt()) / (2.0 * a);
    (0.0..=1.0).contains(&s).then(|| [from[0] + d[0] * s, from[1] + d[1] * s, from[2] + d[2] * s])
}

/// Orthonormal `(right, up, forward)` basis for heading `yaw` (+Z turning toward +X), nose-up
/// `pitch` and `roll` (positive lowers the local +X side); equals the
/// `GpuUnitInstance::from_pos_yaw_scale` basis at zero pitch and roll.
pub fn ypr_basis(yaw: f32, pitch: f32, roll: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let (sy, cy) = yaw.sin_cos();
    let f0 = [sy, 0.0, cy];
    let l0 = [cy, 0.0, -sy];
    let (sb, cb) = roll.sin_cos();
    let l1 = [l0[0] * cb, -sb, l0[2] * cb];
    let u1 = [l0[0] * sb, cb, l0[2] * sb];
    let (sp, cp) = pitch.sin_cos();
    let f2 = [f0[0] * cp + u1[0] * sp, u1[1] * sp, f0[2] * cp + u1[2] * sp];
    let u2 = [u1[0] * cp - f0[0] * sp, u1[1] * cp, u1[2] * cp - f0[2] * sp];
    (l1, u2, f2)
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Phase 208: pixel floor (full width) of an FA weapon beam drawn at FA width: FA draws a
/// 0.02 m particle-cannon beam sub-pixel at battle zoom and lets its additive texture carry it;
/// farust keeps such a beam a 2 px line instead of letting it vanish (Phase 162 does the same
/// for adjacency beams), never a bar.
pub(crate) const FA_BEAM_MIN_PX: f32 = 2.0;

/// Phase 208: largest drawn FA weapon beam width (m). Phase 215: FA's widest weapon beam, the
/// CZAR's `quantum_generator_beam_01` (`Thickness` 3.0, so 6.0 m at FA's 2 × `Thickness`).
/// Phase 181's 4.0 m cap was set for its `Thickness × 4.8` width, under which this beam would
/// have been 14.4 m; at FA's factor the cap only guards modded data. No Cybran or UEF weapon
/// beam is wider than 1.1 m, so their beams are unchanged.
pub(crate) const FA_BEAM_MAX_W: f32 = 6.0;

/// Phase 208: drawn full width (m) of an FA weapon beam: FA's `Thickness` ×
/// [`crate::vfx::FA_BEAM_WIDTH_PER_THICKNESS`] × `scale`, at least `min_w` (the pixel floor at
/// the beam's distance), at most [`FA_BEAM_MAX_W`].
pub(crate) fn fa_beam_width(beam: &crate::effects::CompiledBeam, scale: f32, min_w: f32) -> f32 {
    (beam.bp.thickness * crate::vfx::FA_BEAM_WIDTH_PER_THICKNESS * scale).max(min_w).min(FA_BEAM_MAX_W)
}

#[inline]
fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = sub3(b, a);
    dot3(d, d).sqrt()
}

fn polyline_len(pts: &[[f32; 3]]) -> f32 {
    let mut sum = 0.0f32;
    for w in pts.windows(2) {
        sum += dist3(w[0], w[1]);
    }
    sum
}

/// Phase 181: samples up to 5 world-space ribbon stations from `cur_pos` (head) backwards along
/// the projectile's true trajectory (curved along parabolic / missile arcs, straight along 3D
/// direct-fire lines) and trims the tail so total polyline length is strictly `<= trail_len`.
#[allow(clippy::too_many_arguments)]
fn sample_trail_curve(
    p: &crate::skirmish::Projectile,
    scmap: &crate::scmap::ScMap,
    cur_pos: [f32; 3],
    dir: [f32; 3],
    cur_t: f32,
    total_path_len: f32,
    trail_len: f32,
    scale: f32,
) -> ([[f32; 3]; 5], u8) {
    let mut pts = [[0.0f32; 3]; 5];
    if trail_len < 0.04 {
        return (pts, 0);
    }
    pts[0] = cur_pos;
    if p.direct || p.arc_height == 0 || cur_t <= 1e-4 {
        pts[1] = add_scaled(cur_pos, dir, -trail_len * 0.35);
        pts[2] = add_scaled(cur_pos, dir, -trail_len * 0.70);
        pts[3] = add_scaled(cur_pos, dir, -trail_len);
        return (pts, 4);
    }
    let kind = ArcKind::of(p);
    let arc_h = p.arc_height as f32 / scale;
    let sx = p.start.x as f32 / scale;
    let sz = p.start.y as f32 / scale;
    let dx = (p.target.x - p.start.x) as f32 / scale;
    let dz = (p.target.y - p.start.y) as f32 / scale;
    let dt_span = (trail_len / total_path_len.max(0.5)).min(cur_t).min(0.40);
    if dt_span <= 1e-4 {
        pts[1] = add_scaled(cur_pos, dir, -trail_len * 0.5);
        pts[2] = add_scaled(cur_pos, dir, -trail_len);
        return (pts, 3);
    }
    let mut count = 1usize;
    let mut acc = 0.0f32;
    for k in 1..5usize {
        let tk = (cur_t - dt_span * (k as f32 / 4.0)).max(0.0);
        let x = sx + dx * tk;
        let z = sz + dz * tk;
        let (h, _) = arc_profile(kind, tk);
        let gy = crate::play::sample_terrain_y(scmap, x, z);
        let q = [x, gy + 1.2 + h * arc_h, z];
        let seg = dist3(pts[count - 1], q);
        if seg < 1e-4 {
            continue;
        }
        if acc + seg >= trail_len {
            let rem = (trail_len - acc).max(0.0);
            let frac = rem / seg;
            let prev = pts[count - 1];
            pts[count] = [
                prev[0] + (q[0] - prev[0]) * frac,
                prev[1] + (q[1] - prev[1]) * frac,
                prev[2] + (q[2] - prev[2]) * frac,
            ];
            count += 1;
            break;
        }
        acc += seg;
        pts[count] = q;
        count += 1;
    }
    if count < 2 {
        pts[1] = add_scaled(cur_pos, dir, -trail_len);
        count = 2;
    }
    (pts, count as u8)
}

#[inline]
fn add_scaled(a: [f32; 3], d: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] + d[0] * s, a[1] + d[1] * s, a[2] + d[2] * s]
}

/// Moves `cur` toward `target` by at most `step`.
fn approach(cur: f32, target: f32, step: f32) -> f32 {
    if (target - cur).abs() <= step { target } else { cur + step * (target - cur).signum() }
}

/// Render height above the ground of a unit: flight altitude plus a gentle hover bob for aircraft.
fn unit_lift_at(u: &crate::skirmish::Unit, t: f32) -> f32 {
    if u.domain != crate::flowfield::NavDomain::Air || u.altitude <= 0 {
        return 0.0;
    }
    let bob = (t * 1.6 + unit_anim_phase(u.id) * std::f32::consts::TAU).sin() * 0.35;
    u.altitude as f32 / crate::sim::SCALE as f32 + bob
}

/// Same as [`unit_lift_at`], using the interpolated altitude from [`crate::interp::UnitVisual`].
fn unit_lift_visual_at(u: &crate::skirmish::Unit, vis: crate::interp::UnitVisual, t: f32) -> f32 {
    if u.domain != crate::flowfield::NavDomain::Air || vis.altitude <= 0.0 {
        return 0.0;
    }
    let bob = (t * 1.6 + unit_anim_phase(u.id) * std::f32::consts::TAU).sin() * 0.35;
    (vis.altitude + bob).max(0.0)
}

/// Points spaced `spacing` apart along `a -> b` (excluding `a`), at most `max`.
fn points_along(a: [f32; 3], b: [f32; 3], spacing: f32, max: usize) -> Vec<[f32; 3]> {
    let d = sub3(b, a);
    let len = dot3(d, d).sqrt();
    let n = ((len / spacing.max(1e-3)).ceil() as usize).clamp(1, max.max(1));
    (1..=n).map(|i| add_scaled(a, d, i as f32 / n as f32)).collect()
}

/// LOD1+ template geometry (normalized + bone-remapped onto the LOD0 rig, Phase 77: re-bound
/// where the LOD's bind pose differs).
struct LodMesh {
    key: String,
    vertices: Vec<crate::scene::GpuVertex>,
    indices: Vec<u32>,
    albedo: Option<crate::dds_decode::RgbaImage>,
    spec_glow: Option<crate::dds_decode::SpecGlowMap>,
}

/// Largest bounds mismatch of a coarser LOD with LOD0 (Σ|Δmin|+|Δmax| / span) still used.
const MAX_LOD_BOUNDS_ERR: f32 = 1.0;

/// Phase 77: LOD chain audit of one unit type (`farust lod --coverage`).
#[derive(Debug, Clone, Default)]
pub struct UnitLodAudit {
    pub id: String,
    /// `Display.Mesh.LODs` entries in the blueprint.
    pub bp_levels: usize,
    /// Levels loaded (LOD0 + coarser meshes with their textures).
    pub loaded_levels: usize,
    /// Triangles per loaded level.
    pub triangles: Vec<usize>,
    /// Cutoffs of the loaded chain (last = never hidden).
    pub cutoffs: Vec<f32>,
    /// Bone mapping of each coarser level onto the LOD0 rig.
    pub bones: Vec<crate::mesh_lod::BoneCompat>,
    pub rigged: bool,
    /// Blueprint levels skipped: (level, reason).
    pub skipped: Vec<(usize, &'static str)>,
    /// Coarser-level bones without a LOD0 namesake: (level, bone name, LOD0 bone used).
    pub unmatched: Vec<(usize, String, String)>,
    /// Per coarser level: re-bound into the LOD0 bind pose (it matched LOD0's bounds better).
    pub rebind_used: Vec<bool>,
    /// Per coarser level: bounds mismatch with LOD0 after the choice (sum of |Δmin|+|Δmax| / span).
    pub bounds_err: Vec<f32>,
}

/// Projectile mesh template (`<Name>_lod0.scm` scaled by `Display.UniformScale`, nose along +Z).
struct ProjMesh {
    vertices: Vec<crate::scene::GpuVertex>,
    indices: Vec<u32>,
    albedo: Option<crate::dds_decode::RgbaImage>,
    /// Phase 181: linear `(specular, glow)` map from `*_SpecTeam.dds` so shells & warheads glow.
    spec_glow: Option<crate::dds_decode::SpecGlowMap>,
    /// World-space length along Z at instance scale 1.
    length: f32,
}

/// Phase 181: faction-specific projectile & beam visual palette used when an FA `PolyTrail` /
/// `BeamBlueprint` is absent (`FA_PATH=/nonexistent`, procedural fallbacks, and original content
/// factions: Verdant Bloom, The Lattice, Rustborn Salvage Fleets).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectileStyle {
    pub head: [f32; 4],
    pub tail: [f32; 4],
    pub glow: [f32; 4],
    pub beam: [f32; 4],
    pub muzzle: [f32; 4],
    pub arty_head: [f32; 4],
    pub arty_tail: [f32; 4],
    pub exhaust: [f32; 4],
    pub aa_head: [f32; 4],
    pub aa_tail: [f32; 4],
}

/// Phase 181: selects the authentic projectile & beam color palette for FA and content factions.
pub(crate) fn projectile_style(type_id: &str, army_rgb: [f32; 3]) -> ProjectileStyle {
    let lower = type_id.to_ascii_lowercase();
    if lower.starts_with("bloom_") {
        return ProjectileStyle {
            head: [0.90, 1.00, 0.56, 0.98],
            tail: [0.40, 0.88, 0.16, 0.88],
            glow: [0.62, 0.98, 0.28, 0.95],
            beam: [0.56, 0.96, 0.24, 0.95],
            muzzle: [0.78, 1.00, 0.42, 0.95],
            arty_head: [0.92, 0.98, 0.36, 0.98],
            arty_tail: [0.36, 0.78, 0.14, 0.85],
            exhaust: [0.74, 0.95, 0.28, 0.95],
            aa_head: [0.92, 1.00, 0.52, 0.98],
            aa_tail: [0.46, 0.92, 0.22, 0.88],
        };
    }
    if lower.starts_with("lattice_") {
        return ProjectileStyle {
            head: [0.95, 0.91, 1.00, 0.98],
            tail: [0.54, 0.38, 1.00, 0.90],
            glow: [0.68, 0.52, 1.00, 0.95],
            beam: [0.62, 0.46, 1.00, 0.96],
            muzzle: [0.82, 0.72, 1.00, 0.95],
            arty_head: [0.96, 0.84, 1.00, 0.98],
            arty_tail: [0.64, 0.30, 0.98, 0.88],
            exhaust: [0.76, 0.58, 1.00, 0.95],
            aa_head: [0.88, 0.94, 1.00, 0.98],
            aa_tail: [0.48, 0.56, 1.00, 0.90],
        };
    }
    if lower.starts_with("rustborn_") {
        return ProjectileStyle {
            head: [1.00, 0.92, 0.62, 0.98],
            tail: [0.94, 0.42, 0.10, 0.88],
            glow: [1.00, 0.58, 0.18, 0.95],
            beam: [1.00, 0.56, 0.16, 0.95],
            muzzle: [1.00, 0.78, 0.34, 0.95],
            arty_head: [1.00, 0.82, 0.38, 0.98],
            arty_tail: [0.88, 0.32, 0.08, 0.86],
            exhaust: [1.00, 0.52, 0.14, 0.95],
            aa_head: [1.00, 0.88, 0.52, 0.98],
            aa_tail: [0.94, 0.46, 0.12, 0.88],
        };
    }
    let bytes = type_id.as_bytes();
    let fac_char = if bytes.len() >= 3 && matches!(bytes[0] | 0x20, b'u' | b'x' | b'd') { bytes[1] | 0x20 } else { 0 };
    match fac_char {
        b'e' => ProjectileStyle {
            // UEF: hot golden-amber kinetic rounds & plasma tracers, cool blue beam fallback.
            head: [1.00, 0.96, 0.80, 0.98],
            tail: [1.00, 0.64, 0.18, 0.88],
            glow: [1.00, 0.82, 0.36, 0.95],
            beam: [0.42, 0.82, 1.00, 0.95],
            muzzle: [1.00, 0.88, 0.52, 0.95],
            arty_head: [1.00, 0.90, 0.54, 0.98],
            arty_tail: [0.96, 0.48, 0.14, 0.85],
            exhaust: [1.00, 0.72, 0.24, 0.95],
            aa_head: [1.00, 0.94, 0.68, 0.98],
            aa_tail: [0.95, 0.68, 0.26, 0.88],
        },
        b'r' => ProjectileStyle {
            // Cybran: hot pink-white core into crimson-red laser bolts & microwave beams.
            head: [1.00, 0.84, 0.78, 0.98],
            tail: [1.00, 0.18, 0.12, 0.92],
            glow: [1.00, 0.28, 0.18, 0.95],
            beam: [1.00, 0.16, 0.12, 0.96],
            muzzle: [1.00, 0.42, 0.26, 0.95],
            arty_head: [1.00, 0.68, 0.36, 0.98],
            arty_tail: [0.96, 0.22, 0.10, 0.88],
            exhaust: [1.00, 0.40, 0.16, 0.95],
            aa_head: [1.00, 0.76, 0.72, 0.98],
            aa_tail: [1.00, 0.22, 0.18, 0.90],
        },
        b'a' => ProjectileStyle {
            // Aeon: luminous jade-white core & emerald-turquoise plasma / Phason beams.
            head: [0.84, 1.00, 0.90, 0.98],
            tail: [0.18, 0.96, 0.48, 0.92],
            glow: [0.30, 1.00, 0.58, 0.95],
            beam: [0.22, 1.00, 0.52, 0.96],
            muzzle: [0.48, 1.00, 0.70, 0.95],
            arty_head: [0.76, 1.00, 0.92, 0.98],
            arty_tail: [0.20, 0.88, 0.68, 0.88],
            exhaust: [0.34, 1.00, 0.64, 0.95],
            aa_head: [0.82, 1.00, 0.94, 0.98],
            aa_tail: [0.26, 0.96, 0.72, 0.90],
        },
        b's' => ProjectileStyle {
            // Seraphim: incandescent solar cream-white core into radiant golden-amber plasma.
            head: [1.00, 0.98, 0.82, 0.98],
            tail: [1.00, 0.76, 0.16, 0.92],
            glow: [1.00, 0.86, 0.30, 0.95],
            beam: [1.00, 0.84, 0.24, 0.96],
            muzzle: [1.00, 0.92, 0.48, 0.95],
            arty_head: [1.00, 0.95, 0.66, 0.98],
            arty_tail: [1.00, 0.68, 0.14, 0.88],
            exhaust: [1.00, 0.82, 0.26, 0.95],
            aa_head: [1.00, 0.96, 0.74, 0.98],
            aa_tail: [1.00, 0.80, 0.22, 0.90],
        },
        _ => {
            let hot = [0.60 + army_rgb[0] * 0.40, 0.60 + army_rgb[1] * 0.40, 0.60 + army_rgb[2] * 0.40, 0.98];
            let body = [0.25 + army_rgb[0] * 0.75, 0.25 + army_rgb[1] * 0.75, 0.25 + army_rgb[2] * 0.75, 0.88];
            ProjectileStyle {
                head: hot,
                tail: body,
                glow: hot,
                beam: body,
                muzzle: [1.0, 0.88, 0.56, 0.95],
                arty_head: [1.0, 0.88, 0.52, 0.98],
                arty_tail: [0.95, 0.48, 0.16, 0.85],
                exhaust: [1.0, 0.72, 0.28, 0.95],
                aa_head: hot,
                aa_tail: body,
            }
        }
    }
}

/// Movement / flight animation family of a roster unit (used both at runtime and in `anim --coverage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MotionAnimKind {
    #[default]
    Stationary,
    WalkClip,
    FlightModel,
    NavalModel,
    HoverModel,
    TrackedWheeled,
    None,
}

impl MotionAnimKind {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            MotionAnimKind::Stationary => "stationary",
            MotionAnimKind::WalkClip => "walk_clip",
            MotionAnimKind::FlightModel => "flight_model",
            MotionAnimKind::NavalModel => "naval_model",
            MotionAnimKind::HoverModel => "hover_model",
            MotionAnimKind::TrackedWheeled => "tracked_wheeled",
            MotionAnimKind::None => "none",
        }
    }

    pub fn has_move_or_flight(self) -> bool {
        !matches!(self, MotionAnimKind::Stationary | MotionAnimKind::None)
    }
}

/// Phase 151: render-side motion state of one unit in one frame (see
/// [`LivingBattlefield::motion_probe`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MotionProbe {
    /// Yaw the hull is drawn with (radians).
    pub hull_yaw: f32,
    /// Turret yaw relative to the hull (radians).
    pub aim_yaw: f32,
    /// World yaw of the sim turret while engaged.
    pub aim_target: Option<f32>,
    /// Playing the walk clip.
    pub walking: bool,
    /// The rig has an idle clip it plays at rest.
    pub idle_clip: bool,
    pub has_turret: bool,
    /// Render turret slew speed (rad/s).
    pub yaw_speed: f32,
    /// Hull pitch / bank (radians) and hover / heave lift.
    pub pitch: f32,
    pub bank: f32,
    pub lift: f32,
    /// Walk clock (clip seconds).
    pub walk_t: f32,
    /// The walk clip's own slip at its stride (`None`: the clip plants no foot).
    pub clip_slip: Option<f32>,
}

/// Phase 194: render aim data of one weapon (slot = its order in the display weapon list):
/// its own slew speeds and FA aim-manipulator limits, its bind facing, and the sim weapon it
/// mirrors (matched by turret bone or label at load).
#[derive(Debug, Clone, Default)]
struct WeaponAimFx {
    yaw_bone: Option<String>,
    pitch_bone: Option<String>,
    bind_yaw: f32,
    yaw_center: f32,
    yaw_range: f32,
    pitch_center: f32,
    pitch_range: f32,
    yaw_speed: f32,
    pitch_speed: f32,
    splash: bool,
    sim_idx: Option<usize>,
    anti_air: bool,
    anti_surface: bool,
    naval_only: bool,
    sub_only: bool,
}

/// Phase 194: slewed world yaw + pitch per weapon slot (see `UnitVis::aim_w`).
#[derive(Debug, Clone, Default)]
struct AimWState {
    world: [f32; crate::sca::MAX_WEAPON_AIM],
    pitch: [f32; crate::sca::MAX_WEAPON_AIM],
}

/// Phase 194: stores `wt` as the unit's per-weapon target, reusing the box so a unit that
/// keeps its target across frames allocates nothing per frame.
fn set_weapon_target(st: &mut UnitVis, wt: WeaponTarget) {
    match &mut st.weapon_target {
        Some(b) => **b = wt,
        None => st.weapon_target = Some(Box::new(wt)),
    }
}

/// Phase 194: the unit's current aim target as the per-weapon aim sees it.
#[derive(Debug, Clone, Copy, Default)]
struct WeaponTarget {
    pos: [f32; 3],
    dist: f32,
    dy: f32,
    air: bool,
    naval: bool,
    sub: bool,
}

/// Per-type render behaviour derived from the blueprint (Phase 17 + Phase 61).
#[derive(Debug, Clone)]
struct UnitFxInfo {
    /// Phase 194: per-weapon aim (empty = the unit-wide aim below drives every turret).
    weapon_aim: Vec<WeaponAimFx>,
    /// Phase 194: the type is `SUBMERSIBLE` (cached once per type, not looked up per frame).
    is_sub: bool,
    /// Max barrel elevation (radians) and turret slew speeds (rad/s).
    max_pitch: f32,
    yaw_speed: f32,
    pitch_speed: f32,
    /// Has an area (shell-firing) weapon: barrels elevate for a ballistic arc.
    indirect: bool,
    /// Projectile template keys for shells / missiles (`None` = glow tracer fallback).
    shell_proj: Option<String>,
    missile_proj: Option<String>,
    /// Phase 208: projectile template key of each blueprint weapon slot (per-weapon units,
    /// [`crate::effects::per_weapon_fx`]; empty for the others).
    slot_proj: Vec<Option<String>>,
    personal_shield: bool,
    /// Phase 220: FA shield looks (blueprint and enhancements).
    shield_visuals: Vec<crate::shield_fx::ShieldVisual>,
    bank_factor: f32,
    winged: bool,
    contrail: bool,
    motion_kind: MotionAnimKind,
    is_transport: bool,
    is_staging: bool,
    /// Phase 218: blueprint weapon slot of `rig.weapon_unpack` (the sim weapon with this
    /// `bp_slot` drives it) and its `WeaponRepackTimeout` (a silo's hatch stays open that long).
    unpack_slot: Option<u8>,
    unpack_repack_secs: f32,
    /// Phase 218: the type has an upgrade clip (`Display.AnimationUpgrade`, even one
    /// `units.scd` lacks): FA hides the unit it upgrades into until the upgrade completes.
    upgrade_hides_new: bool,
    is_factory: bool,
    is_builder: bool,
    recoil_return_secs: f32,
    build_rate: f32,
    /// Phase 209: bubbles over a moving seabed walker (FA `MovementEffects.Seabed` `UnderWater01`).
    seabed_bubbles: bool,
    /// Phase 217: FA's death data (class, size, wreck layers, clip weights).
    death: crate::death_fx::DeathSpec,
}

/// Barrel pitch toward a target `dist` m away and `dy` m higher. Phase 193: a sim artillery
/// weapon (`FireModel::arty`) elevates to FA's ballistic launch angle (gravity 4.9 m/s²,
/// `MuzzleVelocity` scaled below `MuzzleVelocityReduceDistance`, high or low arc), the same
/// solution the sim's shells fly; other area weapons keep the generic lob.
fn indirect_pitch(u: &crate::skirmish::Unit, fx: &UnitFxInfo, air: bool, dist: f32, dy: f32) -> f32 {
    let lo = -0.26f32;
    if !air && let Some(a) = u.weapons.iter().find_map(|w| w.fire.arty) {
        return fa_launch_pitch(&a, dist, dy).clamp(lo.min(fx.max_pitch), fx.max_pitch);
    }
    let arc = if fx.indirect && !air { (dist / 4.0).min(18.0) } else { 0.0 };
    crate::sca::aim_pitch(dist, dy, arc, lo, fx.max_pitch)
}

/// FA's launch angle (radians) for an artillery shell over `d` m with `dy` m rise (f32 mirror
/// of [`crate::skirmish::artillery_flight`]; out of reach → 45°).
fn fa_launch_pitch(a: &crate::skirmish::ArtySpec, d: f32, dy: f32) -> f32 {
    let g = crate::skirmish::FA_GRAVITY_MILLI as f32 / 1000.0;
    let d = d.max(0.1);
    let mut v = a.velocity as f32 / 1000.0;
    let rd = a.reduce_dist as f32 / 1000.0;
    if rd > 0.0 && d < rd {
        v *= (d / rd).sqrt();
    }
    let v2 = v * v;
    let disc = v2 * v2 - g * (g * d * d + 2.0 * dy * v2);
    if disc < 0.0 {
        return std::f32::consts::FRAC_PI_4;
    }
    let s = disc.sqrt();
    let n = if a.high_arc { v2 + s } else { (v2 - s).max(0.0) };
    let p = (n / (g * d)).atan();
    if p.is_finite() { p } else { std::f32::consts::FRAC_PI_4 }
}

impl Default for UnitFxInfo {
    fn default() -> Self {
        Self {
            weapon_aim: Vec::new(),
            is_sub: false,
            max_pitch: 1.2,
            yaw_speed: 1.6,
            pitch_speed: 1.0,
            indirect: false,
            shell_proj: None,
            missile_proj: None,
            slot_proj: Vec::new(),
            personal_shield: false,
            shield_visuals: Vec::new(),
            bank_factor: 2.0,
            winged: true,
            contrail: false,
            motion_kind: MotionAnimKind::Stationary,
            is_transport: false,
            is_staging: false,
            unpack_slot: None,
            unpack_repack_secs: 0.0,
            upgrade_hides_new: false,
            is_factory: false,
            is_builder: false,
            recoil_return_secs: RECOIL_RETURN_SECS,
            build_rate: 1.0,
            seabed_bubbles: false,
            death: crate::death_fx::DeathSpec::default(),
        }
    }
}

/// Per-unit-type render assets loaded once (in parallel) at startup.
struct UnitRenderAssets {
    id: String,
    rig: Option<crate::sca::UnitRig>,
    /// Bone index (as `f32`) per template vertex, matching `play::UnitMeshCache`'s mesh.
    vertex_bones: Vec<f32>,
    /// Phase 77: LOD1.. meshes (LOD0 is `play::UnitMeshCache`'s template `<ID>`).
    lods: Vec<LodMesh>,
    /// Switch cutoff per level of the chain (`lods.len() + 1` entries, last = [`crate::gpu_cull::NEVER`]).
    lod_cutoffs: Vec<f32>,
    audit: UnitLodAudit,
    /// Template height (normalized units, before instance scale) for the build-up clip plane.
    height: f32,
    fx: UnitFxInfo,
    /// Phase 139: template half extents `[x, z]` (footprint for slope fit / corner checks).
    half_ext: [f32; 2],
    /// Phase 139: pose grounding of land units and structures (`None`: air, naval, hover).
    ground: Option<PoseGround>,
    /// Phase 139: FA hover height of a hover-model unit (`Physics.Elevation` in this template's
    /// scale, before instance scale): FA rides the mesh origin that high above the surface.
    hover_elevation: f32,
    /// Phase 179: structure idle life (rotators / sliders live on the rig; effects here).
    idle: Option<IdleRuntime>,
    /// Phase 179: how much of the declared / extracted idle life resolved (`None`: none).
    idle_res: Option<IdleResolve>,
    /// Phase 159: blueprint `Physics.MeshExtentsX/Y/Z` (sizes the Aeon build pool).
    mesh_extents: [Option<f32>; 3],
    /// Phase 219: blueprint `Display.Tarmacs` (FA's pads).
    tarmacs: Vec<crate::tarmacs::TarmacBp>,
}

/// Phase 179: a structure type's idle life resolved against its rig.
#[derive(Debug, Clone, Default)]
struct IdleRuntime {
    /// Seconds each gate (`[Always, Active, Stopped]`) takes to spin up / down (FA rotator accel).
    spin_secs: [f32; crate::sca::IDLE_GATES],
    /// Seconds after which every held slider / turn / open clip has arrived.
    open_secs: f32,
    /// Gate of `rig.hold_open` and of the looping `rig.activate` clip.
    open_gate: u8,
    loop_gate: u8,
    fx: Vec<IdleFxRt>,
}

/// Phase 179: one ambient effect of an [`IdleRuntime`].
#[derive(Debug, Clone)]
struct IdleFxRt {
    /// Template-space spawn points (resolved bones + offset; the origin when none resolve).
    points: Vec<[f32; 3]>,
    /// FA emitters (normalised paths, [`crate::effects::EffectLibrary::idle`]) while running /
    /// while a gated effect is stopped.
    emitters: Vec<String>,
    emitters_off: Vec<String>,
    /// Procedural look (content effects; fallback when no FA emitter compiles).
    kind: Option<crate::structure_idle::ProcKind>,
    color: [f32; 3],
    scale: f32,
    /// Spawns per second per point (`0`: the emitter's own rate / the kind's default).
    rate: f32,
    water: Option<bool>,
    gate: u8,
}

/// Phase 179: what of a type's idle life resolved against its rig (`(resolved, declared)`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdleResolve {
    pub rotators: (usize, usize),
    pub sliders: (usize, usize),
    pub clips: (usize, usize),
    /// Effects whose bones resolved (emitter compilation is checked against the library).
    pub effects: (usize, usize),
}

/// Phase 210: one bone the renderer moves by itself (not from a clip), and the data behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcMotion {
    pub bone: String,
    /// `spin`, `turn`, `swing`, `slide`, `glide`, `storage` (idle life), or the name rule that
    /// moves it (`spinner`, `wheel`, `door`, `gear`, `nacelle`).
    pub kind: &'static str,
    /// `always`, `active` (paused / unpowered / intel or shield off stops it), `stopped` (only
    /// while the unit stands still).
    pub gate: &'static str,
    /// The FA script file and function, or `Display.IdleLife`; `None`: moved for its name only.
    pub source: Option<String>,
}

/// Phase 210: tilts the FA engine bones named by `CreateThrustController` (`(bone, source)`)
/// with the flight model, the way the Phase 61 VTOL nacelle rule tilts content engines.
fn set_thrust_bones(rig: &mut crate::sca::UnitRig, bones: &[(String, String)]) {
    let idx: Vec<usize> = bones
        .iter()
        .filter_map(|(b, _)| rig.bones.iter().position(|x| x.name.trim().eq_ignore_ascii_case(b)))
        .collect();
    rig.controls.nacelle_bones = idx;
}

/// Phase 210: every bone `rig` moves by itself, with where it comes from (`life`: the idle life
/// resolved onto it; `thrust`: FA thrust-controller engine bones).
pub fn proc_motions(
    rig: &crate::sca::UnitRig,
    life: Option<&crate::structure_idle::IdleLife>,
    thrust: &[(String, String)],
) -> Vec<ProcMotion> {
    use crate::sca::IdleMotion;
    let name = |b: usize| rig.bones.get(b).map_or_else(String::new, |x| x.name.trim().to_string());
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim()) || (a.is_empty() && b.is_empty());
    let src = |s: Option<&String>| {
        s.map(|s| if s.is_empty() { "Display.IdleLife".to_string() } else { s.clone() })
            .or_else(|| life.map(|_| "Display.IdleLife".to_string()))
    };
    let mut out = Vec::new();
    for ib in &rig.controls.idle_bones {
        let bone = name(ib.bone);
        let is_root = ib.bone == 0;
        let hit = |b: &str| same(b, &bone) || (is_root && b.is_empty());
        let (kind, source) = match ib.motion {
            IdleMotion::Spin { .. } | IdleMotion::Turn { .. } | IdleMotion::Sweep { .. } => {
                let kind = match ib.motion {
                    IdleMotion::Spin { .. } => "spin",
                    IdleMotion::Turn { .. } => "turn",
                    _ => "swing",
                };
                (kind, src(life.and_then(|l| l.rotators.iter().find(|r| hit(&r.bone))).map(|r| &r.source)))
            }
            IdleMotion::Hold { .. } | IdleMotion::PingPong { .. } => {
                let kind = if matches!(ib.motion, IdleMotion::Hold { .. }) { "slide" } else { "glide" };
                (kind, src(life.and_then(|l| l.sliders.iter().find(|r| hit(&r.bone))).map(|r| &r.source)))
            }
            IdleMotion::Storage { .. } => {
                ("storage", src(life.and_then(|l| l.storage.iter().find(|r| hit(&r.bone))).map(|r| &r.source)))
            }
        };
        let gate = match ib.gate {
            0 => "always",
            1 => "active",
            _ => "stopped",
        };
        out.push(ProcMotion { bone, kind, gate, source });
    }
    // Phase 212: wheels the blueprint declares (`Display.IdleLife.Wheels`).
    for &b in rig.controls.declared_wheels.iter().filter(|b| rig.controls.wheel_bones.contains(b)) {
        out.push(ProcMotion {
            bone: name(b),
            kind: "wheel",
            gate: "always",
            source: Some("Display.IdleLife.Wheels".into()),
        });
    }
    for (b, rule) in rig.name_motion_bones() {
        let bone = name(b);
        let source = (rule == "nacelle")
            .then(|| thrust.iter().find(|(t, _)| same(t, &bone)).map(|(_, s)| format!("{s} (CreateThrustController)")))
            .flatten();
        let kind = if source.is_some() { "thrust" } else { rule };
        out.push(ProcMotion { bone, kind, gate: "always", source });
    }
    out
}

/// Phase 179: idle emitters the renderer can draw (it has no refraction pass: FA's heat
/// shimmer / distortion emitters are skipped).
fn idle_drawable(em: &crate::effects::CompiledEmitter) -> bool {
    em.bp.blend_mode != crate::effects::BlendMode::Refract
}

/// Phase 179: particles one idle emitter spawn may place (attached emitters re-fire often).
const IDLE_EMIT_CAP: usize = 2;

/// Phase 179: maps a blueprint clip key (`AnimationOpen`, ...) of `IdleLife` to its path.
fn display_clip_path<'i>(inf: &'i crate::scene::UnitDisplayInfo, key: &'i str) -> Option<&'i str> {
    // A literal clip path from the unit script.
    if key.to_ascii_lowercase().ends_with(".sca") {
        return Some(key);
    }
    let p = match key.to_ascii_lowercase().as_str() {
        "animationopen" => inf.open_anim.as_ref(),
        "animationpermopen" => inf.perm_open_anim.as_ref(),
        "animationactivate" => inf.activate_anim.as_ref(),
        "animationidle" => inf.idle_anim.as_ref(),
        "animationbuild" => inf.build_anim.as_ref(),
        "animationupgrade" => inf.upgrade_anim.as_ref(),
        "animationfinishbuildland" => inf.finish_build_anim.as_ref(),
        "loopinganimation" => inf.looping_anim.as_ref(),
        _ => None,
    };
    p.map(String::as_str)
}

/// Phase 179: resolves `life` onto `rig` (idle bones, held / looping clips through `clip`,
/// effect spawn points) and returns the effect runtime (`None`: nothing resolved).
fn build_idle_runtime(
    rig: &mut crate::sca::UnitRig,
    life: &crate::structure_idle::IdleLife,
    templates: &BTreeMap<String, Vec<String>>,
    clip: &dyn Fn(&str) -> Option<crate::sca::AnimClip>,
    mesh_per_m: f32,
) -> (Option<IdleRuntime>, IdleResolve) {
    use crate::structure_idle::{Layer, SlideMode};
    let has_bone = |n: &str| n.is_empty() || rig.bones.iter().any(|b| b.name.trim().eq_ignore_ascii_case(n));
    let mut res = IdleResolve {
        rotators: (life.rotators.iter().filter(|r| has_bone(&r.bone)).count(), life.rotators.len()),
        sliders: (life.sliders.iter().filter(|r| has_bone(&r.bone)).count(), life.sliders.len()),
        clips: (
            0,
            usize::from(life.idle_clip) + usize::from(life.open_clip.is_some()) + usize::from(life.loop_clip.is_some()),
        ),
        effects: (0, life.effects.len()),
    };
    let resolved = rig.set_idle_bones(life, mesh_per_m);
    let mut rt =
        IdleRuntime { spin_secs: [0.4; crate::sca::IDLE_GATES], open_gate: 0, loop_gate: 0, ..IdleRuntime::default() };
    for r in &life.rotators {
        let g = r.gate.index();
        let secs = if r.accel > 1e-3 { r.speed.abs() / r.accel } else { 0.4 };
        rt.spin_secs[g] = rt.spin_secs[g].max(secs.clamp(0.2, 12.0));
        if let Some(goal) = r.goal
            && r.speed.abs() > 1e-3
        {
            rt.open_secs = rt.open_secs.max((goal / r.speed).abs());
        }
    }
    for sl in &life.sliders {
        if sl.mode == SlideMode::Hold && sl.speed > 1e-4 {
            let len = (sl.goal[0] * sl.goal[0] + sl.goal[1] * sl.goal[1] + sl.goal[2] * sl.goal[2]).sqrt();
            rt.open_secs = rt.open_secs.max(len / sl.speed);
        }
    }
    let mut any = resolved > 0;
    if let Some(key) = life.open_clip.as_deref()
        && let Some(c) = clip(key)
    {
        rt.open_secs = rt.open_secs.max(c.duration());
        // FA plays it once and holds it: never also loop the same clip.
        if key.eq_ignore_ascii_case("AnimationActivate") {
            rig.activate = None;
        }
        // Phase 218: FA holds it open; it is not also the build clip (XEB0204).
        let same = |o: &crate::sca::AnimClip| {
            crate::clip_moments::fingerprint(&o.anim) == crate::clip_moments::fingerprint(&c.anim)
        };
        if rig.work.as_ref().is_some_and(|(w, _)| same(w)) {
            rig.work = None;
        }
        rig.hold_open = Some(c);
        rt.open_gate = life.open_gate.index() as u8;
        res.clips.0 += 1;
        any = true;
    }
    if let Some(key) = life.loop_clip.as_deref() {
        if rig.activate.is_none() {
            rig.activate = clip(key);
        }
        if rig.activate.is_some() {
            rt.loop_gate = life.loop_gate.index() as u8;
            res.clips.0 += 1;
            any = true;
        }
    }
    if life.idle_clip {
        if rig.idle.is_none() {
            rig.idle = clip("idle").or_else(|| clip("AnimationIdle"));
        }
        if rig.idle.is_some() {
            res.clips.0 += 1;
            any = true;
        }
    }
    rt.open_secs = rt.open_secs.clamp(0.0, 30.0);
    let find = |n: &str| rig.bones.iter().position(|b| b.name.trim().eq_ignore_ascii_case(n));
    for e in &life.effects {
        let emitters = crate::structure_idle::effect_emitters(e, templates, false);
        let emitters_off = crate::structure_idle::effect_emitters(e, templates, true);
        if emitters.is_empty() && emitters_off.is_empty() && e.kind.is_none() {
            continue;
        }
        if e.bones.is_empty() || e.bones.iter().any(|b| find(b).is_some()) {
            res.effects.0 += 1;
        }
        let off = [e.offset[0] * rig.norm_scale, e.offset[1] * rig.norm_scale, e.offset[2] * rig.norm_scale];
        let mut points: Vec<[f32; 3]> = e
            .bones
            .iter()
            .filter_map(|b| find(b))
            .map(|bi| {
                let p = rig.bone_norm_pos(bi, crate::sca::AimPose::default());
                [p[0] + off[0], p[1] + off[1], p[2] + off[2]]
            })
            .collect();
        points.dedup();
        if points.is_empty() {
            if !e.bones.is_empty() {
                continue;
            }
            points.push(off);
        }
        // Bound the per-type cost (URB1301 names 72 candidate light bones).
        points.truncate(12);
        rt.fx.push(IdleFxRt {
            points,
            emitters,
            emitters_off,
            kind: e.kind,
            color: e.color,
            scale: e.scale,
            rate: e.rate,
            water: e.layer.map(|l| l == Layer::Water),
            gate: e.gate.index() as u8,
        });
        any = true;
    }
    (any.then_some(rt), res)
}

/// Phase 139: per-bone hull points of a land unit / structure mesh, to keep its animated pose
/// on the ground: the posed lowest point is held where the rest pose has it (walk cycles, idle,
/// open / activate clips may otherwise lift the whole model off the terrain).
struct PoseGround {
    /// `(bone, template point)`: each bone's extreme vertices along 26 directions.
    points: Vec<(u32, [f32; 3])>,
    /// Lowest template `y` in the rest pose (`< 0` for foundations below the FA origin).
    rest_floor: f32,
    /// Structures are only lowered (an anim may never raise the foundation out of the ground);
    /// mobile units are held on the floor both ways (feet stay planted).
    structure: bool,
}

impl PoseGround {
    fn new(positions: impl Iterator<Item = ([f32; 3], u32)>, structure: bool) -> Option<Self> {
        let mut dirs = Vec::with_capacity(26);
        for x in -1i32..=1 {
            for y in -1i32..=1 {
                for z in -1i32..=1 {
                    if (x, y, z) != (0, 0, 0) {
                        dirs.push([x as f32, y as f32, z as f32]);
                    }
                }
            }
        }
        let mut best: BTreeMap<u32, Vec<(f32, [f32; 3])>> = BTreeMap::new();
        let mut rest_floor = f32::INFINITY;
        for (p, b) in positions {
            rest_floor = rest_floor.min(p[1]);
            let e = best.entry(b).or_insert_with(|| vec![(f32::NEG_INFINITY, p); dirs.len()]);
            for (slot, d) in e.iter_mut().zip(&dirs) {
                let v = p[0] * d[0] + p[1] * d[1] + p[2] * d[2];
                if v > slot.0 {
                    *slot = (v, p);
                }
            }
        }
        if !rest_floor.is_finite() {
            return None;
        }
        let mut points = Vec::new();
        for (b, ext) in best {
            for (_, p) in ext {
                if !points.iter().any(|&(pb, q): &(u32, [f32; 3])| pb == b && q == p) {
                    points.push((b, p));
                }
            }
        }
        Some(Self { points, rest_floor, structure })
    }

    /// Lowest template `y` of the hull points under `palette`.
    fn posed_floor(&self, palette: &[[[f32; 4]; 4]]) -> f32 {
        self.points
            .iter()
            .filter_map(|&(b, p)| palette.get(b as usize).map(|m| crate::sca::skin_point(m, p)[1]))
            .fold(f32::INFINITY, f32::min)
    }

    /// Shifts `palette` (template-space translation) so the posed floor rests where the rest
    /// pose's does; returns the shift.
    fn apply(&self, palette: &mut [[[f32; 4]; 4]]) -> f32 {
        let floor = self.posed_floor(palette);
        if !floor.is_finite() {
            return 0.0;
        }
        let mut dy = self.rest_floor - floor;
        if self.structure {
            dy = dy.min(0.0);
        }
        if dy.abs() > 1e-6 {
            for m in palette.iter_mut() {
                m[3][1] += dy;
            }
        }
        dy
    }
}

/// Uniform scale of a unit instance (length of its first basis column).
fn inst_scale(inst: &GpuUnitInstance) -> f32 {
    (inst.row0[0] * inst.row0[0] + inst.row1[0] * inst.row1[0] + inst.row2[0] * inst.row2[0]).sqrt()
}

/// Phase 151: stride speed of a rig's walk clip (template units per clip second): how fast the
/// planted foot (the lowest animated hull point, while it stays on the ground) moves backwards
/// under the body over one cycle, plus the clip's own slip at that constant speed (how unevenly
/// the authored foot moves: 0 = perfectly planted). `None` without a walk clip or without foot
/// contact (hovering walkers).
fn measure_walk_stride(
    rig: &crate::sca::UnitRig,
    ground: &PoseGround,
    verts: &[(u32, [f32; 3])],
    half_span: f32,
) -> Option<(f32, f32, Vec<u32>)> {
    let clip = rig.walk.as_ref()?;
    let d = clip.duration();
    if d <= 1e-3 || ground.points.is_empty() {
        return None;
    }
    const N: usize = 96;
    let dt = d / N as f32;
    let tol = (0.03 * half_span).max(1e-3);
    let palettes: Vec<Vec<[[f32; 4]; 4]>> =
        (0..=N).map(|k| rig.palette(crate::sca::AnimMode::Walk, (k as f32 * dt).min(d - 1e-4), 0.0)).collect();
    let skin = |pal: &[[[f32; 4]; 4]], (b, p): (u32, [f32; 3])| {
        pal.get(b as usize).map_or(p, |m| crate::sca::skin_point(m, p))
    };
    // Feet: bones whose hull points the clip moves (some rigs carry a rigid point below them).
    let mut feet: Vec<u32> = ground
        .points
        .iter()
        .filter(|&&(b, p)| {
            let p0 = skin(&palettes[0], (b, p));
            palettes.iter().any(|pal| {
                let q = skin(pal, (b, p));
                (q[0] - p0[0]).abs() + (q[1] - p0[1]).abs() + (q[2] - p0[2]).abs() > tol
            })
        })
        .map(|&(b, _)| b)
        .collect();
    feet.sort_unstable();
    feet.dedup();
    // Every mesh vertex on those bones (the drawn contact point, not just the hull extremes).
    let pts: Vec<(u32, [f32; 3])> = verts.iter().copied().filter(|(b, _)| feet.binary_search(b).is_ok()).collect();
    if pts.is_empty() {
        return None;
    }
    let frames: Vec<Vec<[f32; 3]>> = palettes.iter().map(|pal| pts.iter().map(|&v| skin(pal, v)).collect()).collect();
    let moving: Vec<usize> = (0..pts.len()).collect();
    let mut steps = Vec::with_capacity(N);
    let mut prev: Option<(usize, [f32; 3])> = None;
    for posed in &frames {
        let low = moving.iter().copied().min_by(|&a, &b| posed[a][1].total_cmp(&posed[b][1]))?;
        if let Some((pi, pp)) = prev {
            let now = posed[pi];
            if now[1] - posed[low][1] <= tol {
                steps.push((now[0] - pp[0]).hypot(now[2] - pp[2]));
            }
        }
        prev = Some((low, posed[low]));
    }
    let dist: f32 = steps.iter().sum();
    let time = steps.len() as f32 * dt;
    if time < 0.25 * d || dist <= 1e-3 * half_span.max(1e-3) {
        return None;
    }
    // The median contact step minimizes the summed slip |step - stride dt| (what the eye and
    // `farust motion-audit` see), unlike the mean that a few fast frames pull up.
    let mut sorted = steps.clone();
    sorted.sort_by(f32::total_cmp);
    let stride = (sorted[sorted.len() / 2] / dt).max(1e-4);
    let slip = steps.iter().map(|s| (s - stride * dt).abs()).sum::<f32>() / (stride * time);
    Some((stride, slip, feet))
}

/// Phase 139: pitch / roll `(rad)` of the drawn terrain under a footprint centred on `xz` with
/// heading `yaw` and half extents `half = [right, forward]` (conventions of [`ypr_basis`]:
/// nose-up pitch positive, positive roll lowers the local +X side).
pub fn ground_tilt(scmap: &ScMap, xz: [f32; 2], yaw: f32, half: [f32; 2]) -> (f32, f32) {
    ground_tilt_on(scmap, xz, yaw, half, false)
}

/// [`ground_tilt`] on the seabed (`seabed = true`: the drawn terrain under the water, for
/// seabed walkers) or on the terrain / water surface.
pub fn ground_tilt_on(scmap: &ScMap, xz: [f32; 2], yaw: f32, half: [f32; 2], seabed: bool) -> (f32, f32) {
    let (sy, cy) = yaw.sin_cos();
    let (hx, hz) = (half[0].max(0.25), half[1].max(0.25));
    let h = |dx: f32, dz: f32| crate::play::sample_ground_y(scmap, xz[0] + dx, xz[1] + dz, seabed);
    let (front, back) = (h(sy * hz, cy * hz), h(-sy * hz, -cy * hz));
    let (right, left) = (h(cy * hx, -sy * hx), h(-cy * hx, sy * hx));
    (((front - back) / (2.0 * hz)).atan(), ((left - right) / (2.0 * hx)).atan())
}

/// Phase 139: drop (`<= 0`) that rests a level structure on the lowest drawn-terrain point of
/// its footprint (FA flattens the ground under a structure; the render terrain is fixed, so a
/// structure on uneven ground sinks into the high side instead of hanging over the low side).
pub fn footprint_drop(scmap: &ScMap, xz: [f32; 2], half: [f32; 2]) -> f32 {
    let h = |dx: f32, dz: f32| crate::play::sample_terrain_y(scmap, xz[0] + dx, xz[1] + dz);
    let c = h(0.0, 0.0);
    let lowest = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)]
        .iter()
        .map(|&(a, b)| h(a * half[0], b * half[1]))
        .fold(c, f32::min);
    lowest - c
}

/// Phase 139: largest height above the drawn terrain of the four base corners (template
/// `y = 0` plane, half extents `half` along `l` / `fw`) of a hull at `pos` with basis
/// `(l, _, fw)`; `> 0` means a corner hangs in the air.
pub fn footprint_hang(scmap: &ScMap, pos: [f32; 3], l: [f32; 3], fw: [f32; 3], half: [f32; 2]) -> f32 {
    footprint_hang_on(scmap, pos, l, fw, half, false)
}

/// [`footprint_hang`] over the seabed (`seabed = true`) or the terrain / water surface.
pub fn footprint_hang_on(scmap: &ScMap, pos: [f32; 3], l: [f32; 3], fw: [f32; 3], half: [f32; 2], seabed: bool) -> f32 {
    [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
        .iter()
        .map(|&(a, b)| {
            let p = [
                pos[0] + l[0] * a * half[0] + fw[0] * b * half[1],
                pos[1] + l[1] * a * half[0] + fw[1] * b * half[1],
                pos[2] + l[2] * a * half[0] + fw[2] * b * half[1],
            ];
            p[1] - crate::play::sample_ground_y(scmap, p[0], p[2], seabed)
        })
        .fold(f32::NEG_INFINITY, f32::max)
}

#[derive(Clone, Copy, Debug)]
struct FxUnit {
    pos: [f32; 3],
    radius: f32,
    acu: bool,
    /// Phase 207: the unit's army (a commander's death nuke takes its faction's look).
    army: crate::skirmish::ArmyId,
}

/// Visual flight phase of an air unit (derived purely from read-only sim state & frame diffs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum AirFlightPhase {
    #[default]
    Airborne,
    Takeoff,
    ApproachStaging,
    DockedOnPad,
    TransportLoad,
    TransportUnload,
    IdleLanded,
}

/// Snapshot of a destroyed unit's last visual attitude so its wreck settles smoothly from it.
#[derive(Clone, Copy, Debug)]
struct DeadPose {
    yaw: f32,
    pitch: f32,
    roll: f32,
    world_y: f32,
    was_air: bool,
    impacted: bool,
}

/// Render-only per-unit history (crossfades, turret slew, motion, air flight/gear, factory doors,
/// shield hits, last pose).
#[derive(Clone, Debug)]
struct UnitVis {
    seen: u64,
    type_id: String,
    asset_idx: Option<usize>,
    /// Catalog footprint `[size x, size y]` of `type_id` (set with it, see `UnitSlot::catalog_size`).
    size_xy: Option<[f32; 2]>,
    vis_fx: Option<FxUnit>,
    shot_seen: Option<u64>,
    /// Phase 215: `(weapon slot, tick)` of each timed charge flash drawn and not yet followed by
    /// that weapon's shot (empty, no allocation, for every unit without one).
    charge_at: Vec<(u8, u64)>,
    // Clip crossfade.
    mode: Option<crate::sca::AnimMode>,
    prev_mode: crate::sca::AnimMode,
    mode_since: f32,
    // Factory/engineer work clip (`AnimationBuild` / `AnimationOpen`).
    work_t: f32,
    work_w: f32,
    // Per-produced-unit factory door/platform cycle & upgrade/activate/water clips.
    door_open: f32,
    door_hold_until: f32,
    last_build_key: Option<(String, i64)>,
    upgrade_w: f32,
    upgrade_prog: f32,
    /// Phase 218: when this silo last launched (its missile count dropped) and that count.
    silo_launch_at: Option<f32>,
    silo_seen: u32,
    activate_t: f32,
    water_w: f32,
    // Weapon aim: world yaw + elevation target, slewed relative yaw/pitch, recoil, fire/unpack/reload.
    aim_target: Option<(f32, f32)>,
    aim_yaw: f32,
    aim_pitch: f32,
    aim_init: bool,
    /// Phase 194: per-weapon slewed world yaw + pitch (boxed: only turreted units ever
    /// allocate it, so the per-unit frame state keeps its old size for everyone else).
    aim_w: Option<Box<AimWState>>,
    aim_w_init: bool,
    /// Phase 194: every weapon has slewed back to its rest facing and no target is tracked;
    /// the per-weapon slew is then skipped until a target appears again.
    aim_w_settled: bool,
    weapon_target: Option<Box<WeaponTarget>>,
    /// Phase 194: this unit is a `SUBMERSIBLE` (drawn submerged, no surface wake).
    is_sub: bool,
    shot_at: f32,
    shot_seq: u32,
    fire_anim_at: f32,
    reload_anim_at: f32,
    unpack_w: f32,
    last_muzzle_pos: Option<[f32; 3]>,
    // Motion: tick-to-tick velocity (world units/s), interpolated heading, bank, pitch, accel.
    motion_init: bool,
    last_snap_tick: u64,
    vel: [f32; 2],
    prev_speed: f32,
    accel: f32,
    heading: f32,
    heading_init: bool,
    yaw_rate: f32,
    bank: f32,
    pitch: f32,
    wheel_angle: f32,
    spinner_angle: f32,
    // Phase 151: walk clip time (clip seconds), advanced with the ground speed (no foot slide),
    // and the hull yaw the relative turret aim was last expressed against.
    walk_t: f32,
    aim_hull_yaw: f32,
    drawn_yaw: f32,
    tips: Option<[[f32; 3]; 2]>,
    wake_accum: f32,
    // Air takeoff/landing, landing gear, staging pad & transport load/unload state.
    air_phase: AirFlightPhase,
    alt_factor: f32,
    takeoff_elapsed: f32,
    prev_alt_y: Option<f32>,
    gear_deploy: f32,
    /// Phase 218: the gear is folding up (FA plays `AnimationTakeOff`, not the landing clip).
    gear_rising: bool,
    transport_open: f32,
    prev_cargo_len: usize,
    transport_hold_until: f32,
    prev_carried_by: Option<u32>,
    prev_was_docked: bool,
    idle_secs: f32,
    // Unloaded passenger drop-settle from transport altitude.
    drop_settle_t: f32,
    drop_from_dy: f32,
    // Override position/yaw for docked aircraft (staging pad) or slung cargo (transport attach bone).
    carried_override_pos: Option<[f32; 3]>,
    carried_override_yaw: Option<f32>,
    carried_override_pitch: f32,
    carried_override_roll: f32,
    // Naval heave / hover lift cached for play.rs.
    extra_lift: f32,
    // Phase 139: land units pitch / roll with the drawn terrain under their footprint;
    // structures drop (`<= 0`) onto the lowest point of theirs.
    ground_pitch: f32,
    ground_roll: f32,
    ground_dy: f32,
    // Shields.
    shield_hp: i64,
    hit_dir: [f32; 3],
    hit_at: f32,
    // Last posed (pre-skin) instance, for the death clip & exact bone queries.
    last_inst: Option<GpuUnitInstance>,
    last_inst_frame: u64,
    // Phase 179: structure idle life per gate (`[Always, Active]`): spin level `0..=1`,
    // speed-weighted clock, seconds open, and the effect clock.
    idle_init: bool,
    /// The army's stored `[mass, energy]` fraction as drawn on storage tanks (eased).
    storage_fill: [f32; 2],
    idle_level: [f32; crate::sca::IDLE_GATES],
    idle_clock: [f32; crate::sca::IDLE_GATES],
    idle_open: [f32; crate::sca::IDLE_GATES],
    idle_fx_t: [f32; crate::sca::IDLE_GATES],
    // Phase 188: tread scroll phase (pattern periods) of the −X / +X tracks.
    tread_phase: [f32; 2],
}

impl Default for UnitVis {
    fn default() -> Self {
        Self {
            seen: 0,
            type_id: String::new(),
            asset_idx: None,
            size_xy: None,
            vis_fx: None,
            shot_seen: None,
            charge_at: Vec::new(),
            mode: None,
            prev_mode: crate::sca::AnimMode::Rest,
            mode_since: f32::NEG_INFINITY,
            work_t: 0.0,
            work_w: 0.0,
            door_open: 0.0,
            door_hold_until: f32::NEG_INFINITY,
            last_build_key: None,
            upgrade_w: 0.0,
            silo_launch_at: None,
            silo_seen: 0,
            upgrade_prog: 0.0,
            activate_t: 0.0,
            water_w: 0.0,
            aim_target: None,
            aim_yaw: 0.0,
            aim_pitch: 0.0,
            aim_init: false,
            aim_w: None,
            aim_w_init: false,
            aim_w_settled: false,
            weapon_target: None,
            is_sub: false,
            shot_at: f32::NEG_INFINITY,
            shot_seq: 0,
            fire_anim_at: f32::NEG_INFINITY,
            reload_anim_at: f32::NEG_INFINITY,
            unpack_w: 0.0,
            last_muzzle_pos: None,
            motion_init: false,
            last_snap_tick: u64::MAX,
            vel: [0.0; 2],
            prev_speed: 0.0,
            accel: 0.0,
            heading: 0.0,
            heading_init: false,
            yaw_rate: 0.0,
            bank: 0.0,
            pitch: 0.0,
            wheel_angle: 0.0,
            spinner_angle: 0.0,
            walk_t: 0.0,
            aim_hull_yaw: 0.0,
            drawn_yaw: 0.0,
            tips: None,
            wake_accum: 0.0,
            air_phase: AirFlightPhase::Airborne,
            alt_factor: 1.0,
            takeoff_elapsed: TAKEOFF_SECS,
            prev_alt_y: None,
            gear_deploy: 0.0,
            gear_rising: false,
            transport_open: 0.0,
            prev_cargo_len: 0,
            transport_hold_until: f32::NEG_INFINITY,
            prev_carried_by: None,
            prev_was_docked: false,
            idle_secs: 0.0,
            drop_settle_t: 1.0,
            drop_from_dy: 0.0,
            carried_override_pos: None,
            carried_override_yaw: None,
            carried_override_pitch: 0.0,
            carried_override_roll: 0.0,
            extra_lift: 0.0,
            ground_pitch: 0.0,
            ground_roll: 0.0,
            ground_dy: 0.0,
            shield_hp: 0,
            hit_dir: [0.0, 1.0, 0.0],
            hit_at: f32::NEG_INFINITY,
            last_inst: None,
            last_inst_frame: 0,
            idle_init: false,
            storage_fill: [1.0; 2],
            idle_level: [0.0; crate::sca::IDLE_GATES],
            idle_clock: [0.0; crate::sca::IDLE_GATES],
            idle_open: [0.0; crate::sca::IDLE_GATES],
            idle_fx_t: [0.0; crate::sca::IDLE_GATES],
            tread_phase: [0.0; 2],
        }
    }
}

impl UnitVis {
    /// Phase 218: the unit became another type in place (an upgrade completed): FA shows a new
    /// unit, so the old type's clip state goes and the new type's idle life starts from rest
    /// (it spins up / opens as after any construction).
    fn reset_clips_for_new_type(&mut self) {
        self.work_t = 0.0;
        self.work_w = 0.0;
        self.door_open = 0.0;
        self.door_hold_until = f32::NEG_INFINITY;
        self.last_build_key = None;
        self.upgrade_w = 0.0;
        self.upgrade_prog = 0.0;
        self.silo_launch_at = None;
        self.silo_seen = 0;
        self.activate_t = 0.0;
        self.unpack_w = 0.0;
        self.idle_init = true;
        self.idle_level = [0.0; crate::sca::IDLE_GATES];
        self.idle_open = [0.0; crate::sca::IDLE_GATES];
    }

    /// Current ground speed (world units/s) derived from the interpolated tick segment.
    fn speed(&self) -> f32 {
        (self.vel[0] * self.vel[0] + self.vel[1] * self.vel[1]).sqrt()
    }
}

/// A unit playing its `AnimationDeath` clip before its wreck appears.
#[derive(Clone, Debug)]
struct Dying {
    id: u32,
    type_id: String,
    inst: GpuUnitInstance,
    start: f32,
    /// Phase 217: the death clip (`None`: the unit stands until FA removes it).
    clip: Option<usize>,
    /// Phase 217: FA's rolled clip rate.
    rate: f32,
    /// Seconds the unit is drawn (the wreck appears after).
    secs: f32,
    /// Phase 217: a ship that sank with its clip (its wreck rests on the bed at once).
    sunk: bool,
}

/// Phase 217: where and how a unit died (FA layer, origin, bones), for
/// [`crate::death_fx::plan`].
#[allow(clippy::too_many_arguments)]
fn death_ctx(
    id: u32,
    st: &UnitVis,
    d: FxUnit,
    a: &UnitRenderAssets,
    scmap: &crate::scmap::ScMap,
    water: Option<f32>,
    on_screen: bool,
    zb: f32,
) -> crate::death_fx::DeathCtx {
    use crate::death_fx::{DeathClass, layer};
    let inst = st.last_inst.filter(|_| on_screen);
    let origin = inst.map(|i| [i.row0[3], i.row1[3], i.row2[3]]).unwrap_or([d.pos[0], d.pos[1] - 0.9 * zb, d.pos[2]]);
    let floor = crate::scene::sample_scmap_height(scmap, origin[0], origin[2]);
    let surface = water.map_or(floor, |wl| floor.max(wl));
    let class = a.fx.death.bp.class;
    let lay = if class == DeathClass::Air && origin[1] - surface > 0.5 {
        layer::AIR
    } else if let Some(wl) = water.filter(|wl| floor < wl - 0.1) {
        if class == DeathClass::Sub {
            layer::SUB
        } else if origin[1] < wl - 0.5 {
            layer::SEABED
        } else {
            layer::WATER
        }
    } else {
        layer::LAND
    };
    let mut bones = Vec::new();
    let mut clip_secs = Vec::new();
    if let Some(rig) = a.rig.as_ref() {
        clip_secs = rig.death.iter().map(|c| c.clip.duration()).collect();
        if let Some(i) = inst {
            bones.reserve(rig.bones.len());
            for (k, b) in rig.bones.iter().enumerate() {
                let p = rig.bone_norm_pos(k, crate::sca::AimPose::default());
                let row = |r: [f32; 4]| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3];
                bones.push((b.name.clone(), [row(i.row0), row(i.row1), row(i.row2)]));
            }
        }
    }
    let pos = if lay == layer::AIR {
        origin
    } else {
        [origin[0], if lay == layer::WATER { surface } else { origin[1] }, origin[2]]
    };
    crate::death_fx::DeathCtx {
        unit_id: id,
        pos,
        yaw: st.heading,
        layer: lay,
        radius: d.radius,
        clip_secs,
        bones,
        scale: 1.0,
    }
}

/// A projectile to draw this frame.
#[derive(Clone, Debug)]
struct ProjDraw {
    key: Option<Arc<str>>,
    pos: [f32; 3],
    dir: [f32; 3],
    scale: f32,
    tint: [f32; 3],
}

/// Minimum on-screen size (px at 1080 lines) of a ground weapon's muzzle flash.
const MUZZLE_FLASH_MIN_PX: f32 = 14.0;
/// Minimum on-screen size (px at 1080 lines) of the mark a ground shell leaves.
const IMPACT_MARK_MIN_PX: f32 = 12.0;

/// Phase 181: camera metrics used for Phase 140 projectile / trail / beam pixel floors.
#[derive(Clone, Copy, Debug)]
struct ViewMetrics {
    eye: [f32; 3],
    fov_tan_over_h: f32,
    viewport_h: f32,
    active: bool,
}

impl Default for ViewMetrics {
    fn default() -> Self {
        Self { eye: [0.0, 120.0, 0.0], fov_tan_over_h: 0.0004, viewport_h: 1080.0, active: false }
    }
}

impl ViewMetrics {
    #[inline]
    fn world_per_px(&self, pos: [f32; 3]) -> f32 {
        if !self.active {
            return 0.08;
        }
        let d = ((pos[0] - self.eye[0]).powi(2) + (pos[1] - self.eye[1]).powi(2) + (pos[2] - self.eye[2]).powi(2))
            .sqrt()
            .max(0.1);
        (2.0 * d * self.fov_tan_over_h).max(0.004)
    }

    #[inline]
    fn px_to_world(&self, pos: [f32; 3], min_px_at_1080: f32) -> f32 {
        crate::readability::px_floor(min_px_at_1080, self.viewport_h) * self.world_per_px(pos)
    }
}

/// One immediate FA `BeamBlueprint` ribbon to draw this frame.
struct BeamDraw {
    a: [f32; 3],
    b: [f32; 3],
    beam: crate::effects::CompiledBeam,
    width_scale: f32,
    min_px: f32,
    fade_end: bool,
    tint: Option<[f32; 3]>,
    /// Phase 181: regression-audit upper bound in world meters (`beam.bp.length` or weapon range).
    max_len_m: f32,
    /// True for builder / construction beams (not weapon / projectile beams).
    is_build: bool,
    /// Phase 208: FA width (`Thickness` × [`crate::vfx::FA_BEAM_WIDTH_PER_THICKNESS`] ×
    /// `width_scale`, pixel floor `min_px`) instead of the Phase 181 width.
    fa_width: bool,
}

/// Phase 208 / 214: the effects a shell of weapon `slot` of `tid` carries (trail, impact): that
/// weapon's own for a [`crate::effects::per_weapon_fx`] unit, else the unit's primary weapon's.
fn shell_weapon_fx<'a>(
    effects: &'a crate::effects::EffectLibrary,
    tid: &str,
    slot: u8,
) -> Option<&'a crate::effects::UnitWeaponFx> {
    (slot != crate::skirmish::NO_BP_SLOT && crate::effects::per_weapon_fx(tid))
        .then(|| effects.weapon_slot_fx(tid, slot))
        .flatten()
        .or_else(|| effects.unit_weapon_fx(tid))
}

/// Phase 214: one weapon effect the unit pass spawned ([`LivingBattlefield::take_fx_audit`]).
#[derive(Debug, Clone, PartialEq)]
pub enum FxAuditRecord {
    /// FA emitters (blueprint paths) at a muzzle or a beam end.
    Emitters(Vec<String>),
    /// The generic (non-FA) muzzle flash.
    GenericFlash,
    /// The generic (non-FA) explosion.
    GenericExplosion,
}

/// Phase 208: one weapon beam drawn this frame ([`LivingBattlefield::audit_weapon_beams`]).
#[derive(Debug, Clone)]
pub struct WeaponBeamRecord {
    /// Drawn full width (m) before the screen-pixel floor.
    pub width_m: f32,
    /// A procedural fallback beam (no FA `BeamBlueprint`).
    pub procedural: bool,
    /// Phase 214: the FA beam texture (empty for a procedural beam).
    pub texture: String,
}

/// Phase 181: one procedural tapered tracer / laser bolt / fallback weapon beam ribbon.
struct RibbonDraw {
    pts: [[f32; 3]; 5],
    count: u8,
    width: f32,
    min_px: f32,
    max_w: f32,
    head_color: [f32; 4],
    tail_color: [f32; 4],
    additive: bool,
    taper_tail: bool,
    /// Upper bound in world meters for regression testing.
    max_len_m: f32,
    is_weapon_beam: bool,
}

/// Phase 181: immediate glow billboard with Phase 140 screen-pixel floor.
type GlowDraw = ([f32; 3], f32, f32, f32, [f32; 4]);

/// Phase 181: per-projectile state tracked across frames for trails & real hit-point impacts.
#[derive(Clone, Copy, Debug)]
struct PrevProj {
    /// Phase 207: the firing army (its nuke look) and whether this is a strategic missile.
    army: crate::skirmish::ArmyId,
    nuke: bool,
    last_pos: [f32; 3],
    last_dir: [f32; 3],
    target_pos: [f32; 3],
    speed_per_tick: f32,
    direct: bool,
    t_frac: f32,
    last_trail_tail: [f32; 3],
    r: f32,
    frame_no: u64,
    /// Phase 259: a falling bomb (bursts with its own weapon's FA impact at FA scale) and the
    /// blueprint slot of the weapon that dropped it.
    bomb: bool,
    slot: u8,
    /// A flak shell aimed at an aircraft: bursts in the air with its own weapon's FA impact.
    air_burst: bool,
    /// Rules 52: a bullet or missile fired at an aircraft; it leaves no burst when it flew on
    /// past (a miss), only when it ended at an enemy aircraft.
    aa: bool,
}

/// Phase 259: a bomb's drawn position and direction at flight fraction `t` (`0..=1`): it falls
/// from `drop_alt` above the ground under the release point (`g0`) onto the ground where it
/// lands (`g1`) on FA's free-fall parabola `y = top - (top - g1) t²` while it keeps the
/// bomber's ground speed, so its nose turns from level to steeply down (`VelocityAlign`).
pub fn bomb_fall_pose(
    start: [f32; 2],
    land: [f32; 2],
    g0: f32,
    g1: f32,
    drop_alt: f32,
    t: f32,
) -> ([f32; 3], [f32; 3]) {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let top = g0 + drop_alt.max(0.0);
    let fall = (top - g1).max(0.0);
    let pos = [start[0] + (land[0] - start[0]) * t, top - fall * t * t, start[1] + (land[1] - start[1]) * t];
    let dir = normalize3([land[0] - start[0], -2.0 * fall * t, land[1] - start[1]]);
    (pos, dir)
}

/// Height above the ground a flak shell bursts at when no aircraft is left at its aim point.
const FLAK_DEFAULT_BURST_ALT: f32 = 18.0;

/// A flak shell's drawn position, direction, burst point and path length: a straight line from
/// the muzzle `sp` up to the burst point `tp` in the air. The sim flies the shell in 2D from
/// `start` (shooter centre) towards `tp`'s ground point and reports `cur` on that line, so the
/// height follows the share of the ground distance covered (`t` when the shot is vertical).
pub fn flak_shell_pose(
    sp: [f32; 3],
    start: [f32; 2],
    tp: [f32; 3],
    cur: [f32; 2],
    t: f32,
) -> ([f32; 3], [f32; 3], [f32; 3], f32) {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let ground = (tp[0] - start[0]).hypot(tp[2] - start[1]);
    let k = if ground > 0.5 { ((cur[0] - start[0]).hypot(cur[1] - start[1]) / ground).clamp(0.0, 1.0) } else { t };
    let seg = sub3(tp, sp);
    let tot = dot3(seg, seg).sqrt().max(0.1);
    (add_scaled(sp, seg, k), normalize3(seg), tp, tot)
}

/// Phase 181: short-lived render-only visual shot for hitscan AA weapons (`t_air`, no sim projectile).
/// Rules 52: only the weapons that are still hitscan in the sim (no projectile speed known)
/// get one; the others fly real projectiles, which the projectile pass draws.
#[derive(Clone, Debug)]
struct VisualShot {
    shooter_type: String,
    army: crate::skirmish::ArmyId,
    start: [f32; 3],
    target: [f32; 3],
    age: f32,
    flight_secs: f32,
    speed_mps: f32,
    is_sam: bool,
    last_smoke_pos: [f32; 3],
}

/// Spawn request emitted by a worker during `update_unit_vis` for a hitscan AA shot.
struct VisualShotSpawn {
    shooter_type: String,
    army: crate::skirmish::ArmyId,
    start: [f32; 3],
    target: [f32; 3],
    speed_mps: f32,
    is_sam: bool,
}

/// Phase 181: read-only geometry audit record for projectile/trail/beam length & persistence tests.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ProjectileBoundRecord {
    pub kind: &'static str,
    pub drawn_len: f32,
    pub max_allowed_len: f32,
}

/// Active builder beam/spark emission record for one frame.
struct BuilderFx {
    src: [f32; 3],
    dst: [f32; 3],
    rgb: [f32; 3],
    faction: crate::effects::Faction,
    /// A factory building (FA picks a separate Aeon beam set for factories).
    factory: bool,
    /// Phase 191: the builder's construction style (content factions draw their own effect).
    style: crate::construction_style::ConstructionStyle,
    /// Builder unit id (decorrelates the procedural effects of several builders).
    id: u32,
}

/// Strategic icon anchor: world position, atlas UV rect, tint, native size `[w, h]` in pixels.
pub(crate) type IconAnchor = ([f32; 3], [f32; 4], [f32; 4], [f32; 2]);
/// Active shield bubble: owner, center, radius, army, rgb.
type ShieldSphere = (u32, [f32; 3], f32, crate::skirmish::ArmyId, [f32; 3]);

#[derive(Default)]
struct LivingFrame {
    /// Phase 214: weapon effects the unit pass spawned since the last
    /// [`LivingBattlefield::take_fx_audit`] (`None` = not recording; the parity harness only).
    fx_audit: Option<Vec<FxAuditRecord>>,
    time: f32,
    last_time: Option<f32>,
    dt: f32,
    tick: u64,
    frame_no: u64,
    primed: bool,
    palette: PaletteSegments,
    vfx: crate::vfx::VfxSystem,
    spark_accum: f32,
    icons: Vec<IconAnchor>,
    fow_digest: Option<u64>,
    icons_uploaded: bool,
    vfx_tex_uploaded: bool,
    units: UnitVisTable,
    dead_poses: U32Map<DeadPose>,
    dying: Vec<Dying>,
    wrecks_seen: U32Map<(f32, u64)>,
    builder_origins: U32Map<Vec<[f32; 3]>>,
    proj_kind: U32Map<Option<Arc<str>>>,
    proj_shooter: U32Map<String>,
    /// Phase 181: remembered shooter muzzle pos per freshly fired projectile so direct shots
    /// visually emerge right from the gun barrel tip.
    proj_muzzle: U32Map<[f32; 3]>,
    /// World height a flak shell aimed at an aircraft bursts at (the sim flies it in 2D).
    proj_air_y: U32Map<f32>,
    prev_proj: U32Map<PrevProj>,
    /// Phase 159: live enemy projectiles outside the viewer's vision this frame (not drawn; no
    /// impact burst when they vanish there).
    proj_hidden: U32Map<()>,
    /// Phase 181: short-lived render-only visual AA shots (hitscan AA in sim).
    visual_shots: Vec<VisualShot>,
    proj_draw: Vec<ProjDraw>,
    shields: Vec<GpuUnitInstance>,
    /// Phase 220: FA shield bubbles, impact sections and phase shells ([`crate::shield_fx`]).
    shield_fx: crate::shield_fx::FrameState,
    /// Immediate (this frame only) glow billboards `(pos, base_size, min_px, max_size, rgba)`.
    glows: Vec<GlowDraw>,
    /// Immediate procedural tapered ribbons (tracers, laser bolts, fallback beams).
    streaks: Vec<RibbonDraw>,
    /// Immediate FA `BeamBlueprint` ribbons drawn through `vfx_pipeline`.
    beams: Vec<BeamDraw>,
    /// Immediate FA `TrailEmitterBlueprint` projectile ribbons (straight or curved along arcs).
    trails: Vec<TrailDraw>,
    /// Phase 162: this frame's adjacency cable glow (`adjacency_view::LinkDraw`), built with the
    /// overlays and drawn additive after the other VFX.
    link_fx: (Vec<crate::vfx::VfxVertex>, Vec<u32>),
    /// Phase 159: FA's Aeon build pools by build site (they shrink after the job ends).
    pools: crate::aeon_pool::PoolTracker,
    /// Phase 202: FA's build-effect thread clock per build site (sliders run on time).
    build_clock: crate::build_looks::SiteClock,
    /// Phase 202: this frame's Aeon / Seraphim ghost look per build site (slider offset in
    /// world units, mesh scale), from `begin_frame` for `append_frame_instances`.
    build_sites: BTreeMap<(i64, i64, String), GhostLook>,
    /// Phase 207: strategic nukes / commander death nukes / interceptions playing their stages.
    nukes: Vec<crate::nuke_fx::NukeSequence>,
    /// Phase 207: camera shakes of those nukes not yet taken by the live view.
    nuke_shakes: Vec<crate::nuke_fx::Shake>,
    /// Phase 217: deaths playing FA's death threads.
    deaths: Vec<crate::death_fx::DeathRun>,
}

/// Phase 202: where FA's slider and build shader put a construction ghost this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GhostLook {
    dy: f32,
    scale: f32,
}

/// Phase 181: an FA `TrailEmitterBlueprint` multi-station ribbon (`pts[0]` = head .. `pts[count-1]` = tail).
struct TrailDraw {
    pts: [[f32; 3]; 5],
    count: u8,
    trail: Arc<crate::effects::CompiledTrail>,
    min_px: f32,
    max_w: f32,
    max_len_m: f32,
}

/// Everything needed to sample one unit's bone palette off the render thread.
#[derive(Debug, Clone)]
struct PoseJob {
    asset_idx: usize,
    mode: crate::sca::AnimMode,
    prev_mode: crate::sca::AnimMode,
    blending: bool,
    w: f32,
    t: f32,
    phase: f32,
    /// Phase 151: walk clip time (clip seconds, speed-driven).
    walk_t: f32,
    work_w: f32,
    work_t: f32,
    door_w: f32,
    upgrade_w: f32,
    upgrade_prog: f32,
    activate_t: f32,
    activate_on: bool,
    water_w: f32,
    gear_deploy: f32,
    gear_rising: bool,
    gear_clip_on: bool,
    transport_open_w: f32,
    unpack_w: f32,
    fire_elapsed: f32,
    reload_elapsed: f32,
    /// Phase 179: seconds into the held idle open clip (`0`: closed).
    hold_open_t: f32,
    proc_pose: crate::sca::ProceduralPose,
}

/// Matrices [`compute_pose_palette_into`] writes for `j` (one per rig bone, 0 without a rig).
fn pose_palette_len(assets: &[UnitRenderAssets], j: &PoseJob) -> usize {
    assets.get(j.asset_idx).and_then(|a| a.rig.as_ref()).map_or(0, |r| r.bones.len())
}

/// Samples `j`'s blended clip pose + procedural layers into `out`
/// (`out.len() == pose_palette_len(assets, j)`).
fn compute_pose_palette_into(assets: &[UnitRenderAssets], j: &PoseJob, out: &mut [[[f32; 4]; 4]]) {
    let Some(asset) = assets.get(j.asset_idx) else {
        return;
    };
    let Some(rig) = asset.rig.as_ref() else {
        return;
    };
    POSE_SCRATCH.with(|sc| match sc.try_borrow_mut() {
        Ok(mut sc) => sample_job_pose(rig, j, out, &mut sc),
        Err(_) => sample_job_pose(rig, j, out, &mut PoseScratch::default()),
    });
    // Phase 139: no clip lifts a land unit / structure off the ground.
    if let Some(g) = &asset.ground {
        g.apply(out);
    }
}

/// Phase 74: reused per-thread pose buffers of [`compute_pose_palette_into`].
#[derive(Default)]
struct PoseScratch {
    pose: Vec<crate::sca::ScaBonePose>,
    layer: Vec<crate::sca::ScaBonePose>,
    tmp: Vec<crate::sca::ScaBonePose>,
    sampled: Vec<crate::sca::ScaBonePose>,
}

impl PoseScratch {
    /// `pose = blend(pose, sample(clip, t), w)` (the layering step of every overlay clip).
    fn layer(&mut self, rig: &crate::sca::UnitRig, clip: &crate::sca::AnimClip, t: f32, looping: bool, w: f32) {
        rig.sample_pose_into(Some(clip), t, looping, &mut self.layer, &mut self.sampled);
        crate::sca::blend_poses_into(&self.pose, &self.layer, w, &mut self.tmp);
        std::mem::swap(&mut self.pose, &mut self.tmp);
    }
}

thread_local! {
    static POSE_SCRATCH: std::cell::RefCell<PoseScratch> = std::cell::RefCell::new(PoseScratch::default());
}

fn sample_job_pose(rig: &crate::sca::UnitRig, j: &PoseJob, out: &mut [[[f32; 4]; 4]], sc: &mut PoseScratch) {
    let clip_t = |mode: crate::sca::AnimMode| {
        if mode == crate::sca::AnimMode::Walk {
            rig.walk_clip_time(j.walk_t, j.phase)
        } else {
            rig.clip_time(mode, j.t, j.phase)
        }
    };
    rig.sample_pose_into(rig.clip_for(j.mode), clip_t(j.mode), true, &mut sc.pose, &mut sc.sampled);
    if j.blending {
        rig.sample_pose_into(rig.clip_for(j.prev_mode), clip_t(j.prev_mode), true, &mut sc.layer, &mut sc.sampled);
        crate::sca::blend_poses_into(&sc.layer, &sc.pose, j.w, &mut sc.tmp);
        std::mem::swap(&mut sc.pose, &mut sc.tmp);
    }
    if j.water_w > 1e-3
        && let Some(clip) = &rig.water
    {
        sc.layer(rig, clip, j.water_w * clip.duration(), false, j.water_w);
    }
    if j.activate_on
        && let Some(clip) = &rig.activate
    {
        sc.layer(rig, clip, j.activate_t, true, 1.0);
    }
    if j.hold_open_t > 1e-4
        && let Some(clip) = &rig.hold_open
    {
        sc.layer(rig, clip, j.hold_open_t.min(clip.duration()), false, 1.0);
    }
    if j.work_w > 1e-3
        && let Some((clip, looping)) = &rig.work
    {
        sc.layer(rig, clip, j.work_t, *looping, j.work_w);
    }
    if j.door_w > 1e-3
        && let Some(clip) = &rig.door
    {
        sc.layer(rig, clip, j.door_w * clip.duration(), false, j.door_w.clamp(0.0, 1.0));
    }
    if j.upgrade_w > 1e-3
        && let Some(clip) = &rig.upgrade
    {
        sc.layer(rig, clip, j.upgrade_prog.clamp(0.0, 1.0) * clip.duration(), false, j.upgrade_w);
    }
    if j.gear_clip_on {
        // Phase 218: FA plays `AnimationLand` going down and `AnimationTakeOff` going up
        // (URA0104 / URA0107 / URA0401 `OnMotionVertEventChange`).
        let land = rig.land.as_ref().map(|(c, rev)| (c, *rev));
        match crate::clip_moments::gear_clip(j.gear_deploy, j.gear_rising, land.map(|l| l.1), rig.takeoff.is_some()) {
            Some(crate::clip_moments::GearClip::Land(frac)) => {
                if let Some((clip, _)) = land {
                    sc.layer(rig, clip, frac * clip.duration(), false, 1.0);
                }
            }
            Some(crate::clip_moments::GearClip::TakeOff(frac)) => {
                if let Some(clip) = &rig.takeoff {
                    sc.layer(rig, clip, frac * clip.duration(), false, 1.0);
                }
            }
            None => {}
        }
    }
    if j.transport_open_w > 1e-3
        && let Some(clip) = &rig.transport_open
    {
        sc.layer(rig, clip, j.transport_open_w * clip.duration(), false, j.transport_open_w.clamp(0.0, 1.0));
    }
    if j.unpack_w > 1e-3
        && let Some((clip, _)) = &rig.weapon_unpack
    {
        // Phase 218: the clip time is the unpack progress; FA's unpack animator is not faded,
        // so the layer is at full weight past its first few frames.
        sc.layer(rig, clip, j.unpack_w * clip.duration(), false, (j.unpack_w * 8.0).min(1.0));
    }
    if j.reload_elapsed >= 0.0
        && let Some(clip) = &rig.reload
    {
        let dur = clip.duration().max(1e-3);
        if j.reload_elapsed < dur {
            let env = (1.0 - (j.reload_elapsed / dur).powi(4)).clamp(0.0, 1.0);
            sc.layer(rig, clip, j.reload_elapsed, false, env);
        }
    }
    if j.fire_elapsed >= 0.0
        && let Some(fire) = &rig.fire
    {
        let play = fire.play_secs().max(1e-3);
        if j.fire_elapsed < play {
            let env = (1.0 - (j.fire_elapsed / play).powi(3)).clamp(0.0, 1.0);
            sc.layer(rig, &fire.clip, j.fire_elapsed * fire.rate, false, env);
        }
    }
    rig.palette_from_pose_ex_into(&sc.pose, j.proc_pose, out);
}

thread_local! {
    /// Phase 178: cached scratch for [`PalPiece::write`] (one unit's palette at a time).
    static PAL_SCRATCH: std::cell::RefCell<Vec<[[f32; 4]; 4]>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Fill value of the scratch palette, so a matrix the posing skips never carries over from an
/// earlier unit.
const PAL_ZERO: [[f32; 4]; 4] = [[0.0; 4]; 4];

/// One run of the frame's bone palette: ready matrices, or (Phase 74) pose jobs whose palettes
/// are sampled at upload time straight into the GPU staging buffer.
enum PaletteSeg {
    Mats(Vec<[[f32; 4]; 4]>),
    Poses { jobs: Vec<PoseJob>, len: usize },
}

impl PaletteSeg {
    fn len(&self) -> usize {
        match self {
            Self::Mats(m) => m.len(),
            Self::Poses { len, .. } => *len,
        }
    }

    /// Splits the segment over `dst` (`dst.len() == self.len()`) into work pieces of at most
    /// `POSE_PIECE` pose jobs (balanced across the pool whatever the list sizes).
    fn pieces<'s, 'd>(
        &'s self,
        assets: &[UnitRenderAssets],
        dst: &'d mut [[[f32; 4]; 4]],
        out: &mut Vec<PalPiece<'s, 'd>>,
    ) {
        match self {
            Self::Mats(m) => out.push(PalPiece::Mats(m, dst)),
            Self::Poses { jobs, .. } => {
                let mut rest = dst;
                for js in jobs.chunks(POSE_PIECE) {
                    let n: usize = js.iter().map(|j| pose_palette_len(assets, j)).sum();
                    let (d, tail) = std::mem::take(&mut rest).split_at_mut(n);
                    out.push(PalPiece::Poses(js, d));
                    rest = tail;
                }
            }
        }
    }
}

/// Pose jobs per parallel palette work piece.
const POSE_PIECE: usize = 32;

/// One parallel work piece of [`PaletteSegments::write`]: source and destination.
enum PalPiece<'s, 'd> {
    Mats(&'s [[[f32; 4]; 4]], &'d mut [[[f32; 4]; 4]]),
    Poses(&'s [PoseJob], &'d mut [[[f32; 4]; 4]]),
}

impl PalPiece<'_, '_> {
    /// Writes every destination matrix exactly once.
    fn write(&mut self, assets: &[UnitRenderAssets]) {
        match self {
            Self::Mats(m, d) => d.copy_from_slice(m),
            Self::Poses(jobs, d) => {
                // Phase 178: `d` is the GPU staging view (`write_buffer_with`). Posing reads the
                // matrices it writes (parent bones, the ground fix), and on DX12 / UMA that
                // memory is write-combined, so every read is uncached (~50 ms per frame on an
                // Adreno X1-85). Pose into a cached per-thread scratch and copy each palette out
                // with one sequential write.
                PAL_SCRATCH.with(|sc| {
                    let mut owned = Vec::new();
                    let mut guard = sc.try_borrow_mut().ok();
                    let scratch: &mut Vec<[[f32; 4]; 4]> = match guard.as_deref_mut() {
                        Some(v) => v,
                        None => &mut owned,
                    };
                    let mut rest: &mut [[[f32; 4]; 4]] = d;
                    for j in jobs.iter() {
                        let n = pose_palette_len(assets, j);
                        let (o, tail) = std::mem::take(&mut rest).split_at_mut(n);
                        scratch.clear();
                        scratch.resize(n, PAL_ZERO);
                        compute_pose_palette_into(assets, j, scratch);
                        o.copy_from_slice(scratch);
                        rest = tail;
                    }
                });
            }
        }
    }
}

/// The frame's bone palette as contiguous segments (one per pose list of the parallel unit
/// pass, plus the ready matrices of death clips); written into the upload buffer segment by
/// segment in parallel.
#[derive(Default)]
struct PaletteSegments {
    segs: Vec<PaletteSeg>,
    len: usize,
    /// The last segment is `Mats` and accepts [`Self::push`] appends.
    open: bool,
}

impl PaletteSegments {
    fn clear(&mut self) {
        self.segs.clear();
        self.len = 0;
        self.open = false;
    }

    fn len(&self) -> usize {
        self.len
    }

    /// Appends `mats`; returns their base index.
    fn push(&mut self, mats: &[[[f32; 4]; 4]]) -> usize {
        let base = self.len;
        if !self.open {
            self.segs.push(PaletteSeg::Mats(Vec::new()));
            self.open = true;
        }
        if let Some(PaletteSeg::Mats(m)) = self.segs.last_mut() {
            m.extend_from_slice(mats);
        }
        self.len += mats.len();
        base
    }

    /// Appends a deferred run of `len` matrices sampled from `jobs` at upload time.
    fn append_poses(&mut self, jobs: Vec<PoseJob>, len: usize) {
        if len == 0 {
            return;
        }
        self.len += len;
        self.segs.push(PaletteSeg::Poses { jobs, len });
        self.open = false;
    }

    /// Writes the whole palette into `dst` (`dst.len() == self.len()`), segments in parallel.
    fn write(&self, assets: &[UnitRenderAssets], dst: &mut [[[f32; 4]; 4]], pool: &crate::jobs::WorkerPool) {
        let mut rest = dst;
        let mut pieces = Vec::with_capacity(self.segs.len() * 2);
        for seg in &self.segs {
            let (d, tail) = std::mem::take(&mut rest).split_at_mut(seg.len());
            seg.pieces(assets, d, &mut pieces);
            rest = tail;
        }
        let pieces: Vec<std::sync::Mutex<PalPiece<'_, '_>>> = pieces.into_iter().map(std::sync::Mutex::new).collect();
        pool.scoped_for_each(pieces.len(), &|k| {
            pieces[k].lock().unwrap_or_else(|e| e.into_inner()).write(assets);
        });
    }
}

/// Read-only inputs of the per-unit pass of [`LivingBattlefield::begin_frame`] (shared by the
/// worker threads).
struct UnitPassCtx<'a> {
    /// Camera metrics for the pixel floor of muzzle flashes.
    vm: ViewMetrics,
    world: &'a crate::skirmish::Skirmish,
    scmap: &'a ScMap,
    interp: &'a crate::interp::RenderInterp,
    assets: &'a [UnitRenderAssets],
    effects: &'a crate::effects::EffectLibrary,
    asset_index: &'a HashMap<String, usize>,
    viewer: Option<crate::skirmish::ArmyId>,
    primed: bool,
    t: f32,
    dt: f32,
    tick: u64,
    frame_no: u64,
    zb: f32,
    water: Option<f32>,
    army_rgbs: [[f32; 3]; 8],
    air_factories: &'a [(u32, crate::skirmish::ArmyId, f32, f32, f32)],
    boarding_transports: &'a U32Map<f32>,
    shields: &'a [ShieldSphere],
    ribbon_wakes: bool,
}

impl<'a> UnitPassCtx<'a> {
    fn asset(&self, type_id: &str) -> Option<&'a UnitRenderAssets> {
        self.asset_index.get(type_id).and_then(|&i| self.assets.get(i))
    }

    fn ground(&self, x: i64, z: i64, lift: f32) -> [f32; 3] {
        let scale = crate::sim::SCALE as f32;
        self.ground_xz(x as f32 / scale, z as f32 / scale, lift)
    }

    fn ground_xz(&self, wx: f32, wz: f32, lift: f32) -> [f32; 3] {
        [wx, crate::play::sample_terrain_y(self.scmap, wx, wz) + lift, wz]
    }

    fn visible(&self, u: &crate::skirmish::Unit) -> bool {
        use crate::skirmish::IntelVisibility;
        let world = self.world;
        match self.viewer {
            Some(a) => {
                if let Some(cid) = u.carried_by
                    && let Some(carrier) = world.unit(cid)
                {
                    world.intel_visibility(a, carrier) == IntelVisibility::Visible
                } else {
                    world.intel_visibility(a, u) == IntelVisibility::Visible
                }
            }
            None => true,
        }
    }

    fn covering_shield(&self, target: [f32; 3], shooter_army: crate::skirmish::ArmyId) -> bool {
        self.shields.iter().any(|s| {
            let dx = target[0] - s.1[0];
            let dz = target[2] - s.1[2];
            !self.world.are_allies(s.3, shooter_army) && dx * dx + dz * dz <= s.2 * s.2
        })
    }

    fn army_rgb(&self, army: crate::skirmish::ArmyId) -> [f32; 3] {
        self.army_rgbs.get(usize::from(army)).copied().unwrap_or_else(|| crate::play::army_rgb(self.world, army))
    }
}

/// A particle spawn recorded by a worker and replayed on the frame's [`crate::vfx::VfxSystem`].
enum VfxOp<'a> {
    Emitters(&'a [crate::effects::CompiledEmitter], [f32; 3], [f32; 3], f32),
    MuzzleFlash([f32; 3], [f32; 3], f32),
    /// The pixel-floor flash that rides along FA's own muzzle emitters (not FA's look, so the
    /// weapon-fire parity audit does not count it as a generic flash).
    FlashFloor([f32; 3], [f32; 3], f32),
    Explosion([f32; 3], f32),
    Contrail([f32; 3], f32),
    Wake([f32; 3], [f32; 3], f32),
    /// Phase 209: rising bubbles at a point (the surface over a moving seabed walker).
    Bubbles([f32; 3]),
    /// Phase 179: a structure's attached idle emitter `(emitter, pos, scale, max particle size)`.
    IdleEmitter(&'a crate::effects::CompiledEmitter, [f32; 3], f32, f32),
    /// Phase 179: a procedural idle particle `(kind, pos, rgb, scale)`.
    IdleProc(crate::structure_idle::ProcKind, [f32; 3], [f32; 3], f32),
}

impl VfxOp<'_> {
    fn apply(self, vfx: &mut crate::vfx::VfxSystem) {
        match self {
            VfxOp::Emitters(fx, p, d, s) => vfx.spawn_emitters(fx, p, d, s, None, crate::vfx::FxClass::Weapon),
            VfxOp::MuzzleFlash(p, d, s) | VfxOp::FlashFloor(p, d, s) => vfx.spawn_muzzle_flash(p, d, s),
            VfxOp::Explosion(p, s) => vfx.spawn_explosion(p, s),
            VfxOp::Contrail(p, s) => vfx.spawn_contrail(p, s),
            VfxOp::Wake(p, v, s) => vfx.spawn_wake(p, v, s),
            VfxOp::Bubbles(p) => vfx.spawn_bubbles(p),
            VfxOp::IdleEmitter(em, p, s, max) => vfx.spawn_emitter_capped(
                em,
                p,
                [0.0, 1.0, 0.0],
                s,
                None,
                crate::vfx::FxClass::Ambient,
                IDLE_EMIT_CAP,
                max,
            ),
            VfxOp::IdleProc(k, p, c, s) => vfx.spawn_idle_proc(k, p, c, s),
        }
    }
}

/// Side effects of one chunk of the per-unit pass, in unit order.
#[derive(Default)]
struct UnitPassOut<'a> {
    vfx: Vec<VfxOp<'a>>,
    beams: Vec<BeamDraw>,
    ribbons: Vec<RibbonDraw>,
    glows: Vec<GlowDraw>,
    aa_shots: Vec<VisualShotSpawn>,
    shots: Vec<([f32; 3], [f32; 3])>,
    builders: Vec<BuilderFx>,
    origins: Vec<(u32, Vec<[f32; 3]>)>,
    vanished: Vec<(u32, FxUnit)>,
    door_pokes: Vec<u32>,
}

/// Units per parallel chunk of the per-unit render passes (below this: one inline chunk).
const UNIT_CHUNK_MIN: usize = 128;

/// Phase 74: how long idle render-pool workers poll for the next dispatch before sleeping.
const RENDER_POOL_SPIN_US: u64 = 300;

/// Smallest projectile / wreck chunk of the parallel passes.
const PROJ_CHUNK_MIN: usize = 256;

/// Phase 74: runs `body(out, index, item)` over `items` in parallel contiguous chunks on
/// `pool`; returns one output per chunk, in item order.
pub(crate) fn par_chunks<T, R, F>(pool: &crate::jobs::WorkerPool, items: &[T], min_chunk: usize, body: F) -> Vec<R>
where
    T: Sync,
    R: Default + Send,
    F: Fn(&mut R, usize, &T) + Sync,
{
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }
    let chunk = (n / (pool.threads() * 3).max(1)).max(min_chunk.max(1));
    let work: Vec<std::sync::Mutex<R>> = (0..n.div_ceil(chunk)).map(|_| std::sync::Mutex::new(R::default())).collect();
    pool.scoped_for_each(work.len(), &|ci| {
        let mut out = work[ci].lock().unwrap_or_else(|e| e.into_inner());
        let start = ci * chunk;
        for (k, item) in items[start..(start + chunk).min(n)].iter().enumerate() {
            body(&mut out, start + k, item);
        }
    });
    work.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

/// Runs `body(out, index, unit, state, ext)` for every live unit, in parallel contiguous
/// chunks on `pool`; `units[i]` owns `vis[i]` and `ext[i]`. Returns `(first index, count,
/// output)` per chunk, in unit order.
fn par_unit_chunks<'u, R, E, F>(
    pool: &crate::jobs::WorkerPool,
    units: &[&'u crate::skirmish::Unit],
    vis: &mut [Box<UnitVis>],
    ext: &mut [E],
    body: F,
) -> Vec<(usize, usize, R)>
where
    R: Default + Send,
    E: Send,
    F: Fn(&mut R, usize, &'u crate::skirmish::Unit, &mut UnitVis, &mut E) + Sync,
{
    debug_assert_eq!(units.len(), vis.len());
    debug_assert_eq!(units.len(), ext.len());
    let n = units.len().min(vis.len()).min(ext.len());
    let chunk = (n / (pool.threads() * 3).max(1)).max(UNIT_CHUNK_MIN);
    type Work<'a, R, E> = std::sync::Mutex<(usize, &'a mut [Box<UnitVis>], &'a mut [E], R)>;
    let work: Vec<Work<'_, R, E>> = vis[..n]
        .chunks_mut(chunk)
        .zip(ext[..n].chunks_mut(chunk))
        .enumerate()
        .map(|(ci, (v, e))| std::sync::Mutex::new((ci * chunk, v, e, R::default())))
        .collect();
    pool.scoped_for_each(work.len(), &|ci| {
        let mut g = work[ci].lock().unwrap_or_else(|e| e.into_inner());
        let (start, ref mut v, ref mut e, ref mut out) = *g;
        for (k, (st, x)) in v.iter_mut().zip(e.iter_mut()).enumerate() {
            body(out, start + k, units[start + k], st, x);
        }
    });
    work.into_iter()
        .map(|m| {
            let (start, v, _, out) = m.into_inner().unwrap_or_else(|e| e.into_inner());
            (start, v.len(), out)
        })
        .collect()
}

/// Phase 61 per-unit motion / flight / weapon / work animation state update (one unit of
/// [`LivingBattlefield::begin_frame`]); side effects go to `out`.
fn update_unit_vis<'a>(
    ctx: &UnitPassCtx<'a>,
    idx: usize,
    u: &crate::skirmish::Unit,
    st: &mut UnitVis,
    is_new_unit: bool,
    out: &mut UnitPassOut<'a>,
) {
    use crate::flowfield::NavDomain;
    use crate::skirmish::Role;
    let UnitPassCtx {
        world,
        scmap,
        interp,
        primed,
        t,
        dt,
        tick,
        frame_no,
        zb,
        water,
        air_factories,
        boarding_transports,
        ..
    } = *ctx;
    let effects: &'a crate::effects::EffectLibrary = ctx.effects;
    let scale = crate::sim::SCALE as f32;
    let ground = |x: i64, z: i64, lift: f32| ctx.ground(x, z, lift);
    let visible = |u: &crate::skirmish::Unit| ctx.visible(u);
    let covering_shield = |target: [f32; 3], army: crate::skirmish::ArmyId| ctx.covering_shield(target, army);
    let army_rgb_fast = |army: crate::skirmish::ArmyId| ctx.army_rgb(army);
    let vis = visible(u);
    let uvis = interp.unit_visual_aligned(idx, u);
    let radius = (u.radius as f32 / scale).max(0.6);
    let render_scale = if u.role.is_structure() { zb.powf(0.45) } else { zb * 1.15 };
    let xy = uvis.xz;
    let terrain_y = crate::play::sample_terrain_y(scmap, xy[0], xy[1]);
    st.seen = frame_no;
    st.carried_override_pos = None;
    st.carried_override_yaw = None;
    st.carried_override_pitch = 0.0;
    st.carried_override_roll = 0.0;
    st.extra_lift = 0.0;
    let asset = st.asset_idx.and_then(|i| ctx.assets.get(i));
    let fx = match asset {
        Some(a) => &a.fx,
        None => default_fx(),
    };
    let rig = asset.and_then(|a| a.rig.as_ref());

    // 1. Motion state from `RenderInterp`: tick-to-tick velocity, interpolated heading, yaw rate.
    if !st.motion_init {
        st.motion_init = true;
        st.prev_cargo_len = u.cargo.len();
        st.prev_carried_by = u.carried_by;
        st.prev_was_docked =
            u.carried_by.is_some() && matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Dock(_)));
        // Detect fresh aircraft spawning out of an allied factory -> smooth takeoff!
        if is_new_unit
            && primed
            && u.domain == NavDomain::Air
            && u.carried_by.is_none()
            && let Some(&(fid, _, _, _, _)) = air_factories
                .iter()
                .find(|&&(_, a, fx_x, fx_z, fr)| a == u.army && (xy[0] - fx_x).hypot(xy[1] - fx_z) <= fr + 14.0)
        {
            st.air_phase = AirFlightPhase::Takeoff;
            st.alt_factor = 0.05;
            st.takeoff_elapsed = 0.0;
            st.gear_deploy = 1.0;
            out.door_pokes.push(fid);
        }
    }
    if uvis.snapped && st.last_snap_tick != tick {
        st.last_snap_tick = tick;
        st.tips = None;
        st.prev_alt_y = None;
    }
    st.vel = uvis.vel_xz;
    let speed = st.speed();
    let raw_accel = if dt > 1e-4 && !uvis.snapped { (speed - st.prev_speed) / dt } else { 0.0 };
    st.accel += (raw_accel.clamp(-25.0, 25.0) - st.accel) * (1.0 - (-dt * 5.0).exp());
    st.prev_speed = speed;

    // Detect undocking / transport unload transitions.
    let docked_now = u.carried_by.is_some() && matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Dock(_)));
    if st.prev_carried_by.is_some() && u.carried_by.is_none() {
        if st.prev_was_docked && u.domain == NavDomain::Air {
            // Undocked from air staging platform: climb out smoothly!
            st.air_phase = AirFlightPhase::Takeoff;
            st.alt_factor = 0.05;
            st.takeoff_elapsed = 0.0;
            st.gear_deploy = 1.0;
        } else if u.domain != NavDomain::Air {
            // Dropped from air transport: smoothly settle down from transport belly.
            st.drop_settle_t = 0.0;
            st.drop_from_dy = 2.4 * zb.sqrt();
        }
    }
    if st.drop_settle_t < 1.0 {
        st.drop_settle_t = (st.drop_settle_t + dt / 0.42).min(1.0);
    }
    st.prev_carried_by = u.carried_by;
    st.prev_was_docked = docked_now;

    // Interpolated hull / flight heading and angular rate from the sim (shortest-arc, no order snapping).
    st.heading = uvis.heading;
    st.heading_init = uvis.has_heading;
    st.yaw_rate = uvis.yaw_rate;

    // 2. Aircraft flight model (bank, climb/accel pitch, takeoff/landing, landing gear, transport load/unload).
    if u.domain == NavDomain::Air {
        let base_alt = uvis.altitude.max(0.0);
        // Transport load/unload detection.
        let mut transport_loading = false;
        let mut transport_unloading = false;
        if fx.is_transport {
            if u.cargo.len() != st.prev_cargo_len {
                st.transport_hold_until = t + 1.5;
            }
            st.prev_cargo_len = u.cargo.len();
            if boarding_transports.get(&u.id).is_some_and(|&d| d < 22.0) {
                transport_loading = true;
            }
            match u.orders.front() {
                Some(crate::skirmish::UnitOrder::Unload { x, y }) => {
                    let d = (xy[0] - *x as f32 / scale).hypot(xy[1] - *y as f32 / scale);
                    if d < 24.0 {
                        transport_unloading = true;
                    }
                }
                Some(crate::skirmish::UnitOrder::Ferry { from, to }) => {
                    if u.cargo.is_empty() {
                        let d = (xy[0] - from.0 as f32 / scale).hypot(xy[1] - from.1 as f32 / scale);
                        if d < 18.0 {
                            transport_loading = true;
                        }
                    } else {
                        let d = (xy[0] - to.0 as f32 / scale).hypot(xy[1] - to.1 as f32 / scale);
                        if d < 24.0 {
                            transport_unloading = true;
                        }
                    }
                }
                _ => {}
            }
            if t < st.transport_hold_until {
                transport_unloading = true;
            }
        }

        // Determine target altitude factor & flight phase.
        let mut target_alt_factor = 1.0f32;
        if docked_now {
            st.air_phase = AirFlightPhase::DockedOnPad;
            target_alt_factor = 0.0;
            st.alt_factor = 0.0;
        } else if let Some(crate::skirmish::UnitOrder::Dock(sid)) = u.orders.front()
            && let Some(pad) = world.unit(*sid)
        {
            let pad_xz = interp.unit_visual(pad).xz;
            let d = (xy[0] - pad_xz[0]).hypot(xy[1] - pad_xz[1]);
            let pad_r = (pad.radius as f32 / scale).max(2.0);
            if d < 28.0 {
                st.air_phase = AirFlightPhase::ApproachStaging;
                target_alt_factor = approach_descent_factor(d, pad_r, 28.0);
            } else {
                st.air_phase = AirFlightPhase::Airborne;
            }
        } else if transport_unloading {
            st.air_phase = AirFlightPhase::TransportUnload;
            target_alt_factor = 0.22;
        } else if transport_loading {
            st.air_phase = AirFlightPhase::TransportLoad;
            target_alt_factor = 0.26;
        } else if st.air_phase == AirFlightPhase::Takeoff {
            st.takeoff_elapsed += dt;
            target_alt_factor = takeoff_climb_factor(st.takeoff_elapsed, TAKEOFF_SECS);
            st.alt_factor = target_alt_factor;
            if st.takeoff_elapsed >= TAKEOFF_SECS {
                st.air_phase = AirFlightPhase::Airborne;
            }
        } else {
            // Stationary idle VTOL/gunship/transport touches down gently after 2.5s of idle.
            if !fx.winged && u.orders.is_empty() && speed < 0.15 && u.last_shot.is_none_or(|(_, st_t)| st_t + 30 < tick)
            {
                st.idle_secs += dt;
            } else {
                st.idle_secs = 0.0;
            }
            if st.idle_secs > 2.5 && primed {
                st.air_phase = AirFlightPhase::IdleLanded;
                target_alt_factor = 0.04;
            } else {
                st.air_phase = AirFlightPhase::Airborne;
                target_alt_factor = 1.0;
            }
        }

        if st.air_phase != AirFlightPhase::Takeoff && st.air_phase != AirFlightPhase::DockedOnPad {
            st.alt_factor =
                if primed { approach(st.alt_factor, target_alt_factor, dt * 0.75) } else { target_alt_factor };
        }

        // Landing gear deployment & transport bay doors.
        let want_gear = matches!(
            st.air_phase,
            AirFlightPhase::DockedOnPad
                | AirFlightPhase::ApproachStaging
                | AirFlightPhase::TransportLoad
                | AirFlightPhase::TransportUnload
                | AirFlightPhase::IdleLanded
        ) || st.alt_factor < 0.55;
        let target_gear = if want_gear { 1.0 } else { 0.0 };
        if (target_gear - st.gear_deploy).abs() > 1e-4 {
            st.gear_rising = target_gear < st.gear_deploy;
        }
        st.gear_deploy = if primed { approach(st.gear_deploy, target_gear, dt / 0.85) } else { target_gear };
        if fx.is_transport {
            let want_open = transport_loading || transport_unloading || !u.cargo.is_empty();
            let target_open = if want_open { 1.0 } else { 0.0 };
            st.transport_open = if primed { approach(st.transport_open, target_open, dt / 0.75) } else { target_open };
        }

        // Observed vertical speed -> climb/dive pitch + turn bank.
        let cur_alt_y = terrain_y + base_alt * st.alt_factor;
        let vy = match st.prev_alt_y {
            Some(py) if dt > 1e-4 => (cur_alt_y - py) / dt,
            _ => 0.0,
        };
        st.prev_alt_y = Some(cur_alt_y);

        if docked_now || st.air_phase == AirFlightPhase::IdleLanded {
            let k = if primed { 1.0 - (-dt * 7.0).exp() } else { 1.0 };
            st.bank = crate::interp::lerp_angle(st.bank, 0.0, k);
            st.pitch = crate::interp::lerp_angle(st.pitch, 0.0, k);
        } else {
            if u.motion.bank_factor_milli > 0 || uvis.bank.abs() > 1e-4 {
                st.bank = uvis.bank;
            } else {
                let target_bank = bank_for_turn(st.yaw_rate, fx.bank_factor, if fx.winged { 0.85 } else { 0.38 });
                let k = if primed { 1.0 - (-dt * 5.5).exp() } else { 1.0 };
                st.bank = crate::interp::lerp_angle(st.bank, target_bank, k);
            }
            let mut target_pitch = air_pitch_for_motion(vy, speed, st.accel, st.bank, fx.winged);
            if st.air_phase == AirFlightPhase::Takeoff && st.alt_factor < 0.85 {
                target_pitch = target_pitch.max(if fx.winged { 0.28 } else { 0.14 });
            } else if matches!(st.air_phase, AirFlightPhase::ApproachStaging | AirFlightPhase::TransportUnload) {
                target_pitch = (target_pitch + 0.10).clamp(-0.25, 0.28);
            }
            let kp = if primed { 1.0 - (-dt * 6.0).exp() } else { 1.0 };
            st.pitch = crate::interp::lerp_angle(st.pitch, target_pitch, kp);
        }
    } else if u.domain == NavDomain::Naval {
        let ph = unit_anim_phase(u.id) * std::f32::consts::TAU;
        let (np, nr, nh) = naval_rocking(t, ph, radius, st.yaw_rate, t - st.shot_at);
        st.pitch = np;
        st.bank = nr;
        st.extra_lift = nh;
        if st.is_sub {
            // Phase 194: FA submarines travel submerged; drawn at the surface they looked
            // like surfaced boats and threw a bow wake. Sink most of the hull under the
            // waterline (the sail stays awash) and damp the surface rocking.
            let sink = asset.map_or(0.5, |a| a.height * render_scale * 0.68);
            st.extra_lift = nh * 0.3 - sink;
            st.pitch = np * 0.4;
            st.bank = nr * 0.4;
        }
    } else if fx.motion_kind == MotionAnimKind::HoverModel {
        let ph = unit_anim_phase(u.id) * std::f32::consts::TAU;
        let (hp, hr, hl) = hover_motion(t, ph, speed, st.accel, st.yaw_rate);
        st.pitch = hp;
        st.bank = hr;
        // Phase 139: FA's hover height (the mesh origin is the ground line) plus the bob.
        st.extra_lift = hl + asset.map_or(0.0, |a| a.hover_elevation) * render_scale;
    } else if fx.motion_kind == MotionAnimKind::TrackedWheeled {
        let ph = unit_anim_phase(u.id) * std::f32::consts::TAU;
        let (vp, vr) = vehicle_suspension(t, ph, speed, st.accel);
        st.pitch = vp;
        st.bank = vr;
        // Phase 151: tracks keep rolling while the hull turns on the spot (track speed of a
        // pivot = yaw rate x half the hull width), so a pivoting tank does not skid.
        let pivot = st.yaw_rate.abs() * asset.map_or(1.0, |a| a.half_ext[0]) * render_scale;
        st.wheel_angle = (st.wheel_angle + speed.max(pivot) * dt * 1.8).rem_euclid(std::f32::consts::TAU);
    }
    // Phase 188: content tread bones scroll with each track's ground speed (the hull's speed
    // plus the turn: a track at lateral offset x moves at `speed - yaw_rate * x`).
    if let Some(r) = rig.filter(|r| !r.controls.tread_bones.is_empty()) {
        let k = r.norm_scale.abs().max(1e-6) * render_scale.max(1e-3);
        for side in 0..2u8 {
            // One phase per hull side (the first tread bone on it sets the rate).
            let Some(t) = r.controls.tread_bones.iter().find(|t| t.side == side) else { continue };
            let x = (t.side_x - r.norm_offset[0]) * k;
            let v = speed - st.yaw_rate * x;
            let periods = v * dt * t.uv_per_unit / k / crate::content_look::TREAD_PERIOD_UV;
            let ph = &mut st.tread_phase[usize::from(side)];
            *ph = (*ph + periods).rem_euclid(1.0);
        }
    }

    // Continuous radar/spinner/blade rotation for live structures and ships.
    if rig.is_some_and(|r| !r.controls.spinner_bones.is_empty()) {
        st.spinner_angle = (st.spinner_angle + dt * 1.4).rem_euclid(std::f32::consts::TAU);
    }
    // Amphibious water mode (`AnimationWater`, e.g. engineer wheels folding in water).
    if rig.is_some_and(|r| r.water.is_some()) {
        let in_water = water.is_some_and(|wl| crate::scene::sample_scmap_height(scmap, xy[0], xy[1]) < wl - 0.15);
        let tw = if in_water { 1.0 } else { 0.0 };
        st.water_w = if primed { approach(st.water_w, tw, dt / 0.6) } else { tw };
    }

    // Phase 209: seabed walkers (`RULEUMT_Amphibious`: ACUs, SACUs, Monkeylord, Wagner, ...)
    // stand on the drawn terrain under the water, with the water surface over them; floating
    // amphibians (engineers) and hover units stay on the surface. The drop is continuous at the
    // waterline, so walkers follow the shore slope down. Render-only: the sim has no ground
    // height and projectiles still end at the surface above them (Phase 222 does the layers).
    let on_bed =
        u.domain != NavDomain::Naval && fx.motion_kind != MotionAnimKind::HoverModel && crate::play::walks_on_seabed(u);
    let bed_dy = if on_bed { crate::play::seabed_drop(scmap, xy[0], xy[1]) } else { 0.0 };
    st.extra_lift += bed_dy;

    // Phase 139: ground contact. Land units (not hover, not carried) pitch / roll with the
    // drawn terrain under their footprint; structures rest on its lowest point.
    st.ground_pitch = 0.0;
    st.ground_roll = 0.0;
    st.ground_dy = 0.0;
    if u.carried_by.is_none()
        && u.domain != NavDomain::Air
        && u.domain != NavDomain::Naval
        && fx.motion_kind != MotionAnimKind::HoverModel
    {
        let half = match asset {
            Some(a) => a.half_ext,
            // No FA rig (content units): the template spans `max(size, 1.6)` on its long axis
            // (`play::UnitMeshCache`); the square of it is the conservative footprint.
            None => {
                let sz = world.catalog().get(&u.type_id).map_or([0; 3], |t| t.size);
                let h = (sz[0].max(sz[2]) as f32 / scale).max(1.6) * 0.5;
                [h, h]
            }
        };
        let half = [half[0] * render_scale, half[1] * render_scale];
        if u.is_immobile_structure() {
            st.ground_dy = footprint_drop(scmap, xy, half);
        } else {
            let yaw = if st.heading_init { st.heading } else { 0.0 };
            let (gp, gr) = ground_tilt_on(scmap, xy, yaw, half, on_bed);
            st.ground_pitch = gp;
            st.ground_roll = gr;
            // Suspension pitch / roll (and crests) pivot on the base edge that stays down
            // instead of lifting the other end off the ground.
            let (l, _, fw) = ypr_basis(yaw, st.pitch + gp, st.bank + gr);
            st.ground_dy = -footprint_hang_on(scmap, [xy[0], terrain_y + bed_dy, xy[1]], l, fw, half, on_bed).max(0.0);
        }
    }
    let lift = if u.domain == NavDomain::Air && uvis.altitude > 0.0 {
        let bob = (t * 1.6 + unit_anim_phase(u.id) * std::f32::consts::TAU).sin() * 0.35 * st.alt_factor;
        (uvis.altitude * st.alt_factor + bob).max(0.0)
    } else {
        st.extra_lift + st.ground_dy
    };
    let pos = [xy[0], terrain_y + 0.9 * zb + lift, xy[1]];
    if vis {
        st.vis_fx = Some(FxUnit { pos, radius, acu: u.role == Role::Commander, army: u.army });
    } else {
        // Hidden by the fog (or by a change of view), not dead: no death effects. A unit that
        // dies leaves `world.units()` and is handled with the gone units.
        st.vis_fx = None;
    }

    // Current-frame interpolated hull transform for exact zero-lag bone lookups (muzzles, build nozzles, attach points).
    let hull_inst = {
        let yw = if st.heading_init { st.heading } else { 0.0 };
        let (l, up, fw) = ypr_basis(yw, st.pitch + st.ground_pitch, st.bank + st.ground_roll);
        GpuUnitInstance::from_basis([xy[0], terrain_y + lift, xy[1]], l, up, fw, [render_scale; 3], [1.0; 4], [0.0; 4])
    };

    // 3. Weapon aim target, exact muzzle bone world pos, recoil, `AnimationFire`, unpack & reload.
    st.aim_target = None;
    st.last_muzzle_pos = None;
    if let Some((tid, shot_tick)) = u.last_shot {
        let seen = if primed { st.shot_seen } else { None };
        let fresh = is_new_shot(shot_tick, seen, tick);
        // Phase 208: `force` = the blueprint weapon slot whose muzzle to use (per-weapon units
        // know which weapon fired; FA display weapons are listed in blueprint order).
        let compute_muzzle = |st: &UnitVis, dir_xz: [f32; 3], len_xz: f32, force: Option<usize>| -> [f32; 3] {
            // Phase 194: the flash comes from a muzzle of the weapon that can hit the target
            // (main guns at ships, AA at aircraft, torpedo tubes at submarines), aimed with
            // that weapon's own turret pose — not from the next muzzle in a unit-wide cycle.
            if let Some(r) = rig
                && !r.controls.muzzle_bone_weapon.is_empty()
            {
                let has_bones = |wi: usize| r.controls.muzzle_bone_weapon.iter().any(|(_, s)| *s as usize == wi);
                let forced =
                    force.filter(|&wi| wi < fx.weapon_aim.len() && has_bones(wi)).map(|wi| (wi, &fx.weapon_aim[wi]));
                let slot = forced.or_else(|| {
                    let tg = st.weapon_target.as_deref().copied()?;
                    fx.weapon_aim.iter().enumerate().find(|(wi, w)| {
                        let matches = if tg.air {
                            w.anti_air
                        } else if !w.anti_surface {
                            false
                        } else if w.sub_only {
                            tg.sub
                        } else if w.naval_only {
                            tg.naval
                        } else {
                            true
                        };
                        matches && has_bones(*wi)
                    })
                });
                if let Some((wi, w)) = slot {
                    let bones: Vec<usize> = r
                        .controls
                        .muzzle_bone_weapon
                        .iter()
                        .filter(|(_, s)| *s as usize == wi)
                        .map(|(b, _)| *b)
                        .collect();
                    let bi = bones[st.shot_seq as usize % bones.len()];
                    let (wy, wp) =
                        st.aim_w.as_ref().map_or((st.heading + w.bind_yaw, 0.0), |s| (s.world[wi], s.pitch[wi]));
                    let aim = crate::sca::AimPose {
                        yaw: crate::sca::wrap_angle_pi(wy - st.heading - w.bind_yaw),
                        pitch: wp,
                        recoil: crate::sca::recoil_curve(t - st.shot_at, fx.recoil_return_secs),
                    };
                    return transform_inst_point(&hull_inst, r.bone_norm_pos(bi, aim));
                }
            }
            if let Some(r) = rig
                && !r.controls.muzzle_bones.is_empty()
            {
                let bi = r.controls.muzzle_bones[st.shot_seq as usize % r.controls.muzzle_bones.len()];
                let cur_aim = crate::sca::AimPose {
                    yaw: st.aim_yaw,
                    pitch: st.aim_pitch,
                    recoil: crate::sca::recoil_curve(t - st.shot_at, fx.recoil_return_secs),
                };
                transform_inst_point(&hull_inst, r.bone_norm_pos(bi, cur_aim))
            } else {
                let off = (radius * zb * 0.9).min(len_xz * 0.5);
                [pos[0] + dir_xz[0] / len_xz * off, pos[1] + 0.4 * zb, pos[2] + dir_xz[2] / len_xz * off]
            }
        };
        if let Some(tgt) = world.unit(tid) {
            let tvis = interp.unit_visual(tgt);
            let tgt_alt = if tgt.domain == NavDomain::Air && tvis.altitude > 0.0 { tvis.altitude } else { 0.0 };
            let tp = ctx.ground_xz(tvis.xz[0], tvis.xz[1], 0.8 * zb + tgt_alt);
            let dist_xz = ((tp[0] - pos[0]).powi(2) + (tp[2] - pos[2]).powi(2)).sqrt();
            if shot_tick + TURRET_HOLD_TICKS >= tick {
                let pitch = indirect_pitch(u, fx, tgt.domain == NavDomain::Air, dist_xz, tp[1] - pos[1]);
                st.aim_target = Some((uvis.turret_yaw, pitch));
            }
            let dir = [tp[0] - pos[0], tp[1] - pos[1], tp[2] - pos[2]];
            let len = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt().max(1e-3);
            if fresh {
                st.shot_seq = st.shot_seq.wrapping_add(1);
                st.shot_at = t;
                st.fire_anim_at = t;
                st.reload_anim_at = t + 0.15;
            }
            // Phase 208: per-weapon units ([`crate::effects::per_weapon_fx`]) draw the FA
            // effects of the weapon that fired (`last_shot_slot`): a beam only for a weapon whose
            // FA class has a `BeamType`, for its `BeamLifetime`, at FA width. Every other unit
            // keeps the Phase 181 unit-wide look: content units, and since Phase 216 FA units
            // only when `FARUST_PER_WEAPON_FX` leaves their faction out.
            let per_weapon = crate::effects::per_weapon_fx(&u.type_id) && effects.by_slot.contains_key(&u.type_id);
            let fired_slot = (u.last_shot_slot != crate::skirmish::NO_BP_SLOT).then_some(usize::from(u.last_shot_slot));
            let slot_fx = if per_weapon {
                match fired_slot {
                    Some(s) => effects.weapon_slot_fx(&u.type_id, s as u8),
                    // Overcharge (the sim records no slot for it).
                    None => effects.weapon_label_fx(&u.type_id, "OverCharge"),
                }
            } else {
                None
            };
            let muzzle = compute_muzzle(st, dir, len, fired_slot.filter(|_| per_weapon));
            st.last_muzzle_pos = Some(muzzle);

            let wfx = if per_weapon { slot_fx } else { effects.unit_weapon_fx(&u.type_id) };
            let style = projectile_style(&u.type_id, army_rgb_fast(u.army));
            let is_beam_weapon = if per_weapon {
                slot_fx.is_some_and(|w| w.beam.is_some())
            } else {
                u.weapons.iter().any(|w| w.beam) || wfx.is_some_and(|w| w.beam.is_some())
            };
            let max_beam_range = (u.max_range + tgt.radius) as f32 / scale + 3.0;
            // Clip continuous weapon beams against covering enemy shields so they impact the dome.
            let clip_beam = |from: [f32; 3]| {
                ctx.shields
                    .iter()
                    .filter(|s| !world.are_allies(s.3, u.army))
                    .filter_map(|s| segment_sphere_entry(from, tp, s.1, s.2))
                    .min_by(|a, b| {
                        let da = sub3(*a, from);
                        let db = sub3(*b, from);
                        dot3(da, da).total_cmp(&dot3(db, db))
                    })
                    .unwrap_or(tp)
            };
            let beam_end = if is_beam_weapon { clip_beam(muzzle) } else { tp };
            let bd = sub3(beam_end, muzzle);
            let beam_len = dot3(bd, bd).sqrt();
            if per_weapon {
                // Every FA beam weapon of the unit that is still within its beam window
                // (`cooldown` restarts at `reset` on each shot, so `reset - cooldown` is the
                // ticks since that weapon last fired).
                // The unit's slot list is looked up once, not once per weapon.
                let slots = effects.by_slot.get(&u.type_id).map_or(&[][..], Vec::as_slice);
                for ws in &u.weapons {
                    let Some(bfx) = slots.iter().find(|s| s.slot == ws.bp_slot).map(|s| &s.fx) else {
                        continue;
                    };
                    // Phase 215: FA's charge flash (`FxChargeMuzzleFlash`), `MuzzleChargeDelay`
                    // before this weapon's next shot (the sim fires when `cooldown` runs out),
                    // once per sim tick.
                    if bfx.charge_lead > 0
                        && ws.cooldown == bfx.charge_lead
                        && vis
                        && tgt.alive
                        && !st.charge_at.contains(&(ws.bp_slot, tick))
                    {
                        let a = compute_muzzle(st, dir, len, Some(usize::from(ws.bp_slot)));
                        out.vfx.push(VfxOp::Emitters(&bfx.charge, a, dir, 0.85));
                        st.charge_at.retain(|&(s, _)| s != ws.bp_slot);
                        st.charge_at.push((ws.bp_slot, tick));
                    }
                    let Some(beam) = bfx.beam.as_ref() else {
                        continue;
                    };
                    let since = ws.reset.saturating_sub(ws.cooldown);
                    let reach = (crate::skirmish::isqrt(ws.range_sq) + tgt.radius) as f32 / scale + 3.0;
                    if !vis
                        || ws.cooldown == 0
                        || since >= bfx.beam_window_ticks(ws.reset)
                        || !tgt.alive
                        || tgt.carried_by.is_some()
                    {
                        continue;
                    }
                    let a = if Some(usize::from(ws.bp_slot)) == fired_slot {
                        muzzle
                    } else {
                        compute_muzzle(st, dir, len, Some(usize::from(ws.bp_slot)))
                    };
                    let b = clip_beam(a);
                    let l = dist3(a, b);
                    if l <= 0.05 || l > reach {
                        continue;
                    }
                    for (i, layer) in std::iter::once(beam).chain(&bfx.extra_beams).enumerate() {
                        out.beams.push(BeamDraw {
                            a,
                            b,
                            beam: layer.clone(),
                            width_scale: 1.0,
                            min_px: if i == 0 { FA_BEAM_MIN_PX } else { 0.0 },
                            fade_end: false,
                            tint: None,
                            max_len_m: reach,
                            is_build: false,
                            fa_width: true,
                        });
                    }
                }
            }
            // Phase 181: beam weapons draw strictly while actively firing, shooter & target alive,
            // and target within weapon range (never sticking past beam end or warping across map).
            if !per_weapon
                && vis
                && is_beam_weapon
                && tick.saturating_sub(shot_tick) <= 2
                && tgt.alive
                && tgt.carried_by.is_none()
                && beam_len > 0.05
                && beam_len <= max_beam_range
            {
                if let Some(w) = wfx
                    && let Some(ref beam) = w.beam
                {
                    out.beams.push(BeamDraw {
                        a: muzzle,
                        b: beam_end,
                        beam: beam.clone(),
                        width_scale: 1.0,
                        min_px: 3.0,
                        fade_end: false,
                        tint: None,
                        max_len_m: max_beam_range,
                        is_build: false,
                        fa_width: false,
                    });
                    for extra in &w.extra_beams {
                        out.beams.push(BeamDraw {
                            a: muzzle,
                            b: beam_end,
                            beam: extra.clone(),
                            width_scale: 1.0,
                            min_px: 2.0,
                            fade_end: false,
                            tint: None,
                            max_len_m: max_beam_range,
                            is_build: false,
                            fa_width: false,
                        });
                    }
                } else {
                    // Procedural / content-faction beam (e.g. Lattice Prism Drone, Conduit, or FA_PATH=/nonexistent).
                    let pts = [muzzle, beam_end, [0.0; 3], [0.0; 3], [0.0; 3]];
                    let base_w = if u.max_hp >= 10_000 { 0.85 } else { 0.34 };
                    out.ribbons.push(RibbonDraw {
                        pts,
                        count: 2,
                        width: base_w,
                        min_px: 2.8,
                        max_w: 2.6,
                        head_color: style.beam,
                        tail_color: style.beam,
                        additive: true,
                        taper_tail: false,
                        max_len_m: max_beam_range,
                        is_weapon_beam: true,
                    });
                }
                out.glows.push((muzzle, 0.75, 4.0, 2.2, style.muzzle));
                out.glows.push((beam_end, 0.95, 5.0, 2.8, style.beam));
            }
            if fresh {
                out.shots.push((muzzle, beam_end));
                // Phase 215: a shot that a timed charge flash came before plays FA's
                // `FxMuzzleFlash` alone; any other shot plays `muzzle` (flash and charge).
                let after_charge = match (wfx, fired_slot) {
                    (Some(w), Some(s)) if w.charge_lead > 0 => {
                        let s = s as u8;
                        let hit = st
                            .charge_at
                            .iter()
                            .any(|&(cs, ct)| cs == s && ct <= tick && tick - ct <= u64::from(w.charge_lead) + 2);
                        st.charge_at.retain(|&(cs, _)| cs != s);
                        hit
                    }
                    _ => false,
                };
                if vis {
                    // Muzzle flash ALWAYS spawns at the real muzzle bone. Phase 208: a per-weapon
                    // unit flashes with its firing weapon's FA emitters only (FA weapons with an
                    // empty `FxMuzzleFlash` show none), never the generic flash or glow.
                    // Owner playtest: at play zoom FA's flash is a few pixels. A ground weapon
                    // also gets a short additive flash lifted to a minimum on-screen size.
                    let flash_s = if tgt.domain == NavDomain::Air {
                        0.85
                    } else {
                        (ctx.vm.px_to_world(muzzle, MUZZLE_FLASH_MIN_PX) / 0.85).clamp(0.85, 4.0)
                    };
                    if let Some(w) = wfx
                        && after_charge
                    {
                        if !w.flash.is_empty() {
                            out.vfx.push(VfxOp::Emitters(&w.flash, muzzle, dir, 0.85));
                        }
                        if flash_s > 0.85 && !w.flash.is_empty() {
                            out.vfx.push(VfxOp::FlashFloor(muzzle, dir, flash_s));
                        }
                    } else if let Some(w) = wfx
                        && !w.muzzle.is_empty()
                    {
                        out.vfx.push(VfxOp::Emitters(&w.muzzle, muzzle, dir, 0.85));
                        if flash_s > 0.85 {
                            out.vfx.push(VfxOp::FlashFloor(muzzle, dir, flash_s));
                        }
                    } else if !per_weapon {
                        out.vfx.push(VfxOp::MuzzleFlash(muzzle, dir, flash_s));
                    }
                    if !per_weapon {
                        out.glows.push((muzzle, 0.9, 4.5, 2.4, style.muzzle));
                    }

                    // Phase 181: distinguish instant beams, hitscan AA, and travelling projectiles.
                    // Travelling projectile weapons spawn their impact when the shell arrives/hits,
                    // NOT prematurely at firing time!
                    let aa_hitscan_w = if per_weapon {
                        (tgt.domain == NavDomain::Air && !is_beam_weapon)
                            .then(|| {
                                // Only a sim-hitscan AA shot needs a visual bolt; rules 52: bullets and
                                // tracking missiles are real sim projectiles (drawn like any shell),
                                // and flak (splash) flies a real sim shell too.
                                u.weapons.iter().find(|w| {
                                    fired_slot == Some(usize::from(w.bp_slot))
                                        && w.anti_air
                                        && w.splash_radius == 0
                                        && !w.beam
                                        && !w.aa_projectile()
                                })
                            })
                            .flatten()
                    } else {
                        (tgt.domain == NavDomain::Air && !is_beam_weapon)
                            .then(|| {
                                u.weapons
                                    .iter()
                                    .find(|w| w.anti_air && w.splash_radius == 0 && !w.beam && !w.aa_projectile())
                            })
                            .flatten()
                    };
                    if let Some(aw) = aa_hitscan_w {
                        let spd_mps =
                            ((aw.muzzle_velocity as f32 / scale) * crate::sim::TICK_HZ as f32).clamp(32.0, 95.0);
                        let is_sam = fx.missile_proj.is_some()
                            || u.type_id.to_ascii_lowercase().contains("2304")
                            || u.type_id.to_ascii_lowercase().contains("missile");
                        out.aa_shots.push(VisualShotSpawn {
                            shooter_type: u.type_id.clone(),
                            army: u.army,
                            start: muzzle,
                            target: tp,
                            speed_mps: spd_mps,
                            is_sam,
                        });
                    } else if is_beam_weapon && !covering_shield(tp, u.army) {
                        if let Some(w) = wfx
                            && !w.impact.is_empty()
                        {
                            let back = [-dir[0], -dir[1], -dir[2]];
                            out.vfx.push(VfxOp::Emitters(&w.impact, beam_end, back, 0.80));
                        } else {
                            out.vfx.push(VfxOp::Explosion(beam_end, 0.75));
                        }
                    }
                }
            }
        } else if fresh && tid == 0 {
            // AttackGround shot: still kick recoil & emit muzzle flash at the gun barrel.
            st.shot_seq = st.shot_seq.wrapping_add(1);
            st.shot_at = t;
            st.fire_anim_at = t;
            st.reload_anim_at = t + 0.15;
            let yaw = uvis.turret_yaw;
            let dir = [yaw.sin(), 0.25, yaw.cos()];
            let ag_slot = (crate::effects::per_weapon_fx(&u.type_id)
                && u.last_shot_slot != crate::skirmish::NO_BP_SLOT)
                .then_some(usize::from(u.last_shot_slot));
            let muzzle = compute_muzzle(st, dir, 1.0, ag_slot);
            st.last_muzzle_pos = Some(muzzle);
            if vis {
                let per_weapon = crate::effects::per_weapon_fx(&u.type_id) && effects.by_slot.contains_key(&u.type_id);
                let wfx = if per_weapon {
                    ag_slot.and_then(|s| effects.weapon_slot_fx(&u.type_id, s as u8))
                } else {
                    effects.unit_weapon_fx(&u.type_id)
                };
                let style = projectile_style(&u.type_id, army_rgb_fast(u.army));
                if let Some(w) = wfx
                    && !w.muzzle.is_empty()
                {
                    out.vfx.push(VfxOp::Emitters(&w.muzzle, muzzle, dir, 0.85));
                } else if !per_weapon {
                    out.vfx.push(VfxOp::MuzzleFlash(muzzle, dir, 0.85));
                }
                if !per_weapon {
                    out.glows.push((muzzle, 0.9, 4.5, 2.4, style.muzzle));
                }
            }
        }
        st.shot_seen = Some(shot_tick);
    } else {
        st.shot_seen = None;
    }
    if st.aim_target.is_none()
        && let Some(crate::skirmish::UnitOrder::Attack(tid)) = u.orders.front()
        && let Some(tgt) = world.unit(*tid).filter(|t| t.alive)
    {
        let tvis = interp.unit_visual(tgt);
        let tgt_alt = if tgt.domain == NavDomain::Air && tvis.altitude > 0.0 { tvis.altitude } else { 0.0 };
        let tp = ctx.ground_xz(tvis.xz[0], tvis.xz[1], 0.8 * zb + tgt_alt);
        let dist = ((tp[0] - pos[0]).powi(2) + (tp[2] - pos[2]).powi(2)).sqrt();
        if dist <= (u.max_range + tgt.radius) as f32 / scale + 2.0 {
            let pitch = indirect_pitch(u, fx, tgt.domain == NavDomain::Air, dist, tp[1] - pos[1]);
            st.aim_target = Some((uvis.turret_yaw, pitch));
        }
    }
    // Phase 151: units whose sim weapons turn at a `TurretYawSpeed` show the sim turret at all
    // times (the sim slews it onto targets, returns a mobile turret to rest and holds a
    // structure's), so the barrel points where the sim fires from the first shot on.
    if u.weapons.iter().any(|w| w.turret_yaw_speed > 0) {
        let pitch = st.aim_target.map_or(0.0, |a| a.1);
        st.aim_target = Some((uvis.turret_yaw, pitch));
    }
    // Phase 194: per-weapon target (each turret tracks only what its own weapon may hit) and
    // the submersible flag (submarines ride submerged and throw no surface wake). Both flags
    // come from the per-type cache in `fx`, never from a catalog lookup in the frame loop.
    st.is_sub = fx.is_sub;
    let mut target_set = false;
    // Only an actual target (last shot, Attack or AttackGround order) needs the per-weapon
    // target; `aim_target` alone is also set for every turreted unit by the Phase 151 rule
    // above, and following it here would cost a unit/asset/terrain lookup per turreted
    // unit per frame.
    let tid0 = u.last_shot.map(|(t, _)| t).filter(|&t| t != 0).or_else(|| match u.orders.front() {
        Some(crate::skirmish::UnitOrder::Attack(t)) => Some(*t),
        _ => None,
    });
    let has_target =
        tid0.is_some() || matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::AttackGround { .. }));
    if has_target && !fx.weapon_aim.is_empty() {
        let tid = tid0;
        if let Some(tgt) = tid.and_then(|t| world.unit(t)).filter(|t| t.alive) {
            let tvis = interp.unit_visual(tgt);
            let tgt_alt = if tgt.domain == NavDomain::Air && tvis.altitude > 0.0 { tvis.altitude } else { 0.0 };
            let tp = ctx.ground_xz(tvis.xz[0], tvis.xz[1], 0.8 * zb + tgt_alt);
            set_weapon_target(
                st,
                WeaponTarget {
                    pos: tp,
                    dist: ((tp[0] - pos[0]).powi(2) + (tp[2] - pos[2]).powi(2)).sqrt(),
                    dy: tp[1] - pos[1],
                    air: tgt.domain == NavDomain::Air,
                    naval: tgt.domain == NavDomain::Naval,
                    sub: ctx.asset(&tgt.type_id).is_some_and(|a| a.fx.is_sub),
                },
            );
            target_set = true;
        } else if let Some(crate::skirmish::UnitOrder::AttackGround { x, y }) = u.orders.front() {
            let tp = ctx.ground(*x, *y, 0.35);
            set_weapon_target(
                st,
                WeaponTarget {
                    pos: tp,
                    dist: ((tp[0] - pos[0]).powi(2) + (tp[2] - pos[2]).powi(2)).sqrt(),
                    dy: tp[1] - pos[1],
                    air: false,
                    naval: false,
                    sub: false,
                },
            );
            target_set = true;
        }
    }
    if !target_set {
        st.weapon_target = None;
    }
    // Phase 218: the unpack clip follows its sim weapon's unpack / repack progress (FA
    // `WeaponUnpackingState` / `WeaponPackingState`); a silo (no sim weapon for the slot)
    // opens its hatch when its missile count drops and closes after `WeaponRepackTimeout`.
    if let Some((clip, rate)) = rig.and_then(|r| r.weapon_unpack.as_ref()) {
        use crate::clip_moments as cm;
        let secs = clip.duration() / rate.max(0.01);
        let sim = fx
            .unpack_slot
            .and_then(|slot| cm::sim_unpack_fraction(u.weapons.iter().map(cm::weapon_unpack_state), slot));
        let target = match sim {
            Some(f) => f,
            None => {
                if u.silo_missiles < st.silo_seen && primed {
                    st.silo_launch_at = Some(t);
                }
                st.silo_seen = u.silo_missiles;
                if cm::silo_hatch_open(t, st.silo_launch_at, fx.unpack_repack_secs, secs) { 1.0 } else { 0.0 }
            }
        };
        st.unpack_w = cm::ease_unpack(st.unpack_w, target, dt, secs, primed);
    }

    // 4. Factory work, per-produced-unit doors, upgrade & continuous activate animations.
    let is_upgrading = matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Upgrade(_)));
    let builder_active = u.build.is_some()
        || (fx.is_builder
            && matches!(
                u.orders.front(),
                Some(
                    crate::skirmish::UnitOrder::Assist(_)
                        | crate::skirmish::UnitOrder::Repair(_)
                        | crate::skirmish::UnitOrder::Reclaim { .. }
                )
            ));
    if let Some((clip, looping)) = rig.and_then(|r| r.work.as_ref()) {
        let on = builder_active && !is_upgrading;
        let dur = clip.duration().max(1e-3);
        if *looping {
            st.work_w = if primed {
                approach(st.work_w, if on { 1.0 } else { 0.0 }, dt / 0.35)
            } else if on {
                1.0
            } else {
                0.0
            };
            if st.work_w > 0.0 {
                st.work_t = crate::sca::wrap_anim_time(st.work_t + dt * fx.build_rate, dur);
            }
        } else {
            let rate = fx.build_rate;
            st.work_t = if primed {
                (st.work_t + if on { dt * rate } else { -dt * rate }).clamp(0.0, dur)
            } else if on {
                dur
            } else {
                0.0
            };
            st.work_w = if st.work_t > 1e-3 { 1.0 } else { 0.0 };
        }
    }
    if fx.is_factory {
        let mut pre_open = false;
        if let Some(job) = &u.build
            && !is_upgrading
        {
            let prog = job.progress_permille();
            if let Some((ref prev_tid, prev_prog)) = st.last_build_key
                && (prev_tid != &job.unit_type || prog + 200 < prev_prog)
            {
                // Produced unit just completed and next queued unit started -> open door!
                st.door_hold_until = t + FACTORY_DOOR_HOLD_SECS;
            }
            if prog >= 780 {
                pre_open = true;
            }
            st.last_build_key = Some((job.unit_type.clone(), prog));
        } else if let Some((_, prev_prog)) = st.last_build_key.take()
            && prev_prog >= 350
        {
            st.door_hold_until = t + FACTORY_DOOR_HOLD_SECS;
        }
        let want_door = pre_open || t <= st.door_hold_until;
        st.door_open = if primed {
            approach(st.door_open, if want_door { 1.0 } else { 0.0 }, dt / 0.55)
        } else if want_door {
            1.0
        } else {
            0.0
        };
    }
    if rig.is_some_and(|r| r.upgrade.is_some()) {
        // Phase 218: FA scrubs the clip by the new unit's fraction complete and destroys the
        // animator when the upgrade fails (snap back); completion swaps the unit type, which
        // resets these (see the type-change reset in the pre-pass).
        let job = u.build.as_ref().filter(|_| is_upgrading);
        st.upgrade_w = crate::clip_moments::upgrade_weight(st.upgrade_w, job.is_some(), dt, primed);
        if let Some(job) = job {
            st.upgrade_prog = (job.progress_permille() as f32 / 1000.0).clamp(0.0, 1.0);
        }
    }
    // Phase 179: structure idle life. Live units are finished (construction is a ghost);
    // gated items run only while the unit is on (FA: paused, unpowered, intel off, stunned).
    // Phase 210: also while its shield is switched on (UEL0307), and the `Stopped` gate (a mobile
    // unit's `Display.IdleEffects`) only while it stands still.
    let idle_rt = asset.and_then(|a| a.idle.as_ref());
    if let Some(idle) = idle_rt {
        let active = !u.build_paused
            && !u.maint_stalled
            && !u.enh.stalled
            && u.intel_off == 0
            && u.stunned == 0
            && (u.shield_max_hp == 0 || u.shield_on);
        let on = [true, active && !is_upgrading, !u.moving];
        // Fresh units out of construction spin up; units already there when the view opens
        // are drawn running.
        let snap = !st.idle_init && !(is_new_unit && primed);
        // Storage tanks follow the army's stores (FA `CreateStorageManip`), eased over ~1 s.
        if let Some(a) = world.army(u.army) {
            let frac = |have: i64, cap: i64| if cap > 0 { (have as f32 / cap as f32).clamp(0.0, 1.0) } else { 0.0 };
            let want = [frac(a.mass, a.mass_cap), frac(a.energy, a.energy_cap)];
            for (cur, w) in st.storage_fill.iter_mut().zip(want) {
                *cur = if st.idle_init { approach(*cur, w, dt) } else { w };
            }
        }
        if !st.idle_init {
            st.idle_init = true;
            let ph = unit_anim_phase(u.id) * 60.0;
            st.idle_clock = [ph; crate::sca::IDLE_GATES];
        }
        for g in 0..2 {
            let target = if on[g] { 1.0 } else { 0.0 };
            if snap {
                st.idle_level[g] = target;
                st.idle_open[g] = if on[g] { idle.open_secs } else { 0.0 };
            } else {
                st.idle_level[g] = approach(st.idle_level[g], target, dt / idle.spin_secs[g].max(0.05));
                st.idle_open[g] = (st.idle_open[g] + if on[g] { dt } else { -dt }).clamp(0.0, idle.open_secs);
            }
            st.idle_clock[g] += dt * st.idle_level[g];
            if on[g] {
                st.idle_fx_t[g] += dt;
            }
        }
    }
    if let Some(clip) = rig.and_then(|r| r.activate.as_ref()) {
        let dur = clip.duration().max(1e-3);
        let rate = idle_rt.map_or(1.0, |i| st.idle_level[usize::from(i.loop_gate).min(crate::sca::IDLE_GATES - 1)]);
        if !is_upgrading {
            st.activate_t = crate::sca::wrap_anim_time(st.activate_t + dt * rate, dur);
        }
    }
    if let Some(idle) = idle_rt
        && vis
        && !idle.fx.is_empty()
        && let Some(inst) = st.last_inst
    {
        let in_water = water.is_some_and(|wl| crate::scene::sample_scmap_height(scmap, xy[0], xy[1]) < wl - 0.15);
        let s_inst = inst_scale(&inst);
        // Idle particles stay within the structure's own size.
        let max_size = asset.map_or(2.0, |a| a.half_ext[0].max(a.half_ext[1])) * 2.0 * s_inst * 0.6;
        for (k, f) in idle.fx.iter().enumerate() {
            if f.water.is_some_and(|w| w != in_water) {
                continue;
            }
            let g = usize::from(f.gate).min(crate::sca::IDLE_GATES - 1);
            let running = st.idle_level[g] > 0.5;
            let list = if running { &f.emitters } else { &f.emitters_off };
            let ems: Vec<&crate::effects::CompiledEmitter> =
                list.iter().filter_map(|p| effects.idle_emitter(p)).filter(|e| idle_drawable(e)).take(4).collect();
            let proc_kind = if ems.is_empty() && (running || !f.emitters_off.is_empty()) { f.kind } else { None };
            if ems.is_empty() && proc_kind.is_none() {
                continue;
            }
            let period = if f.rate > 1e-3 {
                1.0 / f.rate
            } else if let Some(em) = ems.first() {
                let pps = (em.bp.emit_rate.mid_y().max(em.bp.emit_rate.max_abs_y() * 0.5)
                    * crate::effects::MOHO_TICK_HZ)
                    .max(0.05);
                // At most two generations of particles alive at once (FA's long-lived additive
                // glows would otherwise stack into a white-out).
                let life = (em.bp.lifetime_curve.mid_y().abs() / crate::effects::MOHO_TICK_HZ).clamp(0.18, 3.2);
                (IDLE_EMIT_CAP.min(em.burst_count.max(1)) as f32 / pps).max(life * 0.5).clamp(0.1, 3.0)
            } else {
                1.0 / proc_kind.map_or(1.0, |k| k.default_rate())
            };
            // Stopped gated effects run on the always clock (the red status light).
            let clk = if running { st.idle_fx_t[g] } else { st.idle_fx_t[0] };
            let ph = crate::vfx::hash32(u.id.wrapping_mul(31).wrapping_add(k as u32)) as f32 / u32::MAX as f32;
            let fired = ((clk / period + ph).floor() - ((clk - dt) / period + ph).floor()).clamp(0.0, 2.0) as usize;
            if fired == 0 {
                continue;
            }
            for pt in &f.points {
                let pos = transform_inst_point(&inst, *pt);
                for _ in 0..fired {
                    for em in &ems {
                        out.vfx.push(VfxOp::IdleEmitter(em, pos, f.scale * 0.85 * render_scale, max_size));
                    }
                    if let Some(kind) = proc_kind {
                        let rgb = if running { f.color } else { [1.0, 0.2, 0.15] };
                        out.vfx.push(VfxOp::IdleProc(kind, pos, rgb, f.scale * s_inst.max(0.2)));
                    }
                }
            }
        }
    }

    // 5. Contrails off fast/winged aircraft wingtips (using full pitch+bank basis); bow/stern wakes.
    if vis && u.domain == NavDomain::Air && fx.contrail && speed > 0.35 && st.alt_factor > 0.65 {
        let (l, _, fw) = ypr_basis(st.heading, st.pitch, st.bank);
        let half = radius * zb * 1.15 * 0.8;
        let c = [xy[0], terrain_y + lift + 0.25 * zb, xy[1]];
        let tips =
            [add_scaled(add_scaled(c, l, half), fw, -half * 0.5), add_scaled(add_scaled(c, l, -half), fw, -half * 0.5)];
        if let Some(mut prev) = st.tips {
            let spacing = 0.9;
            for k in 0..2 {
                let d = sub3(tips[k], prev[k]);
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if len >= spacing {
                    for p in points_along(prev[k], tips[k], spacing, 10) {
                        out.vfx.push(VfxOp::Contrail(p, 0.5 * zb.sqrt()));
                    }
                    prev[k] = tips[k];
                }
            }
            st.tips = Some(prev);
        } else {
            st.tips = Some(tips);
        }
    } else {
        st.tips = None;
    }
    if vis
        && !st.is_sub
        && (u.domain == NavDomain::Naval || fx.motion_kind == MotionAnimKind::HoverModel)
        && let Some(wl) = water
        && speed > 0.4
        && (u.domain == NavDomain::Naval || crate::scene::sample_scmap_height(scmap, xy[0], xy[1]) < wl + 0.1)
    {
        st.wake_accum += if primed { dt * (5.0 + speed * 1.2) } else { 4.0 };
        let n = (st.wake_accum.floor() as usize).min(6);
        st.wake_accum -= n as f32;
        let fw = [st.heading.sin(), 0.0, st.heading.cos()];
        let l = [st.heading.cos(), 0.0, -st.heading.sin()];
        let r = radius * zb.powf(0.6);
        let c = [xy[0], wl + 0.06, xy[1]];
        let bow = add_scaled(c, fw, r * 0.95);
        let stern = add_scaled(c, fw, -r * 0.9);
        for i in 0..n {
            let side = if i % 2 == 0 { 1.0 } else { -1.0 };
            let wake_out = add_scaled(add_scaled([0.0; 3], l, side * (0.9 + speed * 0.22)), fw, -0.5);
            if ctx.ribbon_wakes {
                // Phase 76: bow spray only (every other step); the ribbon carries the trail.
                if i % 2 == 0 {
                    out.vfx.push(VfxOp::Wake(add_scaled(bow, l, side * r * 0.2), wake_out, 0.35 * r));
                }
                continue;
            }
            out.vfx.push(VfxOp::Wake(add_scaled(bow, l, side * r * 0.2), wake_out, 0.45 * r));
            out.vfx.push(VfxOp::Wake(stern, add_scaled([0.0; 3], fw, -0.6), 0.6 * r));
        }
    }

    // Phase 209: FA's `MovementEffects.Seabed` (`UnderWater01` = `underwater_bubbles_01_emit.bp`
    // on the hull bones) for a seabed walker moving under water: bubbles break the surface over
    // it. Walkers without that entry (Monkeylord, Megalith, Wagner, ...) get none, as in FA.
    // `wake_accum` is free here: seabed walkers are neither ships nor hover units.
    if vis
        && on_bed
        && fx.seabed_bubbles
        && speed > 0.3
        && bed_dy < -0.8
        && let Some(wl) = water
    {
        st.wake_accum += if primed { dt * 6.0 } else { 0.0 };
        let n = (st.wake_accum.floor() as usize).min(2);
        st.wake_accum -= n as f32;
        for _ in 0..n {
            out.vfx.push(VfxOp::Bubbles([xy[0], wl + 0.05, xy[1]]));
        }
    }

    // 6. Construction, factory production, assist, repair & reclaim beams from `BuildEffectBones`.
    if vis && (fx.is_builder || fx.is_factory) {
        let mut beam_target: Option<([f32; 3], [f32; 3])> = None;
        let mut aeon_base: Option<[f32; 3]> = None;
        let army_c = army_rgb_fast(u.army);
        // Phase 218: no build beams from an upgrading factory (FA `Unit.OnStartBuild`).
        let own_job =
            u.build.as_ref().filter(|_| !is_upgrading || crate::clip_moments::builder_effects_while_upgrading());
        if let Some(job) = own_job {
            let prog = (job.progress_permille() as f32 / 1000.0).clamp(0.05, 0.98);
            let target_h = ctx.asset(&job.unit_type).map(|a| a.height).unwrap_or(2.0);
            let target_r =
                world.catalog().get(&job.unit_type).map(|t| (t.radius as f32 / scale).max(0.8)).unwrap_or(1.5);
            let target_rs = if world.catalog().get(&job.unit_type).is_some_and(|t| t.role.is_structure()) {
                zb.powf(0.45)
            } else {
                zb * 1.15
            };
            let base_dst = if fx.is_factory && !is_upgrading {
                if let Some(ab) = rig.and_then(|r| r.controls.build_attach_bone) {
                    transform_inst_point(&hull_inst, rig.unwrap().bone_norm_pos(ab, crate::sca::AimPose::default()))
                } else if u.speed > 0 {
                    // Mobile factories (e.g. Fatboy, Megalith, Aircraft Carrier): anchor on interpolated hull.
                    ctx.ground_xz(xy[0], xy[1], 0.15 * target_rs)
                } else {
                    ground(job.x, job.y, 0.15 * target_rs)
                }
            } else {
                ground(job.x, job.y, 0.0)
            };
            // Phase 159: FA aims every Aeon build beam at the unit being built (factories: at
            // the build bone), where its mercury pool sits, not at a point sweeping the seam.
            aeon_base = Some(base_dst);
            let ph = unit_anim_phase(u.id) * std::f32::consts::TAU;
            let sweep_r = target_r * target_rs * 0.38;
            let seam_y = base_dst[1] + prog * target_h * target_rs;
            let dst =
                [base_dst[0] + (t * 2.8 + ph).cos() * sweep_r, seam_y, base_dst[2] + (t * 2.1 + ph).sin() * sweep_r];
            beam_target = Some((dst, army_c));
        } else if fx.is_builder {
            match u.orders.front() {
                Some(crate::skirmish::UnitOrder::Assist(tid)) => {
                    if let Some(tgt) = world.unit(*tid).filter(|t| t.alive)
                        && let Some(job) = &tgt.build
                    {
                        let tvis = interp.unit_visual(tgt);
                        let d = (xy[0] - tvis.xz[0]).hypot(xy[1] - tvis.xz[1]);
                        if d < 28.0 {
                            let prog = (job.progress_permille() as f32 / 1000.0).clamp(0.05, 0.98);
                            let th = ctx.asset(&job.unit_type).map(|a| a.height).unwrap_or(2.0);
                            let dst = if tgt.role.is_factory() && tgt.speed > 0 {
                                ctx.ground_xz(tvis.xz[0], tvis.xz[1], prog * th * zb.powf(0.45))
                            } else {
                                ground(job.x, job.y, prog * th * zb.powf(0.45))
                            };
                            aeon_base = Some(if tgt.role.is_factory() && tgt.speed > 0 {
                                ctx.ground_xz(tvis.xz[0], tvis.xz[1], 0.0)
                            } else {
                                ground(job.x, job.y, 0.0)
                            });
                            beam_target = Some((dst, army_c));
                        }
                    }
                }
                Some(crate::skirmish::UnitOrder::Repair(tid)) => {
                    if let Some(tgt) = world.unit(*tid).filter(|t| t.alive && t.hp < t.max_hp) {
                        let tvis = interp.unit_visual(tgt);
                        let d = (xy[0] - tvis.xz[0]).hypot(xy[1] - tvis.xz[1]);
                        if d < 24.0 {
                            let tgt_alt =
                                if tgt.domain == NavDomain::Air && tvis.altitude > 0.0 { tvis.altitude } else { 0.0 };
                            let dst = ctx.ground_xz(tvis.xz[0], tvis.xz[1], 0.8 * zb + tgt_alt);
                            beam_target = Some((dst, [0.35, 0.95, 0.65]));
                        }
                    }
                }
                Some(crate::skirmish::UnitOrder::Reclaim { x, y }) => {
                    let d = (xy[0] - *x as f32 / scale).hypot(xy[1] - *y as f32 / scale);
                    if d < 18.0 {
                        let dst = ground(*x, *y, 0.5 * zb);
                        beam_target = Some((dst, [0.25, 0.92, 0.82]));
                    }
                }
                _ => {}
            }
        }
        if let Some((dst, col)) = beam_target {
            let fac = crate::effects::Faction::from_unit_id(&u.type_id);
            let dst = match aeon_base {
                Some(base) if fac == crate::effects::Faction::Aeon => base,
                // Phase 202: FA's Seraphim beams end at the unit's origin
                // (`AttachBeamEntityToEntity(builder, bone, unitBeingBuilt, -1, …)`).
                Some(base) if fac == crate::effects::Faction::Seraphim && crate::build_looks::enabled() => base,
                _ => dst,
            };
            let factory = fx.is_factory && u.build.is_some() && !is_upgrading;
            let mut origins = Vec::new();
            if let Some(r) = rig
                && !r.controls.build_effect_bones.is_empty()
            {
                let cur_aim = crate::sca::AimPose { yaw: st.aim_yaw, pitch: st.aim_pitch, recoil: 0.0 };
                for &bi in r.controls.build_effect_bones.iter().take(4) {
                    origins.push(transform_inst_point(&hull_inst, r.bone_norm_pos(bi, cur_aim)));
                }
            } else {
                origins.push([pos[0], pos[1] + 0.7 * zb, pos[2]]);
            }
            let style = crate::construction_style::style_for(world, u.army, &u.type_id);
            for &src in &origins {
                out.builders.push(BuilderFx { src, dst, rgb: col, faction: fac, factory, style, id: u.id });
            }
            out.origins.push((u.id, origins));
        }
    }
}

/// Per-unit render state for every live unit, sorted by unit id (boxed so re-aligning after
/// spawns / deaths only moves pointers). Lines up index-for-index with `world.units()`.
#[derive(Default)]
struct UnitVisTable {
    ids: Vec<u32>,
    #[allow(clippy::vec_box)] // `UnitVis` is large; re-aligning after spawns / deaths only moves pointers
    vis: Vec<Box<UnitVis>>,
}

impl UnitVisTable {
    fn get(&self, id: &u32) -> Option<&UnitVis> {
        self.ids.binary_search(id).ok().map(|i| &*self.vis[i])
    }

    fn get_mut(&mut self, id: &u32) -> Option<&mut UnitVis> {
        self.ids.binary_search(id).ok().map(|i| &mut *self.vis[i])
    }

    #[allow(dead_code)]
    fn len(&self) -> usize {
        self.ids.len()
    }

    /// Re-aligns the table with `alive` (ascending ids, as `world.units()` yields them): new
    /// units get a fresh entry (flagged in the returned `is_new`), vanished entries are
    /// returned in ascending id order.
    fn sync(&mut self, alive: &[&crate::skirmish::Unit]) -> (Vec<bool>, Vec<(u32, Box<UnitVis>)>) {
        let mut is_new = vec![false; alive.len()];
        let mut gone = Vec::new();
        let same = self.ids.len() == alive.len() && self.ids.iter().zip(alive).all(|(&a, u)| a == u.id);
        if !same {
            let old_ids = std::mem::take(&mut self.ids);
            let mut old = old_ids.into_iter().zip(std::mem::take(&mut self.vis)).peekable();
            self.ids.reserve(alive.len());
            self.vis.reserve(alive.len());
            for (i, u) in alive.iter().enumerate() {
                while let Some((oid, _)) = old.peek()
                    && *oid < u.id
                {
                    gone.push(old.next().expect("peeked"));
                }
                let st = match old.peek() {
                    Some((oid, _)) if *oid == u.id => old.next().expect("peeked").1,
                    _ => {
                        is_new[i] = true;
                        Box::default()
                    }
                };
                self.ids.push(u.id);
                self.vis.push(st);
            }
            gone.extend(old);
        }
        (is_new, gone)
    }
}

fn default_fx() -> &'static UnitFxInfo {
    static DEFAULT_FX: std::sync::OnceLock<UnitFxInfo> = std::sync::OnceLock::new();
    DEFAULT_FX.get_or_init(UnitFxInfo::default)
}

/// Render-only "living battlefield" state attached to `play::UnitMeshCache`.
#[derive(Default)]
pub struct LivingBattlefield {
    assets: Arc<Vec<UnitRenderAssets>>,
    asset_index: Arc<HashMap<String, usize>>,
    proj_meshes: Arc<BTreeMap<String, ProjMesh>>,
    /// Phase 159: the Aeon build pool mesh ([`crate::aeon_pool::KEY`] in `proj_meshes`) carries
    /// the install's textures (else the procedural silver pool).
    pool_textured: bool,
    icon_names: Arc<BTreeMap<String, String>>,
    icon_atlas: Option<Arc<crate::scene::StrategicIconAtlas>>,
    effects: Arc<crate::effects::EffectLibrary>,
    frame: std::cell::RefCell<LivingFrame>,
    /// Lazily created persistent pool for per-frame pose sampling.
    pose_pool: std::sync::OnceLock<Arc<crate::jobs::WorkerPool>>,
    /// Phase 76: the water path draws wake ribbons, so ships only throw bow spray particles
    /// (the stern puff trail of the pre-Phase-76 water is left out).
    ribbon_wakes: std::cell::Cell<bool>,
    /// Phase 181: camera metrics for Phase 140 projectile / trail / beam pixel floors.
    view_metrics: std::cell::Cell<ViewMetrics>,
    /// Phase 219: FA's tarmac data (blueprint entries and terrain variants) of this install.
    tarmac_rules: Arc<crate::tarmacs::TarmacRules>,
    /// Phase 220: FA's shield textures and meshes (`None` without an install).
    shield_assets: Option<Arc<crate::shield_fx::ShieldAssets>>,
}

impl Clone for LivingBattlefield {
    fn clone(&self) -> Self {
        Self {
            assets: Arc::clone(&self.assets),
            asset_index: Arc::clone(&self.asset_index),
            proj_meshes: Arc::clone(&self.proj_meshes),
            pool_textured: self.pool_textured,
            icon_names: Arc::clone(&self.icon_names),
            icon_atlas: self.icon_atlas.clone(),
            effects: Arc::clone(&self.effects),
            frame: std::cell::RefCell::new(LivingFrame::default()),
            pose_pool: self.pose_pool.clone(),
            ribbon_wakes: std::cell::Cell::new(self.ribbon_wakes.get()),
            view_metrics: std::cell::Cell::new(self.view_metrics.get()),
            tarmac_rules: Arc::clone(&self.tarmac_rules),
            shield_assets: self.shield_assets.clone(),
        }
    }
}

impl std::fmt::Debug for LivingBattlefield {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LivingBattlefield")
            .field("unit_types", &self.assets.len())
            .field("rigged", &self.rigged_count())
            .field("lod_chains", &self.assets.iter().filter(|a| !a.lods.is_empty()).count())
            .field("projectile_meshes", &self.proj_meshes.len())
            .field("icon_atlas", &self.icon_atlas.is_some())
            .finish()
    }
}

/// Phase 77: archive paths `(mesh, albedo, spec-team)` of LOD `level` (>= 1) of unit `id`:
/// the blueprint's names (bare names live in the unit folder) or FA's `<id>_lod<N>*` naming.
fn unit_lod_paths(id: &str, level: usize, spec: Option<&crate::scene::MeshLodSpec>) -> (String, String, String) {
    let l = id.to_ascii_lowercase();
    let named = |p: Option<&String>| {
        p.map(|p| if p.contains('/') { lc_norm(p) } else { format!("units/{l}/{}", p.to_ascii_lowercase()) })
    };
    (
        named(spec.and_then(|s| s.mesh.as_ref())).unwrap_or_else(|| format!("units/{l}/{l}_lod{level}.scm")),
        named(spec.and_then(|s| s.albedo.as_ref())).unwrap_or_else(|| format!("units/{l}/{l}_lod{level}_albedo.dds")),
        named(spec.and_then(|s| s.specular.as_ref()))
            .unwrap_or_else(|| format!("units/{l}/{l}_lod{level}_specteam.dds")),
    )
}

fn lc_norm(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

/// `projectiles/<dir>/<name>_proj.bp` -> (`projectiles/<dir>/`, `<name>`), lower-case.
fn projectile_dir_and_name(id: &str) -> Option<(String, String)> {
    let p = lc_norm(id);
    let (dir, file) = p.rsplit_once('/')?;
    let name = file.strip_suffix("_proj.bp")?;
    Some((format!("{dir}/"), name.to_string()))
}

/// Phase 159: FA's Aeon build pool (`AeonBuildEffect01` from `effects.scd`, raw scale: FA sets
/// the pool's scale per build) and whether it is textured; the procedural silver pool
/// ([`crate::aeon_pool::procedural_mesh`]) without an install or when the mesh is missing.
fn load_aeon_pool_mesh(game_dir: Option<&Path>) -> (ProjMesh, bool) {
    use crate::aeon_pool::{ALBEDO, MESH, SPECTEAM};
    let fa = game_dir.and_then(|gd| {
        let scd = crate::scd::gamedata_dir(gd).join("effects.scd");
        let files: BTreeMap<String, Vec<u8>> =
            crate::scd::read_scd_matching(&scd, |n| [MESH, ALBEDO, SPECTEAM].contains(&lc_norm(n).as_str()))
                .ok()?
                .into_iter()
                .map(|(k, b)| (lc_norm(&k), b))
                .collect();
        let scm = ScmMesh::parse(files.get(MESH)?).ok()?;
        let b = scm.bounds?;
        if scm.vertices.is_empty() || scm.indices.is_empty() {
            return None;
        }
        let tex_max = crate::low_end::RenderProfile::current().max_mesh_texture();
        let decode = |k: &str| files.get(k).and_then(|b| crate::dds_decode::decode_dds_rgba8_max(b, tex_max).ok());
        let spec = decode(SPECTEAM);
        // `AeonBuildPuddlePS` lights the albedo at 0.6 × the unit light (baked in here, in the
        // gamma space FA lights in); no team colour on the pool (a zero team mask).
        let albedo = decode(ALBEDO).map(|mut a| {
            for px in a.pixels.as_chunks_mut::<4>().0 {
                for c in &mut px[..3] {
                    *c = (f32::from(*c) * crate::aeon_pool::LIGHT_FACTOR).round() as u8;
                }
                px[3] = 0;
            }
            a
        })?;
        Some(ProjMesh {
            vertices: scm
                .vertices
                .iter()
                .map(|v| crate::scene::GpuVertex {
                    position: v.position,
                    normal: normalize3(v.normal),
                    uv: v.uv0,
                    color: [1.0, 1.0, 1.0, 0.0],
                })
                .collect(),
            indices: scm.indices.iter().map(|&i| u32::from(i)).collect(),
            albedo: Some(albedo),
            spec_glow: spec.as_ref().map(crate::dds_decode::SpecGlowMap::from_spec_team),
            length: (b.max[2] - b.min[2]).abs().max(1e-3),
        })
    });
    match fa {
        Some(m) => (m, true),
        None => {
            let (vertices, indices) = crate::aeon_pool::procedural_mesh();
            (ProjMesh { vertices, indices, albedo: None, spec_glow: None, length: 1.54 }, false)
        }
    }
}

/// Builds projectile mesh templates for every `ProjectileId` that ships a `_lod0.scm` directly
/// or via `Display.MeshBlueprint` (resolving across `projectiles.scd` and `meshes.scd`, and
/// loading `*_SpecTeam.dds` so shells & warheads carry their FA emissive glow).
fn load_projectile_meshes(game_dir: &Path, ids: &BTreeSet<String>, threads: usize) -> BTreeMap<String, ProjMesh> {
    let mut bp_wanted = BTreeSet::new();
    for id in ids {
        if let Some((dir, name)) = projectile_dir_and_name(id) {
            bp_wanted.insert(format!("{dir}{name}_proj.bp"));
        }
    }
    if bp_wanted.is_empty() {
        return BTreeMap::new();
    }
    let gamedata = crate::scd::gamedata_dir(game_dir);
    let proj_scd = gamedata.join("projectiles.scd");
    let meshes_scd = gamedata.join("meshes.scd");

    // Pass 1: read all `*_proj.bp` to discover `UniformScale` and `Display.MeshBlueprint` stems.
    let bp_files: BTreeMap<String, Vec<u8>> =
        crate::scd::read_scd_matching(&proj_scd, |n| bp_wanted.contains(&lc_norm(n)))
            .map(|v| v.into_iter().map(|(k, b)| (lc_norm(&k), b)).collect())
            .unwrap_or_default();

    struct ProjSpec {
        name: String,
        scale: f32,
        direct_stem: String,
        mbp_stem: Option<String>,
        mbp_path: Option<String>,
    }
    let mut specs = Vec::with_capacity(ids.len());
    let mut asset_wanted = BTreeSet::new();
    let mut mesh_bp_wanted = BTreeSet::new();
    for id in ids {
        let Some((dir, name)) = projectile_dir_and_name(id) else {
            continue;
        };
        let direct_stem = format!("{dir}{name}");
        let info = bp_files
            .get(&format!("{direct_stem}_proj.bp"))
            .and_then(|b| crate::scene::parse_projectile_blueprint(&String::from_utf8_lossy(b)).ok())
            .map(|bp| crate::scene::parse_projectile_display_info(&bp));
        let scale = info.as_ref().map(|i| i.uniform_scale).unwrap_or(0.1);
        let mbp_path = info.as_ref().and_then(|i| i.mesh_blueprint.clone());
        let mbp_stem = mbp_path.as_deref().and_then(|p| p.strip_suffix("_mesh.bp")).map(str::to_string);
        for suffix in ["_lod0.scm", "_albedo.dds", "_specteam.dds"] {
            asset_wanted.insert(format!("{direct_stem}{suffix}"));
            if let Some(ref ms) = mbp_stem {
                asset_wanted.insert(format!("{ms}{suffix}"));
            }
        }
        if let Some(ref mp) = mbp_path {
            mesh_bp_wanted.insert(mp.clone());
        }
        // A mesh file beside a blueprint that names no mesh is not drawn (FA: `AAAFizz01`).
        if info.as_ref().is_some_and(|i| !i.has_mesh) {
            continue;
        }
        specs.push(ProjSpec { name, scale, direct_stem, mbp_stem, mbp_path });
    }

    // Pass 2: read matching meshes/textures (+ explicit `_mesh.bp`) from `projectiles.scd` and
    // fallback `meshes.scd`.
    let mut files: BTreeMap<String, Vec<u8>> = crate::scd::read_scd_matching(&proj_scd, |n| {
        let ln = lc_norm(n);
        asset_wanted.contains(&ln) || mesh_bp_wanted.contains(&ln)
    })
    .map(|v| v.into_iter().map(|(k, b)| (lc_norm(&k), b)).collect())
    .unwrap_or_default();

    // Parse any explicit `_mesh.bp` to gather referenced mesh/albedo/spec paths.
    type MeshBpPaths = (Option<String>, Option<String>, Option<String>);
    let mut explicit_paths: BTreeMap<String, MeshBpPaths> = BTreeMap::new();
    for mp in &mesh_bp_wanted {
        if let Some(bytes) = files.get(mp)
            && let Ok(bp) = crate::blueprint::parse_blueprint(&String::from_utf8_lossy(bytes).replacen(
                "MeshBlueprint",
                "UnitBlueprint",
                1,
            ))
            && let Some(lod0) = bp.get("LODs").and_then(|l| l.table_list().into_iter().next())
        {
            let m = lod0.get_str("MeshName").map(lc_norm);
            let a = lod0.get_str("AlbedoName").map(lc_norm);
            let s = lod0.get_str("SpecularName").map(lc_norm);
            for p in [&m, &a, &s].into_iter().flatten() {
                asset_wanted.insert(p.clone());
            }
            explicit_paths.insert(mp.clone(), (m, a, s));
        }
    }
    let missing_assets: BTreeSet<String> = asset_wanted.iter().filter(|p| !files.contains_key(*p)).cloned().collect();
    if !missing_assets.is_empty()
        && meshes_scd.is_file()
        && let Ok(found) = crate::scd::read_scd_matching(&meshes_scd, |n| missing_assets.contains(&lc_norm(n)))
    {
        for (k, b) in found {
            files.entry(lc_norm(&k)).or_insert(b);
        }
    }
    let missing_proj_assets: BTreeSet<String> =
        asset_wanted.iter().filter(|p| !files.contains_key(*p)).cloned().collect();
    if !missing_proj_assets.is_empty()
        && let Ok(found) = crate::scd::read_scd_matching(&proj_scd, |n| missing_proj_assets.contains(&lc_norm(n)))
    {
        for (k, b) in found {
            files.entry(lc_norm(&k)).or_insert(b);
        }
    }

    par_map_ordered(&specs, threads, |_, sp| {
        let (scm_key, alb_key, spec_key) = if let Some(ref mp) = sp.mbp_path
            && let Some((m, a, s)) = explicit_paths.get(mp)
            && m.as_deref().is_some_and(|k| files.contains_key(k))
        {
            (m.clone()?, a.clone(), s.clone())
        } else if files.contains_key(&format!("{}_lod0.scm", sp.direct_stem)) {
            (
                format!("{}_lod0.scm", sp.direct_stem),
                Some(format!("{}_albedo.dds", sp.direct_stem)),
                Some(format!("{}_specteam.dds", sp.direct_stem)),
            )
        } else if let Some(ref ms) = sp.mbp_stem
            && files.contains_key(&format!("{ms}_lod0.scm"))
        {
            (format!("{ms}_lod0.scm"), Some(format!("{ms}_albedo.dds")), Some(format!("{ms}_specteam.dds")))
        } else {
            return None;
        };
        let scm = ScmMesh::parse(files.get(&scm_key)?).ok()?;
        if scm.vertices.is_empty() || scm.indices.is_empty() {
            return None;
        }
        let s = sp.scale;
        let b = scm.bounds?;
        let vertices: Vec<crate::scene::GpuVertex> = scm
            .vertices
            .iter()
            .map(|v| crate::scene::GpuVertex {
                position: [v.position[0] * s, v.position[1] * s, v.position[2] * s],
                normal: normalize3(v.normal),
                uv: v.uv0,
                color: [1.0, 1.0, 1.0, 0.0],
            })
            .collect();
        let spec_tex =
            spec_key.as_deref().and_then(|k| files.get(k)).and_then(|b| crate::dds_decode::decode_dds_rgba8(b).ok());
        let spec_glow = spec_tex.as_ref().map(crate::dds_decode::SpecGlowMap::from_spec_team);
        let albedo = alb_key
            .as_deref()
            .and_then(|k| files.get(k))
            .and_then(|b| crate::dds_decode::decode_dds_rgba8(b).ok())
            .map(|a| crate::scene::pack_albedo_team_mask(a, spec_tex.as_ref()));
        let mesh = ProjMesh {
            vertices,
            indices: scm.indices.iter().map(|&i| u32::from(i)).collect(),
            albedo,
            spec_glow,
            length: ((b.max[2] - b.min[2]).abs() * s).max(1e-3),
        };
        Some((format!("{PROJ_PREFIX}{}", sp.name), mesh))
    })
    .into_iter()
    .flatten()
    .collect()
}

/// Phase 151: unit folders (`units/<id>`) whose `<id>_script.lua` plays
/// `Display.AnimationIdle` (FA's unit classes never do; stock FA: XRC1101).
fn unit_scripts_playing_idle(units_scd: &std::path::Path, unit_dirs: &BTreeSet<String>) -> BTreeSet<String> {
    crate::scd::read_scd_matching(units_scd, |n| {
        let ln = lc_norm(n);
        ln.ends_with("_script.lua") && ln.rsplit_once('/').is_some_and(|(d, _)| unit_dirs.contains(&format!("{d}/")))
    })
    .unwrap_or_default()
    .into_iter()
    .filter(|(_, b)| script_plays_idle(&String::from_utf8_lossy(b)))
    .filter_map(|(k, _)| lc_norm(&k).rsplit_once('/').map(|(d, _)| d.to_string()))
    .collect()
}

/// Phase 151: an FA unit script that starts its blueprint idle clip
/// (`PlayAnim(...Display.AnimationIdle...)`).
fn script_plays_idle(src: &str) -> bool {
    src.lines().any(|l| {
        let l = l.split("--").next().unwrap_or("").split('#').next().unwrap_or("");
        l.contains("PlayAnim") && l.contains("AnimationIdle")
    })
}

/// Collects all `.sca` paths referenced by `info` into `out`.
fn collect_display_anim_paths(info: &crate::scene::UnitDisplayInfo, out: &mut BTreeSet<String>) {
    for p in [
        &info.walk_anim,
        &info.idle_anim,
        &info.build_anim,
        &info.open_anim,
        &info.perm_open_anim,
        &info.upgrade_anim,
        &info.activate_anim,
        &info.finish_build_anim,
        &info.land_anim,
        &info.takeoff_anim,
        &info.fire_anim,
        &info.reload_anim,
        &info.water_anim,
        &info.surface_anim,
        &info.looping_anim,
    ]
    .into_iter()
    .flatten()
    {
        out.insert(lc_norm(p));
    }
    for d in &info.death_anims {
        out.insert(lc_norm(&d.path));
    }
    for w in &info.weapons {
        for p in [&w.unpack_anim, &w.fire_anim, &w.reload_anim].into_iter().flatten() {
            out.insert(lc_norm(p));
        }
    }
}

/// Phase 161: what kind of unit a work / door / upgrade clip is chosen for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WorkClipHost {
    /// FA `FactoryUnit` subclass (land, air and naval factories, structure roles).
    structure_factory: bool,
    /// Mobile factory (`TMobileFactoryUnit`, the Fatboy).
    mobile_factory: bool,
    /// Engineer, commander or engineering station.
    builder: bool,
    /// Air transport (opens its bay once).
    transport: bool,
    /// Any structure.
    structure: bool,
}

/// Phase 161: the work, door and upgrade clips (normalised `.sca` paths, best first) a unit
/// plays, read from its blueprint as FA's Lua unit classes play them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct WorkClipChoice {
    /// Clips for building / working, with `true` = loop while building, `false` = play once and
    /// reverse when done.
    work: Vec<(String, bool)>,
    /// Clips played after each produced unit (factory doors / launch platform).
    door: Vec<String>,
    /// Clips scrubbed by upgrade progress.
    upgrade: Vec<String>,
}

/// Phase 161: chooses the work / door / upgrade clips the way FA's Lua plays them.
///
/// - Structure factories (`FactoryUnit`) loop `Display.AnimationBuild` while building: only the
///   Cybran land and air factory classes (`CLandFactoryUnit` / `CAirFactoryUnit.StartBuildFx`)
///   do that, and only Cybran land and air factory blueprints have the key. UEF, Aeon and
///   Seraphim factories play no skeletal clip while building: FA shows the build only through
///   effects (UEF beams, Aeon pool, Seraphim spinner); UEF air and naval arms are script sliders
///   with no `.sca`. Apart from death clips, their folders hold only the upgrade clip (`ueb0101_aupgrade.sca`,
///   `uab0101_aopen.sca`, `xsb0101_aupgrade.sca`), so they get no work clip on purpose: any of
///   those would show the next tier while the factory builds a tank.
/// - Stand-in: Cybran naval factories (`CSeaFactoryUnit`) slide `Right_Arm*` in their unit
///   scripts (`MovingArmsThread`) and do not name a clip, but their folders ship an unreferenced
///   `*_abuild.sca` that moves the same arm bones. It is the nearest FA clip to the scripted
///   motion, so a factory without `AnimationBuild` loops its folder `*_abuild*.sca`.
/// - Megalith eggs (`CConstructionEggUnit`, run here as structure factories) play
///   `AnimationOpen` once to release their unit; a structure factory with no build clip plays
///   `AnimationOpen` once. No stock `FactoryUnit` blueprint has that key, so only eggs use it.
/// - Mobile factories (`TMobileFactoryUnit`, the Fatboy) play `AnimationBuild` once forward
///   when they start building and back when they stop, as do engineers and commanders
///   (`ConstructionUnit.BuildingOpenAnim`). Builders without the key fall back to
///   `AnimationOpen` (Cybran engineering stations). Phase 218: the folder `*_aconstruct*.sca`
///   fallback is gone (FA never plays URL0105's).
/// - Doors: `FactoryUnit.FinishBuildThread` plays only `Display.AnimationFinishBuildLand`. No
///   folder fallback: the `*_aopen.sca` in factory folders is the upgrade clip (Aeon and Cybran
///   `AnimationUpgrade`) or unused (`urb0301_aopen.sca`), and FA never plays it per unit.
/// - Upgrade: `StructureUnit.UpgradingState` scrubs only `Display.AnimationUpgrade`.
fn choose_work_clips(
    info: &crate::scene::UnitDisplayInfo,
    folder_scas: &[String],
    host: WorkClipHost,
) -> WorkClipChoice {
    let bp = |p: &Option<String>| p.as_deref().map(lc_norm);
    let folder = |needle: &str| {
        folder_scas.iter().find(|p| p.rsplit('/').next().unwrap_or(p).contains(needle)).map(|p| lc_norm(p))
    };
    let build = bp(&info.build_anim);
    let open = bp(&info.open_anim);

    let work: Vec<(String, bool)> = if host.transport {
        build.into_iter().map(|c| (c, false)).collect()
    } else if host.structure_factory {
        match build.or_else(|| folder("_abuild")) {
            Some(c) => vec![(c, true)],
            None => open.into_iter().map(|c| (c, false)).collect(),
        }
    } else if host.mobile_factory || host.builder {
        // Phase 218: no folder `*_aconstruct*.sca` (URL0105's): FA's `ConstructionUnit` plays
        // only `Display.AnimationBuild`.
        [build, open].into_iter().flatten().map(|c| (c, false)).collect()
    } else if host.structure {
        open.into_iter().map(|c| (c, false)).collect()
    } else {
        Vec::new()
    };
    let door = if host.structure_factory || host.mobile_factory {
        bp(&info.finish_build_anim).into_iter().collect()
    } else {
        Vec::new()
    };
    let upgrade = bp(&info.upgrade_anim).into_iter().collect();
    WorkClipChoice { work, door, upgrade }
}

/// Shared Phase 61 rig + FX builder used by both [`LivingBattlefield::load`] and `farust anim --coverage`.
#[allow(clippy::too_many_arguments)]
fn build_unit_rig_and_fx(
    utype: &crate::skirmish::UnitType,
    scm: &ScmMesh,
    norm_offset: [f32; 3],
    norm_scale: f32,
    span_raw: f32,
    info: Option<&crate::scene::UnitDisplayInfo>,
    anims: &BTreeMap<String, crate::sca::ScaAnimation>,
    folder_scas: &[String],
    script_plays_idle: bool,
    proj_key: &dyn Fn(&Option<String>) -> Option<String>,
    name_rules: bool,
) -> (crate::sca::UnitRig, UnitFxInfo, f32) {
    use crate::flowfield::NavDomain;
    let names: Vec<&str> = scm.bones.iter().map(|b| b.name.as_str()).collect();
    let clip_path = |p: &str| {
        let a = anims.get(&lc_norm(p))?;
        crate::sca::AnimClip::new(a.clone(), &names)
    };
    let clip_opt = |p: &Option<String>| clip_path(p.as_deref()?);
    let folder_clip = |needles: &[&str]| -> Option<crate::sca::AnimClip> {
        folder_scas
            .iter()
            .find(|p| {
                let base = p.rsplit('/').next().unwrap_or(p);
                needles.iter().any(|n| base.contains(n))
            })
            .and_then(|p| clip_path(p))
    };

    let mut rig = crate::sca::UnitRig::new(scm.bones.clone(), norm_offset, norm_scale);
    let mut fx = UnitFxInfo::default();
    let is_factory = utype.role.is_factory() || utype.ext.mobile_factory;
    let is_builder =
        utype.role.is_builder() || utype.role == crate::skirmish::Role::EngStation || utype.ext.mobile_builder;
    let is_transport = utype.ext.transport.is_some();
    let is_staging = utype.ext.staging.is_some();
    let is_air = utype.domain == NavDomain::Air;
    let is_mobile = !utype.role.is_structure();
    // Phase 210: bones move by their name only on content units (FA units: by script / clip).
    // Phase 212: content units declare their motion too (`FARUST_CONTENT_NAME_RULES=1`: back on).
    let by_name = utype.ext.content_art.is_some() && name_rules;
    fx.is_factory = is_factory;
    fx.is_builder = is_builder;
    fx.is_transport = is_transport;
    fx.is_staging = is_staging;

    let lod_cutoff = match info {
        Some(inf) => {
            rig.walk = clip_opt(&inf.walk_anim);
            // Phase 151: FA's unit classes never play `Display.AnimationIdle` (WalkingLandUnit
            // keeps `IdleAnim = false`); only a unit script that plays it does (stock FA:
            // XRC1101). Stray folder `*_aidle*.sca` clips are never played.
            rig.idle = clip_opt(&inf.idle_anim).filter(|_| script_plays_idle);
            rig.walk_rate = (inf.max_speed / inf.walk_rate).clamp(0.2, 4.0);
            rig.walk_stride = inf.walk_rate * norm_scale / inf.uniform_scale.max(1e-3);
            // Phase 217: the clips that load, with FA's weight and rate range alongside.
            (rig.death, fx.death.anims) = inf
                .death_anims
                .iter()
                .filter_map(|d| {
                    let w =
                        crate::death_fx::AnimChoice { weight: d.weight, rate_min: d.rate_min, rate_max: d.rate_max };
                    Some((crate::sca::OneShotClip { clip: clip_path(&d.path)?, rate: d.rate }, w))
                })
                .unzip();
            fx.death.bp = inf.death.clone();

            // Work, door & upgrade clips, chosen from the blueprint as FA plays them (Phase 161,
            // see `choose_work_clips`); the first candidate whose bones resolve wins.
            let host = WorkClipHost {
                structure_factory: utype.role.is_factory() && !utype.ext.mobile_factory,
                mobile_factory: utype.ext.mobile_factory,
                builder: is_builder,
                transport: is_transport,
                structure: utype.role.is_structure(),
            };
            let choice = choose_work_clips(inf, folder_scas, host);
            rig.work = choice.work.iter().find_map(|(p, looping)| Some((clip_path(p)?, *looping)));
            if is_factory {
                rig.door = choice.door.iter().find_map(|p| clip_path(p));
            }
            rig.upgrade = choice.upgrade.iter().find_map(|p| clip_path(p));
            fx.upgrade_hides_new = inf.upgrade_anim.is_some() || rig.upgrade.is_some();
            let open_clip = clip_opt(&inf.open_anim);
            // Phase 218: an FA unit plays only the clips its blueprint keys and scripts name
            // (`farust anim --coverage --keys`): its `AnimationActivate` loops only where a
            // script loops it (idle life sets it), and no folder clip stands in.
            let fa_unit = utype.ext.content_art.is_none();
            rig.activate = if fa_unit {
                None
            } else {
                clip_opt(&inf.activate_anim).or_else(|| {
                    (utype.role.is_structure() && !is_factory)
                        .then(|| folder_clip(&["_apump", "_aactivate", "_aloop"]))
                        .flatten()
                })
            };

            // Weapon firing, unpack, and reload clips.
            let fire_clip = clip_opt(&inf.fire_anim)
                .or_else(|| inf.weapons.iter().find_map(|w| clip_opt(&w.fire_anim)))
                .or_else(|| if fa_unit { None } else { folder_clip(&["_afire", "_attack"]) });
            rig.fire = fire_clip.map(|clip| crate::sca::OneShotClip { clip, rate: 1.0 });
            // Phase 218: the unpack clip with its weapon's blueprint slot (the sim weapon whose
            // unpack progress drives it).
            if let Some((slot, c, w)) =
                inf.weapons.iter().enumerate().find_map(|(i, w)| Some((i, clip_opt(&w.unpack_anim)?, w)))
            {
                rig.weapon_unpack = Some((c, w.unpack_rate));
                fx.unpack_slot = u8::try_from(slot).ok();
                fx.unpack_repack_secs = w.repack_secs;
            }
            rig.reload = clip_opt(&inf.reload_anim)
                .or_else(|| inf.weapons.iter().find_map(|w| clip_opt(&w.reload_anim)))
                .or_else(|| folder_clip(&["_areload", "_aload"]));

            // Air takeoff, landing & transport bay open clips.
            if is_air {
                if let Some(p) = &inf.land_anim {
                    if let Some(c) = clip_path(p) {
                        let rev = p.to_ascii_lowercase().contains("takeoff");
                        rig.land = Some((c, rev));
                    }
                } else if let Some(c) = folder_clip(&["_aland"]) {
                    rig.land = Some((c, false));
                }
                rig.takeoff = clip_opt(&inf.takeoff_anim).or_else(|| folder_clip(&["_atakeoff"]));
                // Phase 218: no FA transport opens to load (`AnimationPermOpen` is held open by
                // idle life, URA0104's held `AnimationOpen` is waived); content transports do.
                if is_transport && !fa_unit {
                    rig.transport_open = open_clip
                        .or_else(|| clip_opt(&inf.perm_open_anim))
                        .or_else(|| folder_clip(&["_aopen", "_aunfold"]));
                }
            }

            // Amphibious water transition clip (`AnimationWater`, e.g. `*_awheels.sca`).
            rig.water = clip_opt(&inf.water_anim).or_else(|| {
                (utype.domain == NavDomain::Amphibious).then(|| folder_clip(&["_awheels", "_aswim"])).flatten()
            });

            // Weapon aim/recoil/muzzle bones & build bones.
            crate::scene::apply_weapon_bones(&mut rig, &inf.weapons, span_raw);
            // Phase 194: per-weapon aim data (own speeds / FA manipulator limits / bind
            // facing, matched to the sim weapon by turret bone or label).
            fx.weapon_aim =
                inf.weapons
                    .iter()
                    .enumerate()
                    .take(crate::sca::MAX_WEAPON_AIM)
                    .map(|(wi, w)| {
                        let sim_idx = utype.weapons.iter().position(|sw| {
                            sw.turret_yaw_bone
                                .as_deref()
                                .is_some_and(|b| w.yaw_bone.as_deref().is_some_and(|wb| wb.eq_ignore_ascii_case(b)))
                                || sw.turret_pitch_bone.as_deref().is_some_and(|b| {
                                    w.pitch_bone.as_deref().is_some_and(|wb| wb.eq_ignore_ascii_case(b))
                                })
                                || (!w.label.is_empty() && sw.label.eq_ignore_ascii_case(&w.label))
                        });
                        let sw = sim_idx.and_then(|i| utype.weapons.get(i));
                        WeaponAimFx {
                            yaw_bone: w.yaw_bone.clone(),
                            pitch_bone: w.pitch_bone.clone(),
                            bind_yaw: rig.weapon_bind_yaw(wi).unwrap_or(0.0),
                            yaw_center: w.yaw_center_deg.to_radians(),
                            yaw_range: w.yaw_range_deg.to_radians(),
                            pitch_center: w.pitch_center_deg.to_radians(),
                            pitch_range: w.pitch_range_deg.to_radians(),
                            yaw_speed: w.yaw_speed_deg.clamp(5.0, 720.0).to_radians(),
                            pitch_speed: w.pitch_speed_deg.clamp(5.0, 720.0).to_radians(),
                            splash: w.splash,
                            sim_idx,
                            // No sim counterpart (content rigs, defence turrets): fall back to
                            // tracking the unit's target like the old unit-wide aim did.
                            anti_air: sw.is_none_or(|s| s.anti_air),
                            anti_surface: sw.is_none_or(|s| s.anti_surface),
                            naval_only: sw.is_some_and(|s| s.naval_only),
                            sub_only: sw.is_some_and(|s| s.sub_only),
                        }
                    })
                    .collect();
            let build_refs: Vec<&str> = inf.build_effect_bones.iter().map(String::as_str).collect();
            rig.set_build_bones(&build_refs, inf.build_attach_bone.as_deref());
            // Fallback build effect bone for builders without explicit `BuildEffectBones` (e.g. UAL0105).
            if (is_builder || is_factory) && rig.controls.build_effect_bones.is_empty() {
                for (bi, b) in rig.bones.iter().enumerate() {
                    let bl = b.name.to_ascii_lowercase();
                    if bl.contains("muzzle") || bl.contains("build") || bl.contains("refpoint") {
                        rig.controls.build_effect_bones.push(bi);
                        if rig.controls.build_effect_bones.len() >= 2 {
                            break;
                        }
                    }
                }
            }

            let ws = &inf.weapons;
            let deg_max = |f: fn(&crate::scene::WeaponDisplayInfo) -> f32, d: f32| {
                ws.iter().map(f).fold(None, |m: Option<f32>, v| Some(m.map_or(v, |m| m.max(v)))).unwrap_or(d)
            };
            // Phase 193: FA turrets pitch over `TurretPitch ± TurretPitchRange` (T3 artillery
            // 30 ± 45 reaches 75°, not 45°).
            fx.max_pitch =
                deg_max(|w| w.pitch_center_deg.max(0.0) + w.pitch_range_deg, 70.0).clamp(5.0, 89.0).to_radians();
            fx.yaw_speed = deg_max(|w| w.yaw_speed_deg, 90.0).clamp(30.0, 360.0).to_radians();
            fx.pitch_speed = deg_max(|w| w.pitch_speed_deg, 60.0).clamp(20.0, 360.0).to_radians();
            fx.indirect = ws.iter().any(|w| w.splash);
            fx.shell_proj = ws.iter().filter(|w| w.splash).chain(ws.iter()).find_map(|w| proj_key(&w.projectile_id));
            fx.missile_proj = ws
                .iter()
                .filter(|w| w.projectile_id.as_deref().is_some_and(|p| p.contains("missile") || p.contains("nuke")))
                .find_map(|w| proj_key(&w.projectile_id));
            if crate::effects::per_weapon_fx(&utype.id) {
                fx.slot_proj = ws.iter().map(|w| proj_key(&w.projectile_id)).collect();
            }
            fx.is_sub = utype.ext.categories.iter().any(|c| c == "SUBMERSIBLE");
            fx.personal_shield = inf.personal_shield;
            fx.shield_visuals = inf.shield_visuals.clone();
            fx.bank_factor = if inf.bank_factor > 0.0 { inf.bank_factor } else { 2.0 };
            fx.winged = inf.winged;
            fx.contrail = inf.winged && (inf.max_airspeed >= 14.0 || utype.tier >= 2);
            fx.build_rate = inf.build_rate.clamp(0.25, 10.0);
            fx.seabed_bubbles = inf.seabed_bubbles;
            if let Some(rr) = ws
                .iter()
                .filter(|w| w.recoil_return_speed > 0.01 && w.recoil_distance.abs() > 0.01)
                .map(|w| (w.recoil_distance.abs() / w.recoil_return_speed).clamp(0.18, 1.4))
                .next()
            {
                fx.recoil_return_secs = rr;
            }

            // Tracked units move by scrolling the tread texture (`Mesh.LODs.Scrolling`); their
            // `Wheel_*` bones are dust emitter points (UEL0401), not geometry to spin.
            let is_land_vehicle = is_mobile
                && !is_air
                && utype.domain != NavDomain::Naval
                && rig.walk.is_none()
                && !inf.has_hover_fx
                && !inf.has_treads;
            // Phase 192: FA factories without a door clip never move while building (Phase 161:
            // UEF / Aeon / Seraphim play no skeletal build clip; Cybran land / air / naval move
            // through their work clip, which already drives the same arm bones). The Phase 61
            // name heuristic swung rings, pods, pads and those same arms a second time on every
            // production cycle. Content factories keep the heuristic (their art has no FA
            // counterpart to check against).
            let factory_doors = is_factory && utype.ext.content_art.is_some();
            rig.detect_procedural_bones(
                is_air,
                fx.winged,
                factory_doors,
                is_transport || is_staging,
                is_land_vehicle,
                by_name,
            );

            fx.motion_kind = if !is_mobile {
                MotionAnimKind::Stationary
            } else if rig.walk.is_some() {
                MotionAnimKind::WalkClip
            } else if is_air {
                MotionAnimKind::FlightModel
            } else if utype.domain == NavDomain::Naval {
                MotionAnimKind::NavalModel
            } else if inf.has_hover_fx {
                MotionAnimKind::HoverModel
            } else if inf.has_treads || !rig.controls.wheel_bones.is_empty() || rig.water.is_some() {
                MotionAnimKind::TrackedWheeled
            } else {
                MotionAnimKind::None
            };
            inf.lod0_cutoff.clamp(60.0, 400.0)
        }
        None => {
            let is_land_vehicle = is_mobile && !is_air && utype.domain != NavDomain::Naval;
            // Phase 192: same FA factory-door rule as the `Some` branch above.
            let factory_doors = is_factory && utype.ext.content_art.is_some();
            rig.detect_procedural_bones(
                is_air,
                fx.winged,
                factory_doors,
                is_transport || is_staging,
                is_land_vehicle,
                by_name,
            );
            fx.motion_kind = if !is_mobile {
                MotionAnimKind::Stationary
            } else if is_air {
                MotionAnimKind::FlightModel
            } else if utype.domain == NavDomain::Naval {
                MotionAnimKind::NavalModel
            } else {
                MotionAnimKind::None
            };
            150.0
        }
    };
    fx.death.bp.script = crate::death_fx::Script::of(&utype.id);
    if fx.death.bp.size[0] <= 0.0 {
        // Content units (and FA units without a blueprint here): the class and size from the
        // sim type, no FA wreck data (they keep the sim's wreck).
        let s = crate::sim::SCALE as f32;
        fx.death.bp.size = utype.size.map(|v| v as f32 / s);
        fx.death.bp.class = if utype.role == crate::skirmish::Role::Commander {
            crate::death_fx::DeathClass::Commander
        } else if !is_mobile {
            crate::death_fx::DeathClass::Structure
        } else if is_air {
            crate::death_fx::DeathClass::Air
        } else if utype.domain == NavDomain::Naval {
            crate::death_fx::DeathClass::Sea
        } else {
            crate::death_fx::DeathClass::Mobile
        };
        fx.death.bp.wreck = true;
        fx.death.bp.wreck_layers = crate::death_fx::layer::LAND | crate::death_fx::layer::SEABED;
    }
    (rig, fx, lod_cutoff)
}

/// Phase 179: FA idle life extracted from the unit scripts, plus FA's `EffectTemplates`
/// (expands `IdleEffect.template`). Phase 210: every FA unit, mobile ones included (UES0201's
/// radar swing, URS0103's spinners); what moves on an FA unit is what its script moves.
#[derive(Debug, Default)]
struct FaIdle {
    lives: BTreeMap<String, crate::structure_idle::IdleLife>,
    /// Engine bones FA tilts in flight (`CreateThrustController`), with their script source.
    thrust: BTreeMap<String, Vec<(String, String)>>,
    templates: BTreeMap<String, Vec<String>>,
}

/// Phase 210: the FA unit ids of `catalog` the script extractor reads (every non-content type).
fn fa_script_ids(catalog: &crate::skirmish::Catalog) -> Vec<String> {
    catalog.types.iter().filter(|(_, t)| t.ext.content_art.is_none()).map(|(k, _)| k.clone()).collect()
}

impl FaIdle {
    fn load(game_dir: &Path, catalog: &crate::skirmish::Catalog) -> Self {
        if !crate::structure_idle::enabled() {
            return Self::default();
        }
        let (ex, templates) = crate::structure_idle::extract_fa_full(game_dir, &fa_script_ids(catalog));
        let thrust =
            ex.iter().filter(|(_, e)| !e.thrust.is_empty()).map(|(k, e)| (k.clone(), e.thrust.clone())).collect();
        let lives = ex.into_iter().filter(|(_, e)| !e.life.is_empty()).map(|(k, e)| (k, e.life)).collect();
        Self { lives, thrust, templates }
    }

    /// The idle life `utype` draws: its blueprint's `Display.IdleLife`, else the extraction.
    fn life_of<'a>(
        &'a self,
        id: &str,
        utype: &'a crate::skirmish::UnitType,
    ) -> Option<&'a crate::structure_idle::IdleLife> {
        if !crate::structure_idle::enabled() {
            return None;
        }
        utype.ext.idle_life.as_deref().or_else(|| self.lives.get(id))
    }

    /// Every emitter blueprint an idle effect of `catalog` may spawn.
    fn emitter_paths(&self, catalog: &crate::skirmish::Catalog) -> Vec<String> {
        let mut out = BTreeSet::new();
        for (id, t) in &catalog.types {
            let Some(life) = self.life_of(id, t) else { continue };
            for e in &life.effects {
                for off in [false, true] {
                    out.extend(crate::structure_idle::effect_emitters(e, &self.templates, off));
                }
            }
        }
        out.into_iter().collect()
    }
}

fn rig_names(scm: &ScmMesh) -> Vec<&str> {
    scm.bones.iter().map(|b| b.name.as_str()).collect()
}

/// Phase 212: whether content units still get the Phase 61 name rules (bones that spin,
/// roll or swing for their name). Off: every bundled content unit declares its motion
/// (`Display.IdleLife.Wheels` / `ClipOnly`, rotators), and with the rules on or off every one
/// draws the same motion (`farust anim --content-motions`). Developer switch
/// `FARUST_CONTENT_NAME_RULES=1` turns them back on for a before / after comparison.
pub fn content_name_rules() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_CONTENT_NAME_RULES").is_ok_and(|v| v.trim() == "1"))
}

/// Phase 212: one line per content unit with everything its rig moves by itself at run time
/// (motion model, wheel / spinner / door / gear / nacelle bones, idle bones), for
/// `farust anim --content-motions`. Two runs that differ only in `FARUST_CONTENT_NAME_RULES`
/// print the same lines when no content unit depends on its bone names.
pub fn content_motion_lines(catalog: &crate::skirmish::Catalog) -> Vec<String> {
    motion_lines(&content_unit_assets(catalog, &BTreeMap::new()))
}

fn motion_lines(assets: &[(String, UnitRenderAssets)]) -> Vec<String> {
    let mut out = Vec::new();
    for (id, a) in assets {
        let Some(rig) = a.rig.as_ref() else { continue };
        let n = |b: &usize| rig.bones.get(*b).map_or_else(|| "?".to_string(), |x| x.name.trim().to_string());
        let list = |v: &[usize]| {
            let mut v: Vec<String> = v.iter().map(n).collect();
            v.sort();
            v.join(",")
        };
        let c = &rig.controls;
        let mut doors: Vec<String> = c.door_bones.iter().map(|(b, s)| format!("{}:{s}", n(b))).collect();
        doors.sort();
        let mut idle: Vec<String> =
            c.idle_bones.iter().map(|ib| format!("{}:{:?}:{}", n(&ib.bone), ib.motion, ib.gate)).collect();
        idle.sort();
        out.push(format!(
            "{id} model={:?} wheels=[{}] spinners=[{}] doors=[{}] gear=[{}] nacelles=[{}] idle=[{}]",
            a.fx.motion_kind,
            list(&c.wheel_bones),
            list(&c.spinner_bones),
            doors.join(","),
            list(&c.gear_bones),
            list(&c.nacelle_bones),
            idle.join(";")
        ));
    }
    out.sort();
    out
}

/// Render assets of content-package units (rig from the package art's LOD0, normalised like
/// `play::UnitMeshCache`'s template). Phase 179 wired the structures that declare
/// `Display.IdleLife`; Phase 184 gives every content unit the FA rig path
/// ([`build_unit_rig_and_fx`]): its move / idle / fire / build / death clips, turret aim and
/// barrel recoil from the reserved bone names ([`crate::asset_import::reserved_bones`]), build
/// beams from `build_*`, and the motion model of its domain. Presentation only.
fn content_unit_assets(
    catalog: &crate::skirmish::Catalog,
    templates: &BTreeMap<String, Vec<String>>,
) -> Vec<(String, UnitRenderAssets)> {
    content_unit_assets_with(catalog, templates, content_name_rules())
}

/// [`content_unit_assets`] with the Phase 61 name rules on or off (Phase 212 comparison).
fn content_unit_assets_with(
    catalog: &crate::skirmish::Catalog,
    templates: &BTreeMap<String, Vec<String>>,
    name_rules: bool,
) -> Vec<(String, UnitRenderAssets)> {
    use crate::flowfield::NavDomain;
    let mut out = Vec::new();
    for (id, utype) in &catalog.types {
        let Some(art) = utype.ext.content_art.as_deref() else { continue };
        // Phase 212: `declared` may only declare wheels / clip-only bones (no idle runtime: the
        // unit keeps its plain idle clip); those apply even with idle life switched off.
        let declared = utype.ext.idle_life.as_deref();
        let life = declared.filter(|l| l.has_runtime()).filter(|_| crate::structure_idle::enabled());
        // Loaded per type and dropped after the rig is built: holding every unit's mesh and
        // clips at once doubled the content scene's peak heap (perf-budget).
        let Some(cu) =
            catalog.content_dirs.iter().find_map(|d| crate::asset_import::load_content_unit_rig(d, art).ok())
        else {
            continue;
        };
        let Some(scm) = cu.lods.first().map(|l| &l.0) else { continue };
        let Some(b) = scm.bounds else { continue };
        if scm.bones.is_empty() || scm.vertices.is_empty() {
            continue;
        }
        let span = (utype.size[0].max(utype.size[2]) as f32 / crate::sim::SCALE as f32).max(1.6);
        let (norm_offset, norm_scale) = normalization_for_bounds(b.min, b.max, span);
        let span_raw = raw_mesh_span(b.min, b.max);
        let max_speed = utype.speed_per_tick as f32 / crate::sim::SCALE as f32 * crate::sim::TICK_HZ as f32;
        // Phase 190: content land hover units (Lattice drones, Rustborn hopper) declare
        // `RULEUMT_Hover`; they used to be drawn as land units sitting on the ground.
        let hover = utype.motion.motion_kind == crate::skirmish::MotionKind::Hover;
        let motion_type = match utype.domain {
            NavDomain::Air => "RULEUMT_Air",
            NavDomain::Naval => "RULEUMT_Water",
            _ if utype.role.is_structure() => "RULEUMT_None",
            _ if hover => "RULEUMT_Hover",
            _ => "RULEUMT_Land",
        };
        // The move clip plays at its authored speed when the unit runs at `MaxSpeed`.
        let info = cu.display_info(max_speed, max_speed / norm_scale.max(1e-3), motion_type);
        let anims = cu.clip_library();
        // Structures with idle life play their idle clip only as that life says (Phase 179).
        let (rig, mut fx, _) = build_unit_rig_and_fx(
            utype,
            scm,
            norm_offset,
            norm_scale,
            span_raw,
            Some(&info),
            &anims,
            &[],
            life.is_none(),
            &|_| None,
            name_rules,
        );
        let mut rig = rig;
        match utype.domain {
            NavDomain::Air => fx.motion_kind = MotionAnimKind::FlightModel,
            NavDomain::Naval => fx.motion_kind = MotionAnimKind::NavalModel,
            // Phase 190: hover hulls ride the hover model (lift, bob, banking) even when they
            // have a move clip (the clip keeps playing from the sim's `moving` flag).
            _ if hover && !utype.role.is_structure() => fx.motion_kind = MotionAnimKind::HoverModel,
            _ if !utype.role.is_structure()
                && fx.motion_kind != MotionAnimKind::HoverModel
                && rig.controls.wheel_bones.is_empty()
                && ((name_rules && scm.bones.iter().any(|b| b.name.to_ascii_lowercase().starts_with("wheel_")))
                    || declared.is_some_and(|l| !l.wheels.is_empty())) =>
            {
                // Wheeled / tracked content units (`wheel_*` bones; Phase 212: the wheels their
                // `IdleLife.Wheels` declares) roll their wheels from speed and ride the suspension
                // model; the move clip keeps playing on top.
                let attach = rig.controls.transport_attach_bones.clone();
                rig.detect_procedural_bones(false, false, false, false, true, name_rules);
                rig.controls.transport_attach_bones = attach;
                if let Some(l) = declared {
                    rig.apply_declared_motion(l);
                }
                if !rig.controls.wheel_bones.is_empty() {
                    fx.motion_kind = MotionAnimKind::TrackedWheeled;
                }
            }
            _ => {}
        }
        // Phase 212: declared wheels / clip-only bones leave every name list.
        if let Some(l) = declared {
            rig.apply_declared_motion(l);
        }
        // Phase 188: `track_*` / `tread*` bones scroll their UVs with the track speed.
        rig.controls.tread_bones = crate::content_look::tread_controls(scm);
        let names = rig_names(scm);
        let clip = |k: &str| {
            let (_, a, _) = cu.clips.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(k))?;
            crate::sca::AnimClip::new(a.clone(), &names)
        };
        let (idle, idle_res) = match life {
            Some(life) => {
                // Raw mesh units per drawn metre (content art is fitted to the footprint).
                let mesh_per_m = scm.bounds.map_or(1.0, |b| {
                    let raw = raw_mesh_span(b.min, b.max);
                    let drawn = unit_mesh_span(utype, raw, None);
                    if drawn > 1e-6 { raw / drawn } else { 1.0 }
                });
                let (rt, res) = build_idle_runtime(&mut rig, life, templates, &clip, mesh_per_m);
                (rt, Some(res))
            }
            None => (None, None),
        };
        // Phase 212: declared wheels roll only on the wheeled model (a structure, a hover hull
        // or a ship keeps them still, as the name rule did).
        if fx.motion_kind != MotionAnimKind::TrackedWheeled {
            let declared = std::mem::take(&mut rig.controls.declared_wheels);
            rig.controls.wheel_bones.retain(|b| !declared.contains(b));
            rig.controls.declared_wheels = declared;
        }
        if !(rig.is_animated()
            || idle.is_some()
            || !rig.controls.muzzle_bones.is_empty()
            || !rig.controls.build_effect_bones.is_empty())
        {
            continue;
        }
        let norm = |p: [f32; 3]| {
            [
                (p[0] - norm_offset[0]) * norm_scale,
                (p[1] - norm_offset[1]) * norm_scale,
                (p[2] - norm_offset[2]) * norm_scale,
            ]
        };
        let half_ext = [0.5 * (b.max[0] - b.min[0]).abs() * norm_scale, 0.5 * (b.max[2] - b.min[2]).abs() * norm_scale];
        let ground = (utype.domain != NavDomain::Air
            && utype.domain != NavDomain::Naval
            && fx.motion_kind != MotionAnimKind::HoverModel)
            .then(|| {
                PoseGround::new(
                    scm.vertices.iter().map(|v| (norm(v.position), u32::from(v.bone_indices[0]))),
                    utype.role.is_structure(),
                )
            })
            .flatten();
        if let Some(g) = ground.as_ref()
            && fx.motion_kind == MotionAnimKind::WalkClip
            && let Some((stride, slip, feet)) = measure_walk_stride(
                &rig,
                g,
                &scm.vertices.iter().map(|v| (u32::from(v.bone_indices[0]), norm(v.position))).collect::<Vec<_>>(),
                half_ext[0].max(half_ext[1]),
            )
        {
            rig.walk_stride = stride;
            rig.walk_clip_slip = Some(slip);
            rig.walk_foot_bones = feet;
        }
        // Phase 190: `Physics.Elevation` in template units (the content template spans the
        // unit's world size, so template units are world units before `render_scale`).
        let hover_elevation = if fx.motion_kind == MotionAnimKind::HoverModel {
            utype.motion.hover_elevation as f32 / crate::sim::SCALE as f32
        } else {
            0.0
        };
        let audit = UnitLodAudit {
            id: id.clone(),
            loaded_levels: 1,
            triangles: vec![scm.indices.len() / 3],
            rigged: true,
            ..UnitLodAudit::default()
        };
        out.push((
            id.clone(),
            UnitRenderAssets {
                id: id.clone(),
                rig: Some(rig),
                vertex_bones: scm.vertices.iter().map(|v| f32::from(v.bone_indices[0])).collect(),
                lods: Vec::new(),
                lod_cutoffs: vec![crate::gpu_cull::NEVER],
                audit,
                height: (b.max[1] * norm_scale).max(0.2),
                fx,
                half_ext,
                ground,
                hover_elevation,
                idle,
                idle_res,
                mesh_extents: [None; 3],
                tarmacs: Vec::new(),
            },
        ));
    }
    out
}

impl LivingBattlefield {
    /// Loads rigs (`.scm` skeleton + walk/idle/death/work/fire/door/upgrade/activate/gear `.sca`
    /// clips + weapon/build/transport/procedural bones), LOD1 meshes/textures, projectile meshes
    /// and the strategic icon atlas for every catalog unit type.
    /// Archive reads are batched, parsing is parallel.
    pub fn load(game_dir: Option<&Path>, catalog: &crate::skirmish::Catalog) -> Self {
        let icon_names = crate::strategic_icons::catalog_icon_names(catalog);
        let Some(game_dir) = game_dir else {
            // Phase 141: without an install every unit still gets its procedural symbol.
            let list: Vec<String> = icon_names.values().cloned().collect();
            let atlas = crate::scene::load_strategic_icon_atlas(None, &list);
            // Phase 179: content structures still come alive (rig from their package art).
            let mut assets = Vec::new();
            let mut asset_index = HashMap::new();
            for (id, a) in content_unit_assets(catalog, &BTreeMap::new()) {
                asset_index.insert(id, assets.len());
                assets.push(a);
            }
            let (pool, pool_textured) = load_aeon_pool_mesh(None);
            return Self {
                assets: Arc::new(assets),
                asset_index: Arc::new(asset_index),
                proj_meshes: Arc::new(BTreeMap::from([(crate::aeon_pool::KEY.to_string(), pool)])),
                pool_textured,
                icon_names: Arc::new(icon_names),
                icon_atlas: Some(Arc::new(atlas)),
                ..Self::default()
            };
        };
        let units_scd = crate::scd::gamedata_dir(game_dir).join("units.scd");
        let ids: Vec<String> = catalog.types.keys().cloned().collect();
        let icon_list: Vec<String> = icon_names.values().cloned().collect();

        let (assets, proj_meshes, atlas, effects) = std::thread::scope(|scope| {
            let atlas_job = scope.spawn(|| crate::scene::load_strategic_icon_atlas(Some(game_dir), &icon_list));
            let effects_ids = ids.clone();
            // Phase 179: FA structure idle life (script extraction) first, handed to the rig
            // pass; its emitters then compile with the effect library.
            let (idle_tx, idle_rx) = std::sync::mpsc::channel::<Arc<FaIdle>>();
            let effects_job = scope.spawn(move || {
                let idle = Arc::new(FaIdle::load(game_dir, catalog));
                let mut paths = idle.emitter_paths(catalog);
                // Phase 202: FA's being-built ambient emitters and the Seraphim builder emitter.
                if crate::build_looks::enabled() {
                    paths.extend(crate::build_looks::emitter_paths());
                }
                let _ = idle_tx.send(Arc::clone(&idle));
                (crate::effects::load_effect_library_with(game_dir, &effects_ids, &paths), idle)
            });

            // Pass 1: blueprints, meshes and LOD1 textures in one archive sweep.
            let mut wanted = BTreeSet::new();
            let mut unit_dirs: BTreeSet<String> = BTreeSet::new();
            for id in &ids {
                let l = id.to_ascii_lowercase();
                unit_dirs.insert(format!("units/{l}/"));
                wanted.insert(format!("units/{l}/{l}_unit.bp"));
                wanted.insert(format!("units/{l}/{l}_lod0.scm"));
                wanted.insert(format!("units/{l}/{l}_script.lua"));
                for level in 1..crate::gpu_cull::MAX_LODS {
                    let (m, a, sp) = unit_lod_paths(id, level, None);
                    wanted.extend([m, a, sp]);
                }
            }
            let mut files: BTreeMap<String, Vec<u8>> =
                crate::scd::read_scd_matching(&units_scd, |n| wanted.contains(&lc_norm(n)))
                    .map(|v| v.into_iter().map(|(k, b)| (lc_norm(&k), b)).collect())
                    .unwrap_or_default();
            // Phase 151: units whose script plays their blueprint idle clip.
            let idle_scripts: BTreeSet<String> = ids
                .iter()
                .filter_map(|id| {
                    let l = id.to_ascii_lowercase();
                    let src = files.get(&format!("units/{l}/{l}_script.lua"))?;
                    script_plays_idle(&String::from_utf8_lossy(src)).then(|| format!("units/{l}"))
                })
                .collect();
            let file = |id: &str, suffix: &str| {
                let l = id.to_ascii_lowercase();
                files.get(&format!("units/{l}/{l}{suffix}"))
            };

            let threads = crate::jobs::default_thread_count();
            let infos: Vec<Option<crate::scene::UnitDisplayInfo>> = par_map_ordered(&ids, threads, |_, id| {
                let bytes = file(id, "_unit.bp")?;
                let bp = crate::blueprint::parse_blueprint(&String::from_utf8_lossy(bytes)).ok()?;
                Some(crate::scene::parse_unit_display_info(&bp))
            });
            // Phase 77, pass 1b: LOD meshes / textures the blueprints name explicitly.
            let named: BTreeSet<String> = ids
                .iter()
                .zip(&infos)
                .flat_map(|(id, inf)| {
                    let specs = inf.as_ref().map_or(&[][..], |i| i.lods.as_slice());
                    (1..specs.len().min(crate::gpu_cull::MAX_LODS)).flat_map(move |level| {
                        let (m, a, sp) = unit_lod_paths(id, level, specs.get(level));
                        [m, a, sp]
                    })
                })
                .filter(|p| !files.contains_key(p))
                .collect();
            if !named.is_empty()
                && let Ok(extra) = crate::scd::read_scd_matching(&units_scd, |n| named.contains(&lc_norm(n)))
            {
                files.extend(extra.into_iter().map(|(k, b)| (lc_norm(&k), b)));
            }
            let file = |id: &str, suffix: &str| {
                let l = id.to_ascii_lowercase();
                files.get(&format!("units/{l}/{l}{suffix}"))
            };

            // Projectile meshes for every referenced `ProjectileId`.
            let proj_ids: BTreeSet<String> =
                infos.iter().flatten().flat_map(|i| i.weapons.iter().filter_map(|w| w.projectile_id.clone())).collect();
            let proj_job = scope.spawn(move || {
                let mut m = load_projectile_meshes(game_dir, &proj_ids, threads);
                // Phase 159: the Aeon build pool rides along with the projectile meshes.
                let (pool, textured) = load_aeon_pool_mesh(Some(game_dir));
                m.insert(crate::aeon_pool::KEY.to_string(), pool);
                (m, textured)
            });

            // Pass 2: every referenced animation clip plus folder fallback `.sca` clips.
            let mut anim_paths = BTreeSet::new();
            for info in infos.iter().flatten() {
                collect_display_anim_paths(info, &mut anim_paths);
            }
            let anim_raw: Vec<(String, Vec<u8>)> = crate::scd::read_scd_matching(&units_scd, |n| {
                let ln = lc_norm(n);
                if anim_paths.contains(&ln) {
                    return true;
                }
                if !ln.ends_with(".sca") {
                    return false;
                }
                if let Some((dir, base)) = ln.rsplit_once('/') {
                    let prefix = format!("{dir}/");
                    if unit_dirs.contains(&prefix) {
                        return [
                            "_afire",
                            "_attack",
                            "_abuild",
                            "_aopen",
                            "_aplatform",
                            "_aactivate",
                            "_apump",
                            "_atakeoff",
                            "_aland",
                            "_areload",
                            "_aload",
                            "_aupgrade",
                            "_awheels",
                            "_aswim",
                            "_aconstruct",
                            "_aunfold",
                            "_aloop",
                        ]
                        .iter()
                        .any(|pat| base.contains(pat));
                    }
                }
                false
            })
            .unwrap_or_default();

            let mut folder_scas: HashMap<String, Vec<String>> = HashMap::new();
            for (k, _) in &anim_raw {
                let ln = lc_norm(k);
                if let Some((dir, _)) = ln.rsplit_once('/') {
                    folder_scas.entry(dir.to_string()).or_default().push(ln);
                }
            }
            for list in folder_scas.values_mut() {
                list.sort();
            }

            let anims: BTreeMap<String, crate::sca::ScaAnimation> = par_map_ordered(&anim_raw, threads, |_, (k, b)| {
                crate::sca::ScaAnimation::parse(b).ok().map(|a| (lc_norm(k), a))
            })
            .into_iter()
            .flatten()
            .collect();
            let (proj_meshes, pool_textured) = proj_job.join().unwrap_or_default();
            let proj_key = |id: &Option<String>| {
                let (_, name) = projectile_dir_and_name(id.as_deref()?)?;
                let key = format!("{PROJ_PREFIX}{name}");
                proj_meshes.contains_key(&key).then_some(key)
            };

            // Phase 94: low-end mode decodes LOD textures from a smaller mip level.
            let tex_max = crate::low_end::RenderProfile::current().max_mesh_texture();
            let fa_idle = idle_rx.recv().unwrap_or_default();
            let built: Vec<Option<UnitRenderAssets>> = par_map_ordered(&ids, threads, |i, id| {
                let utype = catalog.types.get(id)?;
                // Same candidate order as `play::UnitMeshCache` so vertex bone indices line up,
                // plus the blueprint LOD0 `MeshName` as a last resort: a mesh-less unit like
                // UEA0003 reuses its source unit's mesh (own art wins, so XRL0403 keeps the
                // rig the mesh audits pin).
                let spec0 = infos[i].as_ref().and_then(|inf| inf.lods.first());
                let mesh_path = spec0.map(|s| unit_lod_paths(id, 0, Some(s)).0);
                let l = id.to_ascii_lowercase();
                let own0 = format!("units/{l}/{l}_lod0.scm");
                let (used_lod0, scm) = [("_lod0.scm", true), ("_lod1.scm", false)]
                    .into_iter()
                    .find_map(|(suf, is0)| {
                        let m = ScmMesh::parse(file(id, suf)?).ok()?;
                        (!m.vertices.is_empty() && !m.indices.is_empty() && m.bounds.is_some()).then_some((is0, m))
                    })
                    .or_else(|| {
                        let p = mesh_path.filter(|p| p.as_str() != own0.as_str())?;
                        let m = ScmMesh::parse(files.get(&p)?).ok()?;
                        (!m.vertices.is_empty() && !m.indices.is_empty() && m.bounds.is_some()).then_some((true, m))
                    })?;
                let b = scm.bounds?;
                let span_raw = raw_mesh_span(b.min, b.max);
                // Phase 159: FA scale (raw mesh × `UniformScale`), same as `play::UnitMeshCache`.
                let bp_scale = infos[i].as_ref().and_then(|inf| inf.has_uniform_scale.then_some(inf.uniform_scale));
                let target_span = unit_mesh_span(utype, span_raw, bp_scale);
                let (norm_offset, norm_scale) = normalization_for_bounds(b.min, b.max, target_span);
                // Above-ground height (the origin is the ground line).
                let height = (b.max[1] * norm_scale).max(0.2);
                let vertex_bones: Vec<f32> = scm.vertices.iter().map(|v| f32::from(v.bone_indices[0])).collect();
                let dir_key = format!("units/{}", id.to_ascii_lowercase());
                let fscas = folder_scas.get(&dir_key).map(Vec::as_slice).unwrap_or(&[]);
                let (rig, fx, lod_cutoff) = build_unit_rig_and_fx(
                    utype,
                    &scm,
                    norm_offset,
                    norm_scale,
                    span_raw,
                    infos[i].as_ref(),
                    &anims,
                    fscas,
                    idle_scripts.contains(&dir_key),
                    &proj_key,
                    content_name_rules(),
                );
                // Phase 179: idle rotators / sliders / clips / effects of the structure.
                let mut rig = rig;
                // Phase 210: FA tilts only the engines its script hands a thrust controller.
                if let Some(bones) = fa_idle.thrust.get(id) {
                    set_thrust_bones(&mut rig, bones);
                }
                let (idle, idle_res) = fa_idle.life_of(id, utype).map_or((None, None), |life| {
                    let inf = infos[i].as_ref();
                    let clip = |k: &str| {
                        let p = inf.and_then(|inf| display_clip_path(inf, k))?;
                        crate::sca::AnimClip::new(anims.get(&lc_norm(p))?.clone(), &rig_names(&scm))
                    };
                    // Raw mesh units per drawn metre (FA: 1 / `UniformScale`).
                    let mesh_per_m = if target_span > 1e-6 { span_raw / target_span } else { 1.0 };
                    let (rt, res) = build_idle_runtime(&mut rig, life, &fa_idle.templates, &clip, mesh_per_m);
                    (rt, Some(res))
                });
                let rig = (!scm.bones.is_empty()
                    && (rig.is_animated()
                        || idle.is_some()
                        || !rig.controls.muzzle_bones.is_empty()
                        || !rig.controls.build_effect_bones.is_empty()
                        || !rig.controls.transport_attach_bones.is_empty()))
                .then_some(rig);

                // Phase 77: the blueprint's LOD chain (`MeshName` / FA naming), each level
                // normalized like LOD0 and skinned by the LOD0 rig (bones mapped by name, else
                // ancestor; re-bound where the bind pose differs).
                let mut audit = UnitLodAudit {
                    id: id.clone(),
                    bp_levels: infos[i].as_ref().map_or(0, |inf| inf.lods.len()),
                    loaded_levels: 1,
                    triangles: vec![scm.indices.len() / 3],
                    rigged: rig.is_some(),
                    ..UnitLodAudit::default()
                };
                let specs: &[crate::scene::MeshLodSpec] = infos[i].as_ref().map_or(&[], |inf| inf.lods.as_slice());
                let mut lods = Vec::new();
                let mut lod_cutoffs = vec![lod_cutoff];
                let levels = if used_lod0 { specs.len().max(2) } else { 1 };
                for level in 1..levels.min(crate::gpu_cull::MAX_LODS) {
                    let spec = specs.get(level);
                    let paths = unit_lod_paths(id, level, spec);
                    let Some(m) = files
                        .get(&paths.0)
                        .and_then(|bytes| ScmMesh::parse(bytes).ok())
                        .filter(|m| !m.vertices.is_empty() && !m.indices.is_empty())
                    else {
                        if spec.is_some() {
                            audit.skipped.push((level, "mesh missing"));
                        }
                        break;
                    };
                    let spec_tex =
                        files.get(&paths.2).and_then(|b| crate::dds_decode::decode_dds_rgba8_max(b, tex_max).ok());
                    let spec_glow = spec_tex.as_ref().map(crate::dds_decode::SpecGlowMap::from_spec_team);
                    let Some(albedo) = files
                        .get(&paths.1)
                        .and_then(|b| crate::dds_decode::decode_dds_rgba8_max(b, tex_max).ok())
                        .map(|a| crate::scene::pack_unit_albedo(a, spec_tex.as_ref(), id))
                    else {
                        audit.skipped.push((level, "albedo missing"));
                        break;
                    };
                    let (map, compat) = crate::mesh_lod::map_lod_bones(&m.bones, &scm.bones);
                    for (b, &t) in m.bones.iter().zip(&map) {
                        if !scm.bones.iter().any(|x| crate::mesh_lod::same_bone(&x.name, &b.name)) {
                            let used = scm.bones.get(t).map_or_else(String::new, |x| x.name.clone());
                            audit.unmatched.push((level, b.name.trim().to_string(), used));
                        }
                    }
                    // FA LOD skeletons are inconsistent: some LODs are modelled in LOD0's space,
                    // others in their own bind pose. Re-bind only when that brings the level's
                    // bounds closer to LOD0's (otherwise the raw model-space vertices are kept).
                    let rebind = crate::mesh_lod::rebind_matrices(&m.bones, &scm.bones, &map);
                    let pos_of = |v: &crate::scm::ScmVertex, on: bool| {
                        let rb = if on { rebind.get(usize::from(v.bone_indices[0])).copied().flatten() } else { None };
                        crate::mesh_lod::rebind_point(&rb, v.position, 1.0)
                    };
                    let err = |on: bool| {
                        crate::mesh_lod::bounds_error(m.vertices.iter().map(|v| pos_of(v, on)), b.min, b.max, span_raw)
                    };
                    let (raw_err, reb_err) = (err(false), if compat.rebound > 0 { err(true) } else { f32::INFINITY });
                    let use_rebind = reb_err + 0.02 < raw_err;
                    // A level whose box is off by more than the mesh span either way is broken
                    // in the data (e.g. UAA0203's LOD1 is ~10x too large): keep the finer level.
                    if raw_err.min(reb_err) > MAX_LOD_BOUNDS_ERR {
                        audit.skipped.push((level, "bounds off LOD0"));
                        break;
                    }
                    audit.rebind_used.push(use_rebind);
                    audit.bounds_err.push(if use_rebind { reb_err } else { raw_err });
                    let vertices = m
                        .vertices
                        .iter()
                        .map(|v| {
                            let lb = usize::from(v.bone_indices[0]);
                            let bone = map.get(lb).copied().unwrap_or(0);
                            let rb = if use_rebind { rebind.get(lb).copied().flatten() } else { None };
                            let pos = crate::mesh_lod::rebind_point(&rb, v.position, 1.0);
                            let nrm = crate::mesh_lod::rebind_point(&rb, v.normal, 0.0);
                            crate::scene::GpuVertex {
                                position: [
                                    (pos[0] - norm_offset[0]) * norm_scale,
                                    (pos[1] - norm_offset[1]) * norm_scale,
                                    (pos[2] - norm_offset[2]) * norm_scale,
                                ],
                                normal: normalize3(nrm),
                                uv: v.uv0,
                                color: [1.0, 1.0, 1.0, bone as f32],
                            }
                        })
                        .collect();
                    audit.bones.push(compat);
                    audit.triangles.push(m.indices.len() / 3);
                    audit.loaded_levels += 1;
                    // Coarser levels switch at their own blueprint cutoff (FA order); LOD0's is
                    // the clamped `lod_cutoff` above.
                    lod_cutoffs.push(spec.map_or(0.0, |s| s.cutoff));
                    lods.push(LodMesh {
                        key: lod_key(id, level),
                        vertices,
                        indices: m.indices.iter().map(|&i| u32::from(i)).collect(),
                        albedo: Some(albedo),
                        spec_glow,
                    });
                }
                // Units are never hidden by distance: the last level stays until the icon fade.
                if let Some(last) = lod_cutoffs.last_mut() {
                    *last = crate::gpu_cull::NEVER;
                }
                audit.cutoffs = lod_cutoffs.clone();
                let half_ext =
                    [0.5 * (b.max[0] - b.min[0]).abs() * norm_scale, 0.5 * (b.max[2] - b.min[2]).abs() * norm_scale];
                // Phase 139: land units and structures keep animated poses on the ground.
                let ground = (rig.is_some()
                    && utype.domain != crate::flowfield::NavDomain::Air
                    && utype.domain != crate::flowfield::NavDomain::Naval
                    && fx.motion_kind != MotionAnimKind::HoverModel)
                    .then(|| {
                        PoseGround::new(
                            scm.vertices.iter().map(|v| {
                                (
                                    [
                                        (v.position[0] - norm_offset[0]) * norm_scale,
                                        (v.position[1] - norm_offset[1]) * norm_scale,
                                        (v.position[2] - norm_offset[2]) * norm_scale,
                                    ],
                                    u32::from(v.bone_indices[0]),
                                )
                            }),
                            utype.role.is_structure(),
                        )
                    })
                    .flatten();
                // Phase 151: the walk cycle's own stride (the planted foot's speed under the body)
                // so the speed-driven walk clock keeps the feet planted.
                let mut rig = rig;
                if let (Some(r), Some(g)) = (rig.as_mut(), ground.as_ref())
                    && let Some((stride, slip, feet)) = measure_walk_stride(
                        r,
                        g,
                        &scm.vertices
                            .iter()
                            .map(|v| {
                                (
                                    u32::from(v.bone_indices[0]),
                                    [
                                        (v.position[0] - norm_offset[0]) * norm_scale,
                                        (v.position[1] - norm_offset[1]) * norm_scale,
                                        (v.position[2] - norm_offset[2]) * norm_scale,
                                    ],
                                )
                            })
                            .collect::<Vec<_>>(),
                        half_ext[0].max(half_ext[1]),
                    )
                {
                    r.walk_stride = stride;
                    r.walk_clip_slip = Some(slip);
                    r.walk_foot_bones = feet;
                }
                let hover_elevation = match infos[i].as_ref() {
                    Some(inf) if fx.motion_kind == MotionAnimKind::HoverModel => {
                        inf.elevation * norm_scale / inf.uniform_scale
                    }
                    _ => 0.0,
                };
                Some(UnitRenderAssets {
                    id: id.clone(),
                    rig,
                    vertex_bones,
                    lods,
                    lod_cutoffs,
                    audit,
                    height,
                    fx,
                    half_ext,
                    ground,
                    hover_elevation,
                    idle,
                    idle_res,
                    mesh_extents: infos[i].as_ref().map_or([None; 3], |inf| inf.mesh_extents),
                    tarmacs: infos[i].as_ref().map_or_else(Vec::new, |inf| inf.tarmacs.clone()),
                })
            });
            let mut assets = Vec::new();
            let mut asset_index = HashMap::new();
            for (id, a) in ids.into_iter().zip(built) {
                if let Some(a) = a {
                    let idx = assets.len();
                    assets.push(a);
                    asset_index.insert(id, idx);
                }
            }
            for (id, a) in content_unit_assets(catalog, &fa_idle.templates) {
                if let std::collections::hash_map::Entry::Vacant(v) = asset_index.entry(id) {
                    v.insert(assets.len());
                    assets.push(a);
                }
            }
            let effects = effects_job.join().map(|(lib, _)| lib).unwrap_or_default();
            ((assets, asset_index), (proj_meshes, pool_textured), atlas_job.join().ok(), effects)
        });

        let (proj_meshes, pool_textured) = proj_meshes;
        let book = assets
            .0
            .iter()
            .filter(|a| !a.tarmacs.is_empty())
            .map(|a| (a.id.to_ascii_uppercase(), Arc::from(a.tarmacs.clone())))
            .collect();
        let tarmac_rules = Arc::new(crate::tarmacs::TarmacRules::load(game_dir, book));
        let shield_assets = crate::shield_fx::ShieldAssets::load(game_dir).map(Arc::new);
        Self {
            assets: Arc::new(assets.0),
            asset_index: Arc::new(assets.1),
            proj_meshes: Arc::new(proj_meshes),
            pool_textured,
            icon_names: Arc::new(icon_names),
            icon_atlas: atlas.map(Arc::new),
            effects: Arc::new(effects),
            frame: std::cell::RefCell::new(LivingFrame::default()),
            pose_pool: std::sync::OnceLock::new(),
            ribbon_wakes: std::cell::Cell::new(false),
            view_metrics: std::cell::Cell::new(ViewMetrics::default()),
            tarmac_rules,
            shield_assets,
        }
    }

    /// Phase 219: FA's tarmac data of the loaded install (empty without one).
    pub fn tarmac_rules(&self) -> Arc<crate::tarmacs::TarmacRules> {
        Arc::clone(&self.tarmac_rules)
    }

    fn asset(&self, type_id: &str) -> Option<&UnitRenderAssets> {
        self.asset_index.get(type_id).and_then(|&i| self.assets.get(i))
    }

    /// SEB-24: a translucent placement / queued-build ghost of `type_id` standing at `pos`
    /// (extra code `code`, see `build_ghosts`), through the ghost pass of Phase 202. Returns
    /// whether the type has a mesh asset (otherwise nothing is drawn and the footprint overlay
    /// is the whole ghost).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_site_ghost(
        &self,
        batches: &mut crate::gpu_cull::UnitDrawList,
        catalog: &crate::skirmish::Catalog,
        type_id: &str,
        pos: [f32; 3],
        render_scale: f32,
        tex: f32,
        code: f32,
        alpha: f32,
    ) -> bool {
        if self.asset(type_id).is_none() {
            return false;
        }
        let inst = GpuUnitInstance::from_pos_yaw_scale(
            pos,
            0.0,
            0.0,
            render_scale,
            crate::play::unit_team_tint([0.5, 0.5, 0.5]),
            [tex, crate::play::unit_light_model(catalog, type_id), 0.0, crate::play::TEAM_MASK_STRENGTH],
        )
        .with_extra([0.0, alpha, code, 0.0])
        .icon_faded();
        batches.push_translucent(type_id, inst);
        true
    }

    /// Number of unit types with an animated rig (clips, turret or recoil bones).
    pub fn rigged_count(&self) -> usize {
        self.assets.iter().filter(|a| a.rig.is_some()).count()
    }

    /// Bone index (shader `color.w`) for template vertex `vi` of `type_id` (`0` when unrigged).
    pub fn vertex_bone(&self, type_id: &str, vi: usize) -> f32 {
        self.asset(type_id).and_then(|a| a.vertex_bones.get(vi).copied()).unwrap_or(0.0)
    }

    /// Uploads LOD1.. templates (`<ID>#lod1`, `#lod2`, ..) next to the LOD0 templates, plus
    /// projectile mesh templates (`proj#<name>`).
    pub(crate) fn create_lod_templates(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        resources: &GpuSceneResources,
        templates: &mut BTreeMap<String, GpuMeshTemplate>,
    ) {
        for a in self.assets.iter() {
            if !templates.contains_key(&a.id) {
                continue;
            }
            for l in &a.lods {
                let tpl = resources.create_mesh_template(
                    device,
                    queue,
                    &l.vertices,
                    &l.indices,
                    l.albedo.as_ref(),
                    l.spec_glow.as_ref(),
                    &l.key,
                );
                templates.insert(l.key.clone(), tpl);
            }
        }
        for (key, m) in self.proj_meshes.iter() {
            let tpl = resources.create_mesh_template(
                device,
                queue,
                &m.vertices,
                &m.indices,
                m.albedo.as_ref(),
                m.spec_glow.as_ref(),
                key,
            );
            templates.insert(key.clone(), tpl);
        }
    }

    /// Instance batch key at a fixed distance (no band): the finest level whose cutoff lies
    /// beyond `|pos - eye|`.
    #[allow(dead_code)]
    pub fn batch_key(&self, type_id: &str, pos: [f32; 3], eye: [f32; 3]) -> String {
        if let Some(a) = self.asset(type_id) {
            let d = [pos[0] - eye[0], pos[1] - eye[1], pos[2] - eye[2]];
            let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let level = a.lod_cutoffs.iter().position(|&c| dist < c).unwrap_or(a.lods.len()).min(a.lods.len());
            return lod_key(type_id, level);
        }
        type_id.to_string()
    }

    /// Phase 77: `(key, cutoff)` per LOD level of `type_id` (see [`UnitPassView::lod_levels`]).
    pub(crate) fn lod_levels(&self, type_id: &str) -> Option<Vec<(String, f32)>> {
        self.pass_lod_levels(type_id)
    }

    fn pass_lod_levels(&self, type_id: &str) -> Option<Vec<(String, f32)>> {
        let a = self.asset(type_id)?;
        let keys = std::iter::once(a.id.clone()).chain(a.lods.iter().map(|l| l.key.clone()));
        Some(keys.zip(a.lod_cutoffs.iter().copied()).collect())
    }

    /// Phase 77: LOD chain audit of every loaded unit type (`farust lod --coverage`).
    pub fn lod_audit(&self) -> Vec<UnitLodAudit> {
        self.assets.iter().map(|a| a.audit.clone()).collect()
    }

    /// Current render frame time (call after [`Self::begin_frame`]).
    pub fn frame_time(&self) -> f32 {
        self.frame.borrow().time
    }

    /// Phase 139: `type_id` is drawn with the hover motion model (hover lift and tilt).
    pub(crate) fn is_hover_model(&self, type_id: &str) -> bool {
        self.asset(type_id).is_some_and(|a| a.fx.motion_kind == MotionAnimKind::HoverModel)
    }

    /// Phase 139: CPU copy of this frame's bone palette, exactly as [`Self::upload`] writes it
    /// to the GPU (`farust ground-audit`, tests).
    pub(crate) fn palette_snapshot(&self) -> Vec<[[f32; 4]; 4]> {
        let f = self.frame.borrow();
        let mut out = vec![[[0.0; 4]; 4]; f.palette.len()];
        f.palette.write(&self.assets, &mut out, self.render_pool());
        out
    }

    /// Phase 151: bones the walk clip of `type_id` moves across the body (its legs; `farust
    /// motion-audit` looks for planted feet among their vertices).
    pub(crate) fn walk_foot_bones(&self, type_id: &str) -> &[u32] {
        self.asset(type_id).and_then(|a| a.rig.as_ref()).map_or(&[], |r| r.walk_foot_bones.as_slice())
    }

    /// Phase 151: this frame's render-side motion state of unit `id` (`farust motion-audit`).
    pub(crate) fn motion_probe(&self, id: u32) -> Option<MotionProbe> {
        let f = self.frame.borrow();
        let st = f.units.get(&id)?;
        let asset = st.asset_idx.and_then(|i| self.assets.get(i));
        let rig = asset.and_then(|a| a.rig.as_ref());
        Some(MotionProbe {
            hull_yaw: st.drawn_yaw,
            aim_yaw: st.aim_yaw,
            aim_target: st.aim_target.map(|a| a.0),
            walking: st.mode == Some(crate::sca::AnimMode::Walk),
            idle_clip: rig.is_some_and(|r| r.idle.is_some()),
            has_turret: rig.is_some_and(|r| r.has_turret()),
            yaw_speed: asset.map_or(0.0, |a| a.fx.yaw_speed),
            pitch: st.pitch,
            bank: st.bank,
            lift: st.extra_lift,
            walk_t: st.walk_t,
            clip_slip: rig.and_then(|r| r.walk_clip_slip),
        })
    }

    /// Phase 220: FA shields drawn this frame (bubbles once each, plus phase shells).
    pub(crate) fn debug_fa_shield_count(&self) -> usize {
        let f = self.frame.borrow();
        let fx = &f.shield_fx;
        let cyb =
            fx.bubbles_alpha.iter().filter(|i| i.flags[1] == crate::shield_fx::ShieldLook::Cybran as u8 as f32).count();
        fx.bubbles_alpha.len() - cyb / 2 + fx.bubbles_add.len() + fx.phase_units.len()
    }

    /// Phase 220: live FA impact sections.
    pub(crate) fn debug_shield_impacts(&self) -> usize {
        self.frame.borrow().shield_fx.live_impacts()
    }

    pub(crate) fn debug_shield_centers(&self) -> Vec<[f32; 3]> {
        self.frame.borrow().shields.iter().map(|s| [s.row0[3], s.row1[3], s.row2[3]]).collect()
    }

    /// Render height above terrain using a pre-fetched frame time and interpolated visual transform.
    #[allow(dead_code)]
    pub fn unit_lift_visual(u: &crate::skirmish::Unit, vis: crate::interp::UnitVisual, time: f32) -> f32 {
        unit_lift_visual_at(u, vis, time)
    }

    /// Per-unit Phase 61 render pose override computed during [`Self::begin_frame`]:
    /// returns `(lift, optional_world_pos_override, optional_yaw_override)`.
    /// Handles aircraft takeoff/landing altitude, docked pad slots, slung transport cargo,
    /// unloaded passenger drop-settle, hover bob and naval wave heave.
    pub fn unit_render_pose_override(
        &self,
        u: &crate::skirmish::Unit,
        vis: crate::interp::UnitVisual,
        frame_time: f32,
    ) -> (f32, Option<[f32; 3]>, Option<f32>) {
        let f = self.frame.borrow();
        pose_override_of(f.units.get(&u.id), u, vis, frame_time)
    }

    /// Phase 74: runs `body(view, out, index, unit, slot, ext)` for every live unit in parallel
    /// chunks (after [`Self::begin_frame`]); `slot` is that unit's render state and `ext[i]` a
    /// caller-owned per-unit output slot. Returns `(first index, count, output)` per chunk.
    pub(crate) fn par_unit_pass<'w, R, E, F>(
        &self,
        alive: &[&'w crate::skirmish::Unit],
        interp: &'w crate::interp::RenderInterp,
        ext: &mut [E],
        body: F,
    ) -> Vec<(usize, usize, R)>
    where
        R: Default + Send,
        E: Send,
        F: Fn(&UnitPassView<'_>, &mut R, usize, &'w crate::skirmish::Unit, &mut UnitSlot<'_>, &mut E) + Sync,
    {
        let mut fr = self.frame.borrow_mut();
        let f = &mut *fr;
        let frame_no = f.frame_no;
        // `begin_frame` aligned the table with the same units this frame (cheap check).
        let aligned = f.units.ids.len() == alive.len()
            && f.units.ids.first() == alive.first().map(|u| &u.id)
            && f.units.ids.last() == alive.last().map(|u| &u.id);
        if !aligned {
            let _ = f.units.sync(alive);
        }
        let view = UnitPassView {
            assets: &self.assets,
            asset_index: &self.asset_index,
            effects: &self.effects,
            icon_atlas: self.icon_atlas.as_deref(),
            icon_names: &self.icon_names,
            builder_origins: &f.builder_origins,
            interp,
            clock: (f.time, f.dt, frame_no),
        };
        par_unit_chunks(self.render_pool(), alive, &mut f.units.vis, ext, |out: &mut R, i, u, st, x| {
            body(&view, out, i, u, &mut UnitSlot { st }, x)
        })
    }

    /// Strategic icons queued this frame (tests).
    #[cfg(test)]
    pub(crate) fn queued_icons(&self) -> Vec<IconAnchor> {
        self.frame.borrow().icons.clone()
    }

    /// Queues strategic icons collected by [`Self::par_unit_pass`] (in unit order).
    pub(crate) fn push_icons(&self, icons: Vec<IconAnchor>) {
        self.frame.borrow_mut().icons.extend(icons);
    }
}

/// A skeletal pose sampled later by [`LivingBattlefield::resolve_poses`].
pub(crate) struct PendingPose(PoseJob);

/// Read-only per-frame render data for the parallel unit pass.
pub(crate) struct UnitPassView<'a> {
    assets: &'a [UnitRenderAssets],
    asset_index: &'a HashMap<String, usize>,
    effects: &'a crate::effects::EffectLibrary,
    icon_atlas: Option<&'a crate::scene::StrategicIconAtlas>,
    icon_names: &'a BTreeMap<String, String>,
    builder_origins: &'a U32Map<Vec<[f32; 3]>>,
    interp: &'a crate::interp::RenderInterp,
    clock: (f32, f32, u64),
}

impl UnitPassView<'_> {
    /// O(1) interpolated visual transform for unit `u` at aligned index `idx`.
    #[inline]
    pub(crate) fn unit_visual(&self, idx: usize, u: &crate::skirmish::Unit) -> crate::interp::UnitVisual {
        self.interp.unit_visual_aligned(idx, u)
    }

    /// Interpolated visual transform for an arbitrary target unit `u` (O(log N)).
    #[allow(dead_code)]
    #[inline]
    pub(crate) fn unit_visual_by_id(&self, u: &crate::skirmish::Unit) -> crate::interp::UnitVisual {
        self.interp.unit_visual(u)
    }

    pub(crate) fn has_effect_library(&self) -> bool {
        self.effects.is_loaded()
    }

    #[allow(dead_code)]
    pub(crate) fn has_weapon_beam(&self, type_id: &str) -> bool {
        self.effects.unit_weapon_fx(type_id).is_some_and(|w| w.beam.is_some())
    }

    /// World-space build-beam nozzle origins of builder / factory `id` this frame.
    pub(crate) fn builder_beam_origins(&self, id: u32) -> &[[f32; 3]] {
        self.builder_origins.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Phase 77: `(key, cutoff)` per LOD level of a type with render assets (LOD0 = `<ID>`;
    /// the last cutoff is [`crate::gpu_cull::NEVER`]).
    pub(crate) fn lod_levels(&self, type_id: &str) -> Option<Vec<(String, f32)>> {
        let a = &self.assets[*self.asset_index.get(type_id)?];
        let keys = std::iter::once(a.id.clone()).chain(a.lods.iter().map(|l| l.key.clone()));
        Some(keys.zip(a.lod_cutoffs.iter().copied()).collect())
    }

    /// Strategic icon for `u` in `state` (selected / hovered); `None` when no atlas is loaded.
    pub(crate) fn strategic_icon(
        &self,
        u: &crate::skirmish::Unit,
        pos: [f32; 3],
        rgb: [f32; 3],
        state: crate::strategic_icons::IconState,
    ) -> Option<IconAnchor> {
        let atlas = self.icon_atlas?;
        Some(icon_anchor(atlas, self.icon_names, &u.type_id, pos, rgb, state))
    }
}

/// One unit's render state inside [`LivingBattlefield::par_unit_pass`].
pub(crate) struct UnitSlot<'a> {
    st: &'a mut UnitVis,
}

impl UnitSlot<'_> {
    /// Catalog footprint `[size x, size y]` of `u`'s type (the same values as
    /// `world.catalog().get(&u.type_id)`). The pre-pass caches it when the type changes, so the
    /// unit pass looks the catalog up only for a unit whose state was not synced.
    pub(crate) fn catalog_size(
        &self,
        u: &crate::skirmish::Unit,
        world: &crate::skirmish::Skirmish,
    ) -> Option<[f32; 2]> {
        if self.st.type_id == u.type_id {
            self.st.size_xy
        } else {
            world.catalog().get(&u.type_id).map(|t| [t.size[0] as f32, t.size[1] as f32])
        }
    }

    /// Same as [`LivingBattlefield::unit_render_pose_override`] for this unit.
    pub(crate) fn pose_override(
        &self,
        u: &crate::skirmish::Unit,
        vis: crate::interp::UnitVisual,
        frame_time: f32,
    ) -> (f32, Option<[f32; 3]>, Option<f32>) {
        pose_override_of(Some(self.st), u, vis, frame_time)
    }

    /// Last computed world-space muzzle position.
    #[allow(dead_code)]
    pub(crate) fn muzzle_pos(&self) -> Option<[f32; 3]> {
        self.st.last_muzzle_pos
    }

    /// Hull orientation + animation bookkeeping for `inst`; returns the posed instance and,
    /// when `sample_pose` and the rig is not at rest, the pose to resolve.
    pub(crate) fn skin(
        &mut self,
        view: &UnitPassView<'_>,
        u: &crate::skirmish::Unit,
        body_yaw: f32,
        inst: GpuUnitInstance,
        sample_pose: bool,
    ) -> (GpuUnitInstance, Option<PendingPose>) {
        let (inst, job) = skin_unit(view.assets, view.clock, self.st, u, body_yaw, inst, sample_pose);
        (inst, job.map(PendingPose))
    }
}

fn pose_override_of(
    st: Option<&UnitVis>,
    u: &crate::skirmish::Unit,
    vis: crate::interp::UnitVisual,
    frame_time: f32,
) -> (f32, Option<[f32; 3]>, Option<f32>) {
    {
        let Some(st) = st else {
            return (unit_lift_visual_at(u, vis, frame_time), None, None);
        };
        if let Some(pos) = st.carried_override_pos {
            return (0.0, Some(pos), st.carried_override_yaw);
        }
        let lift = if u.domain == crate::flowfield::NavDomain::Air && vis.altitude > 0.0 {
            let bob = (frame_time * 1.6 + unit_anim_phase(u.id) * std::f32::consts::TAU).sin() * 0.35 * st.alt_factor;
            (vis.altitude * st.alt_factor + bob).max(0.0)
        } else {
            let drop_dy = if st.drop_settle_t < 1.0 {
                st.drop_from_dy * (1.0 - crate::sca::crossfade_weight(st.drop_settle_t, 1.0))
            } else {
                0.0
            };
            st.extra_lift + st.ground_dy + drop_dy
        };
        (lift, None, None)
    }
}

impl LivingBattlefield {
    fn fx_info(&self, type_id: &str) -> UnitFxInfo {
        self.asset(type_id).map(|a| a.fx.clone()).unwrap_or_default()
    }

    /// Phase 217 (`death-fx`): the death data, clip lengths (s at rate 1) and effect library.
    pub(crate) fn death_spec(&self, type_id: &str) -> Option<crate::death_fx::DeathSpec> {
        self.asset(type_id).map(|a| a.fx.death.clone())
    }

    pub(crate) fn death_clip_lens(&self, type_id: &str) -> Vec<f32> {
        let rig = self.asset(type_id).and_then(|a| a.rig.as_ref());
        rig.map(|r| r.death.iter().map(|c| c.clip.duration()).collect()).unwrap_or_default()
    }

    pub(crate) fn effect_library(&self) -> &crate::effects::EffectLibrary {
        &self.effects
    }

    /// Phase 220: the FA look of `u`'s live shield (`None`: FA look off, content, no FA art).
    fn fa_shield_visual(&self, u: &crate::skirmish::Unit) -> Option<&crate::shield_fx::ShieldVisual> {
        if !crate::shield_fx::enabled() || self.shield_assets.is_none() {
            return None;
        }
        crate::shield_fx::pick(&self.fx_ref(&u.type_id).shield_visuals, u.shield_max_hp).filter(|v| v.is_fa())
    }

    /// Phase 220: queues `u`'s FA shield (bubble, or the phase shell on its own mesh); `false`
    /// when the procedural dome draws it.
    fn push_fa_shield(
        &self,
        fx: &mut crate::shield_fx::FrameState,
        u: &crate::skirmish::Unit,
        centre: [f32; 3],
        radius: f32,
        t: f32,
    ) -> bool {
        let Some(v) = self.fa_shield_visual(u) else { return false };
        if v.on_mesh {
            fx.phase_units.push(u.id);
        } else {
            let hp = (u.shield_hp as f32 / u.shield_max_hp.max(1) as f32).clamp(0.0, 1.0);
            let mat = crate::shield_fx::material_ticks(t, crate::shield_fx::clock_seed(u.id));
            fx.push_bubble(v.look, centre, radius, hp, mat);
        }
        true
    }

    /// Phase 220: one FA impact section per shot that crossed `u`'s bubble this frame (at most
    /// [`crate::shield_fx::MAX_NEW_IMPACTS_PER_FRAME`]); `fallback` when none did.
    #[allow(clippy::too_many_arguments)]
    fn shield_fx_hits(
        &self,
        fx: &mut crate::shield_fx::FrameState,
        u: &crate::skirmish::Unit,
        centre: [f32; 3],
        radius: f32,
        shots: &[([f32; 3], [f32; 3])],
        fallback: [f32; 3],
        t: f32,
    ) {
        let Some(v) = self.fa_shield_visual(u) else { return };
        if v.on_mesh {
            return;
        }
        let mut n = 0;
        for p in shots.iter().filter_map(|(a, b)| segment_sphere_entry(*a, *b, centre, radius)) {
            fx.add_impact(u.id, centre, radius, normalize3(sub3(p, centre)), v.impact, t);
            n += 1;
            if n >= crate::shield_fx::MAX_NEW_IMPACTS_PER_FRAME {
                break;
            }
        }
        if n == 0 {
            fx.add_impact(u.id, centre, radius, fallback, v.impact, t);
        }
    }

    /// Phase 220: copies the posed records of units whose personal shield is drawn on their own
    /// mesh into `list.phase_shell` (after [`Self::resolve_poses`]; `rec_base` = the record of
    /// `alive[0]`).
    pub(crate) fn push_phase_shells(
        &self,
        alive: &[&crate::skirmish::Unit],
        list: &mut crate::gpu_cull::UnitDrawList,
        rec_base: usize,
    ) {
        let f = self.frame.borrow();
        if f.shield_fx.phase_units.is_empty() {
            return;
        }
        for (i, u) in alive.iter().enumerate() {
            if f.shield_fx.phase_units.contains(&u.id) {
                list.push_phase_shell(rec_base + i);
            }
        }
    }

    /// Borrowing form of [`Self::fx_info`] (no per-unit `String` clones on the hot path).
    fn fx_ref(&self, type_id: &str) -> &UnitFxInfo {
        match self.asset(type_id) {
            Some(a) => &a.fx,
            None => default_fx(),
        }
    }

    /// Height above the terrain at which `u` renders (aircraft fly at their blueprint elevation
    /// with a slow bob). Call after [`Self::begin_frame`].
    #[allow(dead_code)]
    pub fn unit_lift(&self, u: &crate::skirmish::Unit) -> f32 {
        unit_lift_at(u, self.frame.borrow().time)
    }

    /// Picks the projectile template + shooter type_id for a freshly spawned projectile from the
    /// weapon blueprint of the unit that fired it.
    fn resolve_projectile_key(
        &self,
        world: &crate::skirmish::Skirmish,
        p: &crate::skirmish::Projectile,
    ) -> (Option<String>, Option<String>) {
        let d2 = |u: &crate::skirmish::Unit| {
            let dx = (u.pos.x - p.start.x) as i128;
            let dy = (u.pos.y - p.start.y) as i128;
            dx * dx + dy * dy
        };
        let lim = 4 * crate::sim::SCALE as i128;
        // Phase 55: shells know their shooter; only legacy projectiles need the scan.
        let known = (p.shooter != 0).then(|| world.unit(p.shooter)).flatten();
        let Some(shooter) = known.or_else(|| {
            world
                .units()
                .filter(|u| u.alive && u.army == p.army)
                .min_by_key(|u| (d2(u), u.id))
                .filter(|u| d2(u) <= lim * lim)
        }) else {
            return (None, None);
        };
        let shooter_type = Some(shooter.type_id.clone());
        if p.is_overcharge {
            return (None, shooter_type);
        }
        let fx = self.fx_info(&shooter.type_id);
        // Phase 208: a per-weapon unit's shell uses its own weapon's `ProjectileId` mesh, and
        // none when that FA projectile has no mesh (Cybran electron bolts are trails / bolts
        // only), never another weapon's.
        if let Some(k) = fx.slot_proj.get(usize::from(p.weapon_slot)) {
            return (k.clone(), shooter_type);
        }
        let mesh_key = if p.is_missile || p.is_nuke { fx.missile_proj } else { fx.shell_proj };
        (mesh_key, shooter_type)
    }

    /// Phase 153: fire and smoke from burning trees (`(point, strength 0..1)`, one call per
    /// sim tick from [`crate::tree_fx::TreeFx::take_fires`]).
    pub fn spawn_tree_fires(&self, fires: &[([f32; 3], f32)]) {
        let mut f = self.frame.borrow_mut();
        for &(p, k) in fires {
            f.vfx.spawn_tree_fire(p, k);
        }
    }

    /// Phase 207: camera shakes of staged nukes since the last call (the live view applies the
    /// ones whose radius reaches the camera).
    pub fn take_nuke_shakes(&self) -> Vec<crate::nuke_fx::Shake> {
        std::mem::take(&mut self.frame.borrow_mut().nuke_shakes)
    }

    /// Phase 207: live particles of the effect pool (the nuke snapshot's budget report).
    pub fn vfx_live(&self) -> usize {
        self.frame.borrow().vfx.active_count()
    }

    /// Phase 207: nukes still playing their stages (tests, the strip report).
    #[allow(dead_code)]
    pub fn live_nukes(&self) -> usize {
        self.frame.borrow().nukes.len()
    }

    /// Phase 76: see `ribbon_wakes` (set by the renderer before each frame).
    pub fn set_ribbon_wakes(&self, on: bool) {
        self.ribbon_wakes.set(on);
    }

    /// Phase 181: stores the current camera & viewport height so projectiles, poly-trails, and
    /// beams apply Phase 140 screen-pixel floors at every zoom level.
    pub fn set_camera_view(&self, camera: &OrbitCamera, viewport_h: f32) {
        let vh = viewport_h.max(1.0);
        self.view_metrics.set(ViewMetrics {
            eye: camera.eye_position(),
            fov_tan_over_h: (camera.fov_y_radians * 0.5).tan() / vh,
            viewport_h: vh,
            active: true,
        });
    }

    /// Phase 181: read-only audit of every non-builder projectile trail, procedural streak/beam,
    /// and weapon/projectile FA beam emitted in the current frame, for length & persistence tests.
    #[allow(dead_code)]
    pub fn audit_projectile_bounds(&self) -> Vec<ProjectileBoundRecord> {
        let f = self.frame.borrow();
        let mut out = Vec::with_capacity(f.trails.len() + f.streaks.len() + f.beams.len());
        for t in &f.trails {
            let n = usize::from(t.count).min(t.pts.len());
            out.push(ProjectileBoundRecord {
                kind: "poly_trail",
                drawn_len: polyline_len(&t.pts[..n]),
                max_allowed_len: t.max_len_m,
            });
        }
        for s in &f.streaks {
            let n = usize::from(s.count).min(s.pts.len());
            out.push(ProjectileBoundRecord {
                kind: if s.is_weapon_beam { "proc_weapon_beam" } else { "proc_tracer" },
                drawn_len: polyline_len(&s.pts[..n]),
                max_allowed_len: s.max_len_m,
            });
        }
        for b in &f.beams {
            if b.is_build {
                continue;
            }
            out.push(ProjectileBoundRecord {
                kind: if b.fade_end { "proj_beam" } else { "fa_weapon_beam" },
                drawn_len: dist3(b.a, b.b),
                max_allowed_len: b.max_len_m,
            });
        }
        out
    }

    /// Phase 208: weapon beams drawn this frame (FA beam layers and procedural fallback beams;
    /// build beams and projectile bolts left out), with the width each is drawn at before the
    /// screen-pixel floor.
    pub fn audit_weapon_beams(&self) -> Vec<WeaponBeamRecord> {
        let f = self.frame.borrow();
        let mut out = Vec::new();
        for b in f.beams.iter().filter(|b| !b.is_build && !b.fade_end) {
            let width_m = if b.fa_width {
                fa_beam_width(&b.beam, b.width_scale, 0.0)
            } else {
                (b.beam.bp.thickness * 4.8 * b.width_scale).clamp(0.10, 4.0)
            };
            out.push(WeaponBeamRecord { width_m, procedural: false, texture: b.beam.bp.texture.clone() });
        }
        for s in f.streaks.iter().filter(|s| s.is_weapon_beam) {
            out.push(WeaponBeamRecord { width_m: s.width.min(s.max_w), procedural: true, texture: String::new() });
        }
        out
    }

    /// Phase 214: starts (or stops) recording the weapon effects the unit pass spawns (the
    /// `weapon-fire parity` harness; off in play).
    pub fn set_fx_audit(&self, on: bool) {
        self.frame.borrow_mut().fx_audit = on.then(Vec::new);
    }

    /// Phase 214: the weapon effects recorded since the last call ([`Self::set_fx_audit`]).
    pub fn take_fx_audit(&self) -> Vec<FxAuditRecord> {
        self.frame.borrow_mut().fx_audit.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Phase 214: the FA emitters (blueprint paths) a shell of weapon `slot` of `type_id` draws:
    /// `(trail, impact)`, the same choice the projectile pass makes ([`shell_weapon_fx`]).
    pub fn shell_fx_ids(&self, type_id: &str, slot: u8) -> (Vec<String>, Vec<String>) {
        let ids = |v: &[crate::effects::CompiledEmitter]| v.iter().map(|e| e.bp.id.clone()).collect();
        shell_weapon_fx(&self.effects, type_id, slot)
            .map_or((Vec::new(), Vec::new()), |w| (ids(&w.trail_emitters), ids(&w.impact)))
    }

    /// Phase 215: ticks a timed charge flash of weapon `slot` leads its shot (`0` = none drawn).
    pub fn charge_lead(&self, type_id: &str, slot: u8) -> u32 {
        if !crate::effects::per_weapon_fx(type_id) {
            return 0;
        }
        self.effects.weapon_slot_fx(type_id, slot).map_or(0, |w| w.charge_lead)
    }

    /// Phase 208: hitscan anti-air visual shots spawned so far and still flying.
    pub fn audit_visual_shot_count(&self) -> usize {
        self.frame.borrow().visual_shots.len()
    }

    /// Phase 208: the projectile mesh key the renderer gives shell `p` (parity harness).
    pub fn projectile_mesh_key(
        &self,
        world: &crate::skirmish::Skirmish,
        p: &crate::skirmish::Projectile,
    ) -> Option<String> {
        self.resolve_projectile_key(world, p).0
    }

    /// Phase 181: count of live visual projectile meshes + trails + tracers + non-build beams in
    /// the current frame (used by regression tests to verify zero persistence after death/impact).
    #[allow(dead_code)]
    pub fn active_projectile_fx_count(&self) -> usize {
        let f = self.frame.borrow();
        let non_build_beams = f.beams.iter().filter(|b| !b.is_build).count();
        f.proj_draw.len() + f.trails.len() + f.streaks.len() + non_build_beams + f.visual_shots.len()
    }

    /// Starts a render frame: advances the render clock, clears the bone palette / icon list and
    /// turns read-only sim state changes (shots, deaths, impacts, shield hits, construction,
    /// motion) into particles and per-unit render history.
    /// `alive` = `world.units()` collected once for the frame (ascending id).
    /// Phase 162: hands this frame's adjacency cable glow to the VFX pass (call after
    /// [`Self::begin_frame`], which clears it).
    pub(crate) fn set_link_fx(&self, verts: Vec<crate::vfx::VfxVertex>, indices: Vec<u32>) {
        self.frame.borrow_mut().link_fx = (verts, indices);
    }

    pub fn begin_frame(
        &self,
        world: &crate::skirmish::Skirmish,
        alive: &[&crate::skirmish::Unit],
        interp: &crate::interp::RenderInterp,
        scmap: &crate::scmap::ScMap,
        viewer: Option<crate::skirmish::ArmyId>,
        zoom_boost: f32,
    ) {
        use crate::flowfield::NavDomain;
        use crate::skirmish::IntelVisibility;
        let mut fr = self.frame.borrow_mut();
        let f = &mut *fr;
        let tick = world.tick();
        if f.primed && tick < f.tick {
            // Backward replay seek / fresh load: drop stale render history so nothing smears.
            f.units = UnitVisTable::default();
            f.dying.clear();
            f.wrecks_seen.clear();
            f.nukes.clear();
            f.nuke_shakes.clear();
            f.deaths.clear();
            f.dead_poses.clear();
            f.prev_proj.clear();
            f.proj_hidden.clear();
            f.proj_kind.clear();
            f.proj_shooter.clear();
            f.proj_muzzle.clear();
            f.proj_air_y.clear();
            f.visual_shots.clear();
            f.shield_fx = Default::default();
            f.primed = false;
            f.last_time = None;
        }
        let t = interp.render_time(tick);
        let dt = match f.last_time {
            Some(lt) => (t - lt).clamp(0.0, 0.25),
            None => 0.0,
        };
        let fx_step =
            !f.primed || (dt > 0.0 && ((t * 10.0).floor() as i64) != (((t - dt).max(0.0) * 10.0).floor() as i64));
        f.time = t;
        f.last_time = Some(t);
        f.dt = dt;
        f.tick = tick;
        f.frame_no += 1;
        let frame_no = f.frame_no;
        f.palette.clear();
        f.icons.clear();
        f.shields.clear();
        f.shield_fx.clear_frame();
        f.proj_draw.clear();
        f.glows.clear();
        f.streaks.clear();
        f.beams.clear();
        f.trails.clear();
        f.link_fx.0.clear();
        f.link_fx.1.clear();
        // Phase 94: the low-end budget governor thins requests and shrinks the class budgets.
        let fx_scale = crate::low_end::fx_scale();
        f.vfx.set_density(crate::vfx::effect_density() * fx_scale);
        f.vfx.set_budget_scale(fx_scale);
        f.builder_origins.clear();

        let scale = crate::sim::SCALE as f32;
        let zb = zoom_boost.max(1.0);
        let water = scmap.water.has_water.then_some(scmap.water.elevation);
        let visible = |u: &crate::skirmish::Unit| match viewer {
            Some(a) => {
                if let Some(cid) = u.carried_by
                    && let Some(carrier) = world.unit(cid)
                {
                    world.intel_visibility(a, carrier) == IntelVisibility::Visible
                } else {
                    world.intel_visibility(a, u) == IntelVisibility::Visible
                }
            }
            None => true,
        };

        let mut army_rgbs = [[0.7f32; 3]; 8];
        for (idx, rgb) in army_rgbs.iter_mut().enumerate() {
            *rgb = crate::play::army_rgb(world, idx as crate::skirmish::ArmyId);
        }
        let army_rgb_fast = |army: crate::skirmish::ArmyId| -> [f32; 3] {
            army_rgbs.get(usize::from(army)).copied().unwrap_or_else(|| crate::play::army_rgb(world, army))
        };

        // Phase 74: align the per-unit render state with this frame's live units (ascending id).
        let sync_span = crate::profiler::scope("render.begin.sync");
        let (is_new, gone) = f.units.sync(alive);
        drop(sync_span);
        let pre_span = crate::profiler::scope("render.begin.pre");

        // Pre-pass (parallel, merged in unit order): refresh type / asset, gather active
        // factories (fresh air takeoff detection), boarding targets (transport load hover/open),
        // carried/docked units and shielded units.
        #[derive(Default)]
        struct PrePass {
            carried: Vec<u32>,
            factories: Vec<(u32, crate::skirmish::ArmyId, f32, f32, f32)>,
            boarding: Vec<(u32, f32)>,
            shield_on: Vec<usize>,
            shield_units: Vec<usize>,
        }
        let (assets, asset_index): (&[UnitRenderAssets], &HashMap<String, usize>) = (&self.assets, &self.asset_index);
        let mut no_ext = vec![(); alive.len()];
        let pres = par_unit_chunks(
            self.render_pool(),
            alive,
            &mut f.units.vis,
            &mut no_ext,
            |out: &mut PrePass, i, u, st, _| {
                st.seen = frame_no;
                if st.type_id != u.type_id {
                    // Phase 218: an in-place upgrade completed. FA destroys the old unit and shows
                    // the new one: no clip state carries over (the T2 factory must not start in
                    // its own upgrade pose).
                    if !st.type_id.is_empty() {
                        st.reset_clips_for_new_type();
                    }
                    st.type_id.clear();
                    st.type_id.push_str(&u.type_id);
                    st.asset_idx = asset_index.get(&u.type_id).copied();
                    st.size_xy = world.catalog().get(&u.type_id).map(|t| [t.size[0] as f32, t.size[1] as f32]);
                }
                if u.carried_by.is_some() {
                    out.carried.push(u.id);
                }
                let fx = match st.asset_idx.and_then(|i| assets.get(i)) {
                    Some(a) => &a.fx,
                    None => default_fx(),
                };
                if fx.is_factory {
                    let fxy = interp.unit_visual_aligned(i, u).xz;
                    out.factories.push((u.id, u.army, fxy[0], fxy[1], (u.radius as f32 / scale).max(2.0)));
                }
                if let Some(crate::skirmish::UnitOrder::Board(tid)) = u.orders.front()
                    && let Some(tr) = world.unit(*tid)
                {
                    let uxy = interp.unit_visual_aligned(i, u).xz;
                    let txy = interp.unit_visual(tr).xz;
                    out.boarding.push((*tid, (uxy[0] - txy[0]).hypot(uxy[1] - txy[1])));
                }
                // Phase 220: FA removes the mesh (and its collision) while it recharges.
                let up = if crate::shield_fx::enabled() {
                    crate::shield_fx::mesh_up(u)
                } else {
                    u.shield_on && u.shield_hp > 0 && u.shield_radius > 0
                };
                if up {
                    out.shield_on.push(i);
                }
                if u.shield_max_hp > 0 {
                    out.shield_units.push(i);
                }
            },
        );
        let mut air_factories: Vec<(u32, crate::skirmish::ArmyId, f32, f32, f32)> = Vec::new();
        let mut boarding_transports: U32Map<f32> = U32Map::default();
        let mut carried_units: Vec<u32> = Vec::new();
        let mut shield_units: Vec<usize> = Vec::new();
        // Active shields: (owner, center, radius, army, rgb).
        let mut shields: Vec<ShieldSphere> = Vec::new();
        for (_, _, p) in pres {
            carried_units.extend(p.carried);
            air_factories.extend(p.factories);
            for (tid, d) in p.boarding {
                let entry = boarding_transports.entry(tid).or_insert(f32::INFINITY);
                if d < *entry {
                    *entry = d;
                }
            }
            for i in p.shield_on {
                let u = alive[i];
                let uvis = interp.unit_visual_aligned(i, u);
                let (c, r) = self.shield_sphere(u, uvis, Some(&*f.units.vis[i]), scmap, t, zb);
                shields.push((u.id, c, r, u.army, army_rgb_fast(u.army)));
            }
            shield_units.extend(p.shield_units);
        }

        drop(pre_span);
        let _sec = crate::profiler::scope("render.begin.units");
        let ctx = UnitPassCtx {
            vm: self.view_metrics.get(),
            world,
            interp,
            scmap,
            assets: &self.assets,
            effects: &self.effects,
            asset_index,
            viewer,
            primed: f.primed,
            t,
            dt,
            tick,
            frame_no,
            zb,
            water,
            army_rgbs,
            air_factories: &air_factories,
            boarding_transports: &boarding_transports,
            shields: &shields,
            ribbon_wakes: self.ribbon_wakes.get(),
        };
        // Per-unit animation state in parallel chunks; side effects come back per chunk and are
        // applied in unit order, so particles (seeded RNG) and beams match a serial pass.
        let outs = par_unit_chunks(
            self.render_pool(),
            alive,
            &mut f.units.vis,
            &mut no_ext,
            |out: &mut UnitPassOut<'_>, i, u, st, _| update_unit_vis(&ctx, i, u, st, is_new[i], out),
        );
        let mut vanished_fx: Vec<(u32, FxUnit)> = Vec::new();
        let mut builders: Vec<BuilderFx> = Vec::new();
        let mut shots: Vec<([f32; 3], [f32; 3])> = Vec::new();
        let mut aa_spawns: Vec<VisualShotSpawn> = Vec::new();
        let mut factory_door_pokes: Vec<u32> = Vec::new();
        for (_, _, o) in outs {
            for op in o.vfx {
                if let Some(a) = f.fx_audit.as_mut() {
                    match &op {
                        VfxOp::Emitters(fx, ..) => {
                            a.push(FxAuditRecord::Emitters(fx.iter().map(|e| e.bp.id.clone()).collect()))
                        }
                        VfxOp::MuzzleFlash(..) => a.push(FxAuditRecord::GenericFlash),
                        VfxOp::Explosion(..) => a.push(FxAuditRecord::GenericExplosion),
                        _ => {}
                    }
                }
                op.apply(&mut f.vfx);
            }
            f.beams.extend(o.beams);
            f.streaks.extend(o.ribbons);
            f.glows.extend(o.glows);
            aa_spawns.extend(o.aa_shots);
            shots.extend(o.shots);
            builders.extend(o.builders);
            for (id, origins) in o.origins {
                f.builder_origins.insert(id, origins);
            }
            vanished_fx.extend(o.vanished);
            factory_door_pokes.extend(o.door_pokes);
        }

        drop(_sec);
        let _sec = crate::profiler::scope("render.begin.carried");
        // Apply factory door pokes triggered by freshly launching aircraft.
        for fid in factory_door_pokes {
            if let Some(fst) = f.units.get_mut(&fid) {
                fst.door_hold_until = fst.door_hold_until.max(t + FACTORY_DOOR_HOLD_SECS);
                fst.door_open = fst.door_open.max(0.85);
            }
        }

        // Second pass for carried/docked units: compute exact staging-pad slots & transport attach-point positions.
        if !carried_units.is_empty() {
            let mut pad_slot_counts: U32Map<usize> = U32Map::default();
            for uid in carried_units {
                let Some(u) = world.unit(uid) else { continue };
                let Some(cid) = u.carried_by else { continue };
                let Some(carrier) = world.unit(cid) else { continue };
                let is_docked = matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Dock(s)) if *s == cid);
                let c_uvis = interp.unit_visual(carrier);
                let c_xy = c_uvis.xz;
                let c_gy = crate::play::sample_terrain_y(scmap, c_xy[0], c_xy[1]);
                let c_rs = if carrier.role.is_structure() { zb.powf(0.45) } else { zb * 1.15 };
                let c_vis = f.units.get(&cid).cloned();
                let c_asset = c_vis.as_ref().and_then(|s| s.asset_idx).and_then(|i| self.assets.get(i));
                let c_rig = c_asset.and_then(|a| a.rig.as_ref());
                let c_alt = if carrier.domain == NavDomain::Air && c_uvis.altitude > 0.0 {
                    let af = c_vis.as_ref().map(|s| s.alt_factor).unwrap_or(1.0);
                    let bob = (t * 1.6 + unit_anim_phase(cid) * std::f32::consts::TAU).sin() * 0.35 * af;
                    (c_uvis.altitude * af + bob).max(0.0)
                } else {
                    c_vis.as_ref().map_or(0.0, |s| s.extra_lift)
                };
                let c_yaw = c_vis
                    .as_ref()
                    .filter(|s| s.heading_init)
                    .map(|s| s.heading)
                    .unwrap_or_else(|| if c_uvis.has_heading { c_uvis.heading } else { 0.0 });
                let c_pitch = c_vis.as_ref().map(|s| s.pitch).unwrap_or(0.0);
                let c_bank = c_vis.as_ref().map(|s| s.bank).unwrap_or(0.0);
                let (cl, cup, cfw) = ypr_basis(c_yaw, c_pitch, c_bank);
                let c_inst = GpuUnitInstance::from_basis(
                    [c_xy[0], c_gy + c_alt, c_xy[1]],
                    cl,
                    cup,
                    cfw,
                    [c_rs; 3],
                    [1.0; 4],
                    [0.0; 4],
                );
                if is_docked {
                    let slot = *pad_slot_counts.entry(cid).and_modify(|n| *n += 1).or_insert(0);
                    let pad_r = (carrier.radius as f32 / scale).max(2.2) * c_rs;
                    let slot_pos = if let Some(r) = c_rig
                        && !r.controls.transport_attach_bones.is_empty()
                    {
                        let (bi, _) = r.controls.transport_attach_bones[slot % r.controls.transport_attach_bones.len()];
                        transform_inst_point(&c_inst, r.bone_norm_pos(bi, crate::sca::AimPose::default()))
                    } else {
                        let ang = slot as f32 * std::f32::consts::FRAC_PI_2 + 0.4;
                        let rad = pad_r * 0.45;
                        [c_xy[0] + ang.cos() * rad, c_gy + c_alt + 0.45 * c_rs, c_xy[1] + ang.sin() * rad]
                    };
                    if let Some(st) = f.units.get_mut(&uid) {
                        st.carried_override_pos = Some(slot_pos);
                        st.carried_override_yaw = Some(c_yaw + slot as f32 * std::f32::consts::FRAC_PI_2);
                        st.carried_override_pitch = 0.0;
                        st.carried_override_roll = 0.0;
                        st.gear_deploy = 1.0;
                    }
                    if visible(carrier) && fx_step && (u.hp < u.max_hp || (tick + u64::from(uid)).is_multiple_of(3)) {
                        f.vfx.spawn_build_spark(slot_pos, [0.35, 0.92, 0.72]);
                    }
                } else {
                    // Slung underneath an air transport at its attach-point bone!
                    let slot = carrier.cargo.iter().position(|&id| id == uid).unwrap_or(0);
                    let slung_pos = if let Some(r) = c_rig
                        && !r.controls.transport_attach_bones.is_empty()
                    {
                        let (bi, _) = r.controls.transport_attach_bones[slot % r.controls.transport_attach_bones.len()];
                        let mut p = transform_inst_point(&c_inst, r.bone_norm_pos(bi, crate::sca::AimPose::default()));
                        p[1] -= 0.45 * c_rs;
                        p
                    } else {
                        let tr_r = (carrier.radius as f32 / scale).max(2.0) * c_rs;
                        let side = if slot % 2 == 0 { -1.0 } else { 1.0 };
                        let row = (slot / 2) as f32 - 0.5;
                        let lp = [side * tr_r * 0.35, -0.55 * c_rs, row * tr_r * 0.35];
                        add_scaled(
                            add_scaled(add_scaled([c_xy[0], c_gy + c_alt, c_xy[1]], cl, lp[0]), cup, lp[1]),
                            cfw,
                            lp[2],
                        )
                    };
                    if let Some(st) = f.units.get_mut(&uid) {
                        st.carried_override_pos = Some(slung_pos);
                        st.carried_override_yaw = Some(c_yaw);
                        st.carried_override_pitch = c_pitch;
                        st.carried_override_roll = c_bank;
                    }
                }
            }
        }

        drop(_sec);
        let _sec = crate::profiler::scope("render.begin.shields");
        // Refresh active shield centers with this frame's updated lift / altitude so mobile shields
        // stay locked onto their unit meshes without a 1-frame lag.
        for s in &mut shields {
            if let Some(u) = world.unit(s.0) {
                let (c, r) = self.shield_sphere(u, interp.unit_visual(u), f.units.get(&u.id), scmap, t, zb);
                s.1 = c;
                s.2 = r;
            }
        }
        // Shield HP drops -> ripple + flash where the incoming fire crossed the dome.
        for &i in &shield_units {
            let u = alive[i];
            let st = &mut *f.units.vis[i];
            if f.primed && u.shield_hp < st.shield_hp {
                if let Some(s) = shields.iter().find(|s| s.0 == u.id) {
                    let (c, r) = (s.1, s.2);
                    let entry = shots.iter().filter_map(|(a, b)| segment_sphere_entry(*a, *b, c, r)).next();
                    let dir = match entry {
                        Some(p) => normalize3(sub3(p, c)),
                        None => {
                            let a = unit_anim_phase(u.id ^ tick as u32) * std::f32::consts::TAU;
                            normalize3([a.cos(), 0.8, a.sin()])
                        }
                    };
                    st.hit_dir = dir;
                    st.hit_at = t;
                    // Phase 220: FA's impact section per hit, turned to the hit.
                    if crate::shield_fx::enabled() && visible(u) {
                        self.shield_fx_hits(&mut f.shield_fx, u, c, r, &shots, dir, t);
                    }
                    if visible(u) {
                        let hit_pos = add_scaled(c, dir, r);
                        let fac = crate::effects::Faction::from_unit_id(&u.type_id);
                        let sh_fx = self.effects.shield_hit_fx(fac);
                        if !sh_fx.is_empty() {
                            f.vfx.spawn_emitters(sh_fx, hit_pos, dir, zb, Some(s.4), crate::vfx::FxClass::Ambient);
                        } else {
                            f.vfx.spawn_shield_hit(hit_pos, s.4);
                        }
                    }
                } else {
                    st.hit_at = t;
                }
            }
            st.shield_hp = u.shield_hp;
        }

        // Shield domes (Fresnel spheres tinted per faction; ripple from the last hit).
        for s in &shields {
            let Some(u) = world.unit(s.0) else {
                continue;
            };
            if !visible(u) {
                continue;
            }
            // Phase 220: FA's look by the shield's own data (content: the procedural dome below).
            if self.push_fa_shield(&mut f.shield_fx, u, s.1, s.2, t) {
                continue;
            }
            let st = f.units.get(&u.id);
            let hp = (u.shield_hp as f32 / u.shield_max_hp.max(1) as f32).clamp(0.0, 1.0);
            let age = st.map(|s| t - s.hit_at).unwrap_or(f32::INFINITY);
            let k = if age.is_finite() && age >= 0.0 { (1.0 - age / SHIELD_HIT_SECS).max(0.0) } else { 0.0 };
            let dir = st.map(|s| s.hit_dir).unwrap_or([0.0, 1.0, 0.0]);
            let rgb = s.4;
            let tint = [0.30 + rgb[0] * 0.7, 0.30 + rgb[1] * 0.7, 0.30 + rgb[2] * 0.7, 0.55 + 0.45 * hp];
            let personal = self.fx_ref(&u.type_id).personal_shield;
            f.shields.push(
                GpuUnitInstance::from_pos_yaw_scale(
                    s.1,
                    0.0,
                    0.0,
                    s.2,
                    tint,
                    [hp, k, f32::from(u8::from(personal)), 0.0],
                )
                .with_extra([dir[0], dir[1], dir[2], if k > 0.0 { age } else { 0.0 }]),
            );
        }

        drop(_sec);
        let _sec = crate::profiler::scope("render.begin.gone");
        // Units gone since the last frame: start their death clip (if the type has one and was on
        // screen), otherwise just drop their history. Only scan `f.units` when someone disappeared.
        {
            for (id, st) in gone {
                let st = *st;
                if f.primed
                    && let Some(d) = st.vis_fx
                {
                    vanished_fx.push((id, d));
                }
                // Preserve dying attitude so land/air/naval wrecks settle cleanly from it.
                if f.primed {
                    let was_air = st
                        .asset_idx
                        .and_then(|i| self.assets.get(i))
                        .is_some_and(|a| a.fx.motion_kind == MotionAnimKind::FlightModel);
                    let world_y = st
                        .last_inst
                        .filter(|_| st.last_inst_frame + 3 >= frame_no)
                        .map(|i| i.row1[3])
                        .or_else(|| st.vis_fx.map(|d| d.pos[1]))
                        .unwrap_or(0.0);
                    f.dead_poses.insert(
                        id,
                        DeadPose { yaw: st.heading, pitch: st.pitch, roll: st.bank, world_y, was_air, impacted: false },
                    );
                }
                let on_screen = f.primed && st.last_inst_frame + 3 >= frame_no;
                // Phase 217: FA's death thread for this type and place (clip by weight, timing,
                // explosions, wreck moment), drawn by a `DeathRun`.
                if f.primed
                    && crate::death_fx::enabled()
                    && let (Some(d), Some(a)) = (st.vis_fx, st.asset_idx.and_then(|i| self.assets.get(i)))
                {
                    let ctx = death_ctx(id, &st, d, a, scmap, water, on_screen, zb);
                    let plan = crate::death_fx::plan(&a.fx.death, &ctx);
                    f.deaths.push(crate::death_fx::DeathRun::new(&plan, &a.fx.death, &ctx));
                    if on_screen
                        && let Some(inst) = st.last_inst
                        && plan.hold > 0.0
                    {
                        let (clip, rate) = plan.clip.map_or((None, 1.0), |(c, r)| (Some(c), r));
                        let secs = plan.hold.min(DEATH_FA_MAX_SECS);
                        f.dying.push(Dying {
                            id,
                            type_id: st.type_id,
                            inst,
                            start: t,
                            clip,
                            rate,
                            secs,
                            sunk: plan.sinks,
                        });
                    }
                    continue;
                }
                if !on_screen {
                    continue;
                }
                if let (Some(inst), Some(rig)) =
                    (st.last_inst, st.asset_idx.and_then(|i| self.assets.get(i)).and_then(|a| a.rig.as_ref()))
                    && !rig.death.is_empty()
                {
                    let clip = (id as usize) % rig.death.len();
                    let secs = rig.death[clip].play_secs().clamp(0.3, DEATH_MAX_SECS) + DEATH_HOLD_SECS;
                    let rate = rig.death[clip].rate;
                    f.dying.push(Dying {
                        id,
                        type_id: st.type_id,
                        inst,
                        start: t,
                        clip: Some(clip),
                        rate,
                        secs,
                        sunk: false,
                    });
                }
            }
        }
        if f.primed && !vanished_fx.is_empty() {
            vanished_fx.sort_unstable_by_key(|(id, _)| *id);
            let staged = crate::death_fx::enabled();
            for (_, d) in vanished_fx {
                // Phase 144: every death flashes light onto the terrain around it (Phase 217:
                // FA's `CreateFlash` light comes with the death's explosions).
                if !staged {
                    f.vfx.spawn_ground_flash(d.pos, if d.acu { 34.0 } else { (d.radius * zb * 2.2).clamp(2.0, 26.0) });
                }
                if d.acu && crate::nuke_fx::enabled() {
                    // Phase 207: FA's ACU death weapons spawn their faction's strategic-nuke
                    // controller (UEL0001 TIFMissileNukeCDR → UEFNukeEffectController01, UAL0001
                    // AIFQuantumWarhead02, URL0001 CIFEMPFluxWarhead02, XSL0001
                    // InainoEffectController01): the same staged look.
                    let ground = [d.pos[0], crate::play::sample_terrain_y(scmap, d.pos[0], d.pos[2]), d.pos[2]];
                    f.nukes.push(crate::nuke_fx::NukeSequence::impact(
                        ground,
                        crate::nuke_fx::NukeLook::of_army(world, d.army),
                    ));
                } else if d.acu {
                    if !self.effects.nuke.is_empty() {
                        f.vfx.spawn_emitters(
                            &self.effects.nuke,
                            d.pos,
                            [0.0, 1.0, 0.0],
                            2.5,
                            None,
                            crate::vfx::FxClass::Burst,
                        );
                    }
                    f.vfx.spawn_acu_nuke(d.pos);
                } else if staged {
                    // Phase 217: the death's `DeathRun` plays FA's explosions.
                } else {
                    let rad = d.radius * zb * 1.4;
                    let exp_fx = self.effects.explosion_fx(rad);
                    if !exp_fx.is_empty() {
                        f.vfx.spawn_emitters(
                            exp_fx,
                            d.pos,
                            [0.0, 1.0, 0.0],
                            (rad * 0.45).clamp(0.6, 4.0),
                            None,
                            crate::vfx::FxClass::Burst,
                        );
                    } else {
                        f.vfx.spawn_explosion(d.pos, rad);
                    }
                }
            }
        }

        drop(_sec);
        let _sec = crate::profiler::scope("render.begin.wrecks");
        // Wrecks: remember when each appeared (sinking clock) and bubble while settling in water.
        let mut wreck_count = 0usize;
        let dying_ids: Option<BTreeSet<u32>> = (!f.dying.is_empty()).then(|| f.dying.iter().map(|d| d.id).collect());
        for w in world.wrecks() {
            wreck_count += 1;
            let entry = f.wrecks_seen.entry(w.id).or_insert((if f.primed { t } else { f32::NEG_INFINITY }, frame_no));
            entry.1 = frame_no;
            let since = entry.0;
            let age = t - since;
            let wx = w.pos.x as f32 / scale;
            let wz = w.pos.y as f32 / scale;
            let floor = crate::scene::sample_scmap_height(scmap, wx, wz);
            let surface_y = water.map(|wl| floor.max(wl)).unwrap_or(floor);
            if !dying_ids.as_ref().is_some_and(|s| s.contains(&w.id)) {
                // Crashing air wreck smoke trail & ground impact puff.
                if let Some(dp) = f.dead_poses.get_mut(&w.id)
                    && dp.was_air
                    && !dp.impacted
                {
                    let start_dy = (dp.world_y - surface_y).max(0.0);
                    let (dy, _, _, hit) = air_wreck_fall(age, WRECK_AIR_FALL_SECS, start_dy, w.id);
                    if hit {
                        dp.impacted = true;
                        let spec = self.asset(&w.type_id).map(|a| &a.fx.death);
                        if let Some(spec) = spec.filter(|_| crate::death_fx::enabled()) {
                            // Phase 217: `AirUnit.OnImpact` → the death thread on the ground.
                            let wet = water.is_some_and(|wl| floor < wl - 0.1);
                            let ctx = crate::death_fx::DeathCtx {
                                unit_id: w.id,
                                pos: [wx, surface_y, wz],
                                yaw: dp.yaw,
                                layer: if wet { crate::death_fx::layer::WATER } else { crate::death_fx::layer::LAND },
                                radius: 1.0,
                                clip_secs: Vec::new(),
                                bones: Vec::new(),
                                scale: 1.0,
                            };
                            let plan = crate::death_fx::impact_plan(spec, &ctx);
                            f.deaths.push(crate::death_fx::DeathRun::new(&plan, spec, &ctx));
                        } else {
                            f.vfx.spawn_explosion([wx, surface_y + 0.5, wz], 1.1 * zb);
                        }
                    } else if fx_step && (tick + u64::from(w.id)).is_multiple_of(2) {
                        f.vfx.spawn_missile_trail([wx, surface_y + dy, wz]);
                    }
                }
                // Deep-water wreck sinking bubbles & surface foam.
                if let Some(wl) = water
                    && age < WRECK_SINK_SECS
                    && floor < wl - 0.5
                    && fx_step
                    && (tick + u64::from(w.id)).is_multiple_of(2)
                {
                    f.vfx.spawn_wake([wx, wl + 0.06, wz], [0.0; 3], 0.9 * zb.sqrt());
                    f.vfx.spawn_bubbles([wx, wl + 0.1, wz]);
                }
            }
        }
        if f.wrecks_seen.len() > wreck_count {
            f.wrecks_seen.retain(|_, (_, sf)| *sf == frame_no);
            f.dead_poses.retain(|id, _| f.wrecks_seen.contains_key(id) || f.dying.iter().any(|d| d.id == *id));
        }
        // Finished death clips: the wreck (same id) appears now, with a puff of smoke.
        let mut finished = Vec::new();
        f.dying.retain(|d| {
            let keep = t - d.start < d.secs;
            if !keep {
                finished.push((d.id, [d.inst.row0[3], d.inst.row1[3], d.inst.row2[3]], d.sunk));
            }
            keep
        });
        let staged = crate::death_fx::enabled();
        for (id, p, sunk) in finished {
            if let Some((s, _)) = f.wrecks_seen.get_mut(&id) {
                // Phase 217: a ship's sinking clip already took it down; its (sim) wreck
                // rests on the bed.
                *s = if sunk { f32::NEG_INFINITY } else { t };
            }
            if !staged {
                f.vfx.spawn_explosion(add_scaled(p, [0.0, 1.0, 0.0], 0.6 * zb), 0.7 * zb);
            }
        }

        drop(_sec);
        let _sec = crate::profiler::scope("render.begin.proj");
        // Projectiles: true 3D direct-fire trajectories, curved artillery/missile arcs,
        // blueprint-scale meshes + glow, layered FA poly-trails & BeamName bolts/exhausts,
        // speed-tied procedural tracers, hitscan AA visual shots, and real hit-point impacts.
        let vm = self.view_metrics.get();
        let shutter_secs = if f.primed && dt > 0.0 { dt.clamp(0.025, 0.08) } else { 0.05 };
        let projs: Vec<&crate::skirmish::Projectile> = world.projectiles().collect();
        let proj_count = projs.len();
        // Aircraft aloft (army, x, z, altitude), gathered once on the first new flak shell of the
        // frame instead of a scan over every unit per shell.
        let mut aloft: Option<Vec<(crate::skirmish::ArmyId, f32, f32, f32)>> = None;
        for p in &projs {
            if let std::collections::hash_map::Entry::Vacant(e) = f.proj_kind.entry(p.id) {
                let (k, shooter_tid) = self.resolve_projectile_key(world, p);
                e.insert(k.map(Arc::from));
                if let Some(tid) = shooter_tid {
                    f.proj_shooter.insert(p.id, tid);
                }
                if p.shooter != 0
                    && let Some(mp) = f.units.get(&p.shooter).and_then(|s| s.last_muzzle_pos)
                {
                    let sx = p.start.x as f32 / scale;
                    let sz = p.start.y as f32 / scale;
                    if (mp[0] - sx).hypot(mp[2] - sz) <= 6.0 {
                        f.proj_muzzle.insert(p.id, mp);
                    }
                }
                // A flak shell flies up to the aircraft it was fired at, not along the ground
                // to the point under it: the height of the nearest enemy aircraft at its aim
                // point when it appears (a usual flight height when none is there any more).
                if p.target_air && !p.direct && p.drop_alt == 0 {
                    let (tx, tz) = (p.target.x as f32 / scale, p.target.y as f32 / scale);
                    let air = aloft.get_or_insert_with(|| {
                        world
                            .units()
                            .filter(|o| o.alive && o.domain == NavDomain::Air && o.altitude > 0)
                            .map(|o| {
                                (o.army, o.pos.x as f32 / scale, o.pos.y as f32 / scale, o.altitude as f32 / scale)
                            })
                            .collect()
                    });
                    let alt = air
                        .iter()
                        .filter(|o| o.0 != p.army)
                        .map(|&(_, ox, oz, oalt)| {
                            let (dx, dz) = (ox - tx, oz - tz);
                            (dx * dx + dz * dz, oalt)
                        })
                        .filter(|&(d2, _)| d2 <= 40.0 * 40.0)
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map_or(FLAK_DEFAULT_BURST_ALT, |(_, a)| a);
                    f.proj_air_y.insert(p.id, crate::play::sample_terrain_y(scmap, tx, tz) + alt);
                }
            }
        }
        struct ProjOut<'e> {
            id: u32,
            pos: [f32; 3],
            dir: [f32; 3],
            target_pos: [f32; 3],
            dist_travelled: f32,
            total_path_len: f32,
            speed_mps: f32,
            speed_per_tick: f32,
            t_frac: f32,
            r: f32,
            len: f32,
            pscale: f32,
            key: Option<&'e Arc<str>>,
            shooter_tid: Option<&'e str>,
            wfx: Option<&'e crate::effects::UnitWeaponFx>,
            prev_trail_tail: Option<[f32; 3]>,
        }
        let (proj_kind, proj_shooter, proj_muzzle) = (&f.proj_kind, &f.proj_shooter, &f.proj_muzzle);
        let proj_air_y = &f.proj_air_y;
        let proj_outs: Vec<Vec<ProjOut<'_>>> = {
            let prev_proj = &f.prev_proj;
            let (effects, proj_meshes): (&crate::effects::EffectLibrary, &BTreeMap<String, ProjMesh>) =
                (&self.effects, &self.proj_meshes);
            par_chunks(self.render_pool(), &projs, PROJ_CHUNK_MIN, |out: &mut Vec<ProjOut<'_>>, idx, p| {
                let pvis = interp.proj_visual_aligned(idx, p);
                let sx = p.start.x as f32 / scale;
                let sz = p.start.y as f32 / scale;
                let tx = p.target.x as f32 / scale;
                let tz = p.target.y as f32 / scale;
                let hd = [tx - sx, tz - sz];
                let hdist = (hd[0] * hd[0] + hd[1] * hd[1]).sqrt();
                let arc_h = p.arc_height as f32 / scale;
                let (pos, dir, start_pos, target_pos, total_path_len) = if p.direct {
                    let has_3d_z = p.start_z != 0 || p.target_z != 0 || p.z != 0;
                    let sy = if has_3d_z {
                        p.start_z as f32 / scale
                    } else {
                        crate::play::sample_terrain_y(scmap, sx, sz) + 1.2
                    };
                    let ty = if has_3d_z {
                        p.target_z as f32 / scale
                    } else {
                        crate::play::sample_terrain_y(scmap, tx, tz) + 1.2
                    };
                    let cy = if has_3d_z {
                        pvis.y
                    } else {
                        crate::play::sample_terrain_y(scmap, pvis.xz[0], pvis.xz[1]) + 1.2
                    };
                    let mut raw_pos = [pvis.xz[0], cy, pvis.xz[1]];
                    let mut sp = [sx, sy, sz];
                    // Smoothly blend out of the real muzzle bone over the first 25% of flight so
                    // direct-fire bolts leave the gun barrel tip without popping.
                    if let Some(&mp) = proj_muzzle.get(&p.id) {
                        sp = mp;
                        let blend = (1.0 - pvis.t_frac * 4.0).clamp(0.0, 1.0);
                        if blend > 0.0 {
                            let off = sub3(mp, [sx, sy, sz]);
                            raw_pos = add_scaled(raw_pos, off, blend);
                        }
                    }
                    let tp = [tx, ty, tz];
                    let seg = sub3(tp, [sx, sy, sz]);
                    let tot = dot3(seg, seg).sqrt().max(0.1);
                    (raw_pos, normalize3(seg), sp, tp, tot)
                } else if let Some(&air_y) = proj_air_y.get(&p.id) {
                    let sp = proj_muzzle.get(&p.id).copied().unwrap_or([
                        sx,
                        crate::play::sample_terrain_y(scmap, sx, sz) + 1.2,
                        sz,
                    ]);
                    let (pos, dir, tp, tot) = flak_shell_pose(sp, [sx, sz], [tx, air_y, tz], pvis.xz, pvis.t_frac);
                    (pos, dir, sp, tp, tot)
                } else if p.drop_alt > 0 {
                    // Phase 259: a bomb falls from the bomber's height onto its point.
                    let g0 = crate::play::sample_terrain_y(scmap, sx, sz);
                    let g1 = crate::play::sample_terrain_y(scmap, tx, tz);
                    let h = p.drop_alt as f32 / scale;
                    let (pos, dir) = bomb_fall_pose([sx, sz], [tx, tz], g0, g1, h, pvis.t_frac);
                    let tot = (hdist * hdist + (g0 + h - g1).powi(2)).sqrt().max(0.1);
                    (pos, dir, [sx, g0 + h, sz], [tx, g1, tz], tot)
                } else {
                    let kind = ArcKind::of(p);
                    let (h, dh) = arc_profile(kind, pvis.t_frac);
                    let gy = crate::play::sample_terrain_y(scmap, pvis.xz[0], pvis.xz[1]);
                    let cur_pos = [pvis.xz[0], gy + 1.2 + h * arc_h, pvis.xz[1]];
                    let sy = crate::play::sample_terrain_y(scmap, sx, sz) + 1.2;
                    let ty = crate::play::sample_terrain_y(scmap, tx, tz) + 0.35;
                    let dir = normalize3([hd[0], dh * arc_h, hd[1]]);
                    let tot = (hdist * hdist + (arc_h * 1.6).powi(2)).sqrt().max(0.1);
                    (cur_pos, dir, [sx, sy, sz], [tx, ty, tz], tot)
                };
                let dist_travelled = dist3(start_pos, pos);
                let speed_per_tick = (p.speed as f32 / scale).max(0.2);
                let speed_mps = speed_per_tick * crate::sim::TICK_HZ as f32;
                let r = if p.is_nuke { 18.0 } else { (p.splash_radius as f32 / scale).max(0.8) };
                let key = proj_kind.get(&p.id).and_then(Option::as_ref);
                let shooter_tid = proj_shooter.get(&p.id).map(String::as_str);
                // Phase 208: a per-weapon unit's shell carries its own weapon's FA effects.
                let wfx = shooter_tid.and_then(|tid| shell_weapon_fx(effects, tid, p.weapon_slot));
                let mesh_len = key.and_then(|k| proj_meshes.get(&**k)).map(|m| m.length);
                // Phase 181: draw projectile meshes at exact blueprint scale (`UniformScale`),
                // lifting ONLY at zoom-out to meet the Phase 140 screen-pixel floor.
                let (min_px, max_len_m, max_mul) = if p.is_nuke {
                    (10.0, 14.0, 2.5)
                } else if p.is_missile {
                    (6.5, 5.0, 2.8)
                } else {
                    (4.0, 2.2, 2.6)
                };
                let px_len_m = vm.px_to_world(pos, min_px).min(max_len_m);
                let pscale = match mesh_len {
                    Some(l) => (px_len_m / l).clamp(1.0, (max_len_m / l).min(max_mul).max(1.0)),
                    None => 1.0,
                };
                let len = mesh_len.map(|l| l * pscale).unwrap_or_else(|| px_len_m.clamp(0.4, max_len_m));
                let prev_trail_tail = prev_proj.get(&p.id).map(|pp| pp.last_trail_tail);
                out.push(ProjOut {
                    id: p.id,
                    pos,
                    dir,
                    target_pos,
                    dist_travelled,
                    total_path_len,
                    speed_mps,
                    speed_per_tick,
                    t_frac: pvis.t_frac,
                    r,
                    len,
                    pscale,
                    key,
                    shooter_tid,
                    wfx,
                    prev_trail_tail,
                });
            })
        };
        // Phase 159: enemy shots are drawn only inside the viewer team's vision / omni (FA hides
        // projectile entities in the fog); own and allied shots always show.
        let fog = viewer.map(|a| (a, VisionCircles::of(world, a)));
        let proj_seen = |army: crate::skirmish::ArmyId, pos: [f32; 3]| match &fog {
            Some((a, c)) => world.are_allies(*a, army) || c.sees(pos[0], pos[2]),
            None => true,
        };
        for (o, p) in proj_outs.into_iter().flatten().zip(&projs) {
            let ProjOut {
                id,
                pos,
                dir,
                target_pos,
                dist_travelled,
                total_path_len,
                speed_mps,
                speed_per_tick,
                t_frac,
                r,
                len,
                pscale,
                key,
                shooter_tid,
                wfx: proj_wfx,
                prev_trail_tail,
            } = o;
            let tail = add_scaled(pos, dir, -len * 0.5);
            // Phase 208: an FA beam weapon the sim flies as an area shell (`DamageRadius > 0`:
            // Monkeylord microwave laser, ACU MLG) is drawn as its beam at the shooter, not as
            // a second shell.
            let beam_stand_in = p.weapon_slot != crate::skirmish::NO_BP_SLOT
                && shooter_tid.is_some_and(crate::effects::per_weapon_fx)
                && proj_wfx.is_some_and(|w| w.beam.is_some());
            if beam_stand_in || !proj_seen(p.army, pos) {
                f.proj_hidden.insert(id, ());
                f.prev_proj.insert(
                    id,
                    PrevProj {
                        army: p.army,
                        nuke: p.is_nuke,
                        last_pos: pos,
                        last_dir: dir,
                        target_pos,
                        speed_per_tick,
                        direct: p.direct,
                        t_frac,
                        last_trail_tail: tail,
                        r,
                        frame_no,
                        bomb: p.drop_alt > 0,
                        slot: p.weapon_slot,
                        air_burst: p.target_air && !p.direct && p.drop_alt == 0,
                        aa: p.shell.aa,
                    },
                );
                continue;
            }
            f.proj_hidden.remove(&id);
            let rgb = army_rgb_fast(p.army);
            let style = projectile_style(shooter_tid.unwrap_or(""), rgb);
            let mut next_trail_tail = prev_trail_tail.unwrap_or(tail);
            let trail_scale = proj_wfx.map_or(1.0, |w| w.trail_scale);

            if p.is_overcharge {
                let max_oc_len = 5.5f32;
                let tlen = (speed_mps * shutter_secs * 1.4).clamp(1.6, max_oc_len).min(dist_travelled);
                f.glows.push((pos, 1.35, 7.5, 4.0, [0.45, 0.96, 1.0, 0.98]));
                if tlen >= 0.08 {
                    let (pts, count) = sample_trail_curve(p, scmap, pos, dir, t_frac, total_path_len, tlen, scale);
                    if count >= 2 {
                        f.streaks.push(RibbonDraw {
                            pts,
                            count,
                            width: 0.72,
                            min_px: 4.5,
                            max_w: 2.2,
                            head_color: [0.80, 1.0, 1.0, 0.98],
                            tail_color: [0.22, 0.78, 1.0, 0.85],
                            additive: true,
                            taper_tail: true,
                            max_len_m: max_oc_len,
                            is_weapon_beam: false,
                        });
                    }
                }
                next_trail_tail = tail;
            } else if p.is_missile || p.is_nuke {
                // Missile / nuke thruster core glow + FA exhaust beam + poly-trails + continuous smoke.
                let (glow_base, glow_px, glow_max) = if p.is_nuke { (2.6, 10.0, 7.5) } else { (0.85, 5.5, 2.8) };
                f.glows.push((tail, glow_base, glow_px, glow_max, style.exhaust));

                // Attached FA missile exhaust flame (`BeamName`, negative `Length` in FA).
                if let Some(pbeam) = proj_wfx.and_then(|w| w.proj_beam.as_ref()).filter(|b| b.bp.length <= 30.0) {
                    let blen = pbeam.bp.length.min(dist_travelled + 0.35);
                    if blen >= 0.05 {
                        f.beams.push(BeamDraw {
                            a: tail,
                            b: add_scaled(tail, dir, -blen),
                            beam: (**pbeam).clone(),
                            width_scale: 1.0,
                            min_px: 2.2,
                            fade_end: true,
                            tint: None,
                            max_len_m: pbeam.bp.length,
                            is_build: false,
                            fa_width: false,
                        });
                    }
                } else {
                    // Fallback / content-faction rocket thruster plume.
                    let max_ex: f32 = if p.is_nuke { 4.2 } else { 1.6 };
                    let ex_len = (if p.is_nuke { 3.5f32 } else { 1.15f32 }).min(dist_travelled + 0.25).min(max_ex);
                    if ex_len >= 0.06 {
                        let (pts, count) =
                            sample_trail_curve(p, scmap, tail, dir, t_frac, total_path_len, ex_len, scale);
                        if count >= 2 {
                            f.streaks.push(RibbonDraw {
                                pts,
                                count,
                                width: if p.is_nuke { 0.9 } else { 0.28 },
                                min_px: if p.is_nuke { 4.5 } else { 2.4 },
                                max_w: if p.is_nuke { 2.4 } else { 1.1 },
                                head_color: [1.0, 0.96, 0.78, 0.98],
                                tail_color: style.exhaust,
                                additive: true,
                                taper_tail: true,
                                max_len_m: max_ex,
                                is_weapon_beam: false,
                            });
                        }
                    }
                }

                // Layered FA poly-trails on missiles (e.g. Aeon serpentine / Seraphim Laanse).
                if let Some(w) = proj_wfx {
                    for poly in &w.poly_trails {
                        let tlen = poly.bp.trail_length.min(dist_travelled);
                        if tlen < 0.06 {
                            continue;
                        }
                        let (pts, count) = sample_trail_curve(p, scmap, tail, dir, t_frac, total_path_len, tlen, scale);
                        if count >= 2 {
                            f.trails.push(TrailDraw {
                                pts,
                                count,
                                trail: Arc::clone(poly),
                                min_px: if poly.bp.blend_mode.is_additive() { 2.0 } else { 1.6 },
                                max_w: (poly.bp.size * 3.5).clamp(0.65, 2.4),
                                max_len_m: poly.bp.trail_length,
                            });
                        }
                    }
                }

                // Continuous missile smoke emitters along the flight path.
                let fa_trails = proj_wfx.map(|w| w.trail_emitters.as_slice()).unwrap_or(&[]);
                let spacing = if p.is_nuke { 1.4 } else { 0.85 };
                match prev_trail_tail {
                    Some(a) if f.primed => {
                        if dist3(a, tail) >= spacing {
                            for q in points_along(a, tail, spacing, 16) {
                                if !fa_trails.is_empty() {
                                    f.vfx.spawn_emitter(
                                        &fa_trails[0],
                                        q,
                                        [-dir[0], -dir[1], -dir[2]],
                                        0.75 * trail_scale,
                                        None,
                                        crate::vfx::FxClass::Trail,
                                    );
                                } else {
                                    f.vfx.spawn_missile_trail(q);
                                }
                            }
                            next_trail_tail = tail;
                        }
                    }
                    _ => {
                        let seed_n = ((dist_travelled / spacing).floor() as usize).clamp(1, 5);
                        for i in 0..seed_n {
                            let q = add_scaled(tail, dir, -(i as f32) * spacing);
                            if !fa_trails.is_empty() {
                                f.vfx.spawn_emitter(
                                    &fa_trails[0],
                                    q,
                                    [-dir[0], -dir[1], -dir[2]],
                                    0.75 * trail_scale,
                                    None,
                                    crate::vfx::FxClass::Trail,
                                );
                            } else {
                                f.vfx.spawn_missile_trail(q);
                            }
                        }
                        next_trail_tail = tail;
                    }
                }
            } else {
                // Direct-fire shells, laser/plasma bolts, and arcing artillery shells.
                let is_arty = !p.direct && p.arc_height > 0;
                let mut drew_fa_ribbon = false;

                // 1. All layered FA `PolyTrails` (e.g. UEF Gauss bolt+wake, Cybran red laser+smoke,
                //    Seraphim spectra outer+inner), strictly <= blueprint `TrailLength` & `dist_travelled`.
                if let Some(w) = proj_wfx {
                    for poly in &w.poly_trails {
                        let tlen = poly.bp.trail_length.min(dist_travelled);
                        if tlen < 0.05 {
                            continue;
                        }
                        let (pts, count) = sample_trail_curve(p, scmap, pos, dir, t_frac, total_path_len, tlen, scale);
                        if count >= 2 {
                            let is_add = poly.bp.blend_mode.is_additive();
                            f.trails.push(TrailDraw {
                                pts,
                                count,
                                trail: Arc::clone(poly),
                                min_px: if is_add { 2.4 } else { 1.6 },
                                max_w: (poly.bp.size * 3.6).clamp(0.60, 2.2),
                                max_len_m: poly.bp.trail_length,
                            });
                            drew_fa_ribbon = true;
                        }
                    }
                    // 2. Attached FA `BeamName` bolt (`SingleBeamProjectile`: tank/ship shells, lasers).
                    if let Some(pbeam) = w.proj_beam.as_ref().filter(|b| b.bp.length <= 30.0) {
                        let blen = pbeam.bp.length.min(dist_travelled);
                        if blen >= 0.05 {
                            f.beams.push(BeamDraw {
                                a: pos,
                                b: add_scaled(pos, dir, -blen),
                                beam: (**pbeam).clone(),
                                width_scale: 1.0,
                                min_px: 2.4,
                                fade_end: true,
                                tint: None,
                                max_len_m: pbeam.bp.length,
                                is_build: false,
                                fa_width: false,
                            });
                            drew_fa_ribbon = true;
                        }
                    }
                }

                // 3. Speed- & frame-time-tied procedural tapered tracer when no FA poly-trail /
                //    proj-beam exists (content factions, `FA_PATH=/nonexistent`, or mortar-only emitters).
                //    Phase 259: never on a falling bomb (FA bombs draw no tracer).
                let is_bomb = p.drop_alt > 0;
                if !drew_fa_ribbon && !is_bomb {
                    let (max_len, min_len, base_w, h_col, t_col) = if is_arty {
                        (3.0f32, 0.75f32, 0.28f32, style.arty_head, style.arty_tail)
                    } else {
                        (4.2f32, 0.85f32, 0.24f32, style.head, style.tail)
                    };
                    let tlen = (speed_mps * shutter_secs).clamp(min_len, max_len).min(dist_travelled);
                    if tlen >= 0.06 {
                        let (pts, count) = sample_trail_curve(p, scmap, pos, dir, t_frac, total_path_len, tlen, scale);
                        if count >= 2 {
                            f.streaks.push(RibbonDraw {
                                pts,
                                count,
                                width: base_w,
                                min_px: if is_arty { 2.8 } else { 2.6 },
                                max_w: 1.4,
                                head_color: h_col,
                                tail_color: t_col,
                                additive: true,
                                taper_tail: true,
                                max_len_m: max_len,
                                is_weapon_beam: false,
                            });
                        }
                    }
                }

                // 4. Crisp luminous projectile head glow (colored by the FA poly-trail ramp or
                //    faction palette; Phase 140 pixel floor keeps shells readable at play zoom!).
                let glow_col = proj_wfx
                    .and_then(|w| w.poly_trails.iter().find(|t| t.bp.blend_mode.is_additive()))
                    .map(|t| {
                        let c = t.ramp.sample(0.15);
                        [c[0].max(0.25), c[1].max(0.25), c[2].max(0.25), c[3].max(0.75)]
                    })
                    .unwrap_or(if is_arty { style.arty_head } else { style.glow });
                let (glow_base, glow_px, glow_max) = if is_arty {
                    (0.65, 5.0, 2.2)
                } else if key.is_some() {
                    (0.45, 4.0, 1.6)
                } else {
                    (0.55, 4.5, 1.9)
                };
                // Phase 259: a bomb with its FA mesh shows the mesh alone (no head glow).
                // A flak shell is a small round: its FA mesh alone, or a faint point without one
                // (the full head glow drew every shell of a salvo as a white blob).
                let is_flak = p.target_air && !p.direct && !is_bomb;
                if is_flak && key.is_none() {
                    f.glows.push((pos, glow_base * 0.5, 2.5, 0.7, glow_col));
                } else if !((is_bomb || is_flak) && key.is_some()) {
                    f.glows.push((pos, glow_base, glow_px, glow_max, glow_col));
                }

                // 5. Continuous FA `FxTrails` emitter particles (mortar smoke, plasma sparks, etc.).
                if let Some(w) = proj_wfx
                    && !w.trail_emitters.is_empty()
                {
                    let spacing = if is_arty { 1.1 } else { 1.4 };
                    let emit = match prev_trail_tail {
                        Some(a) if f.primed => dist3(a, tail) >= spacing,
                        _ => (tick + u64::from(id)).is_multiple_of(2),
                    };
                    if emit {
                        f.vfx.spawn_emitter(
                            &w.trail_emitters[0],
                            tail,
                            [-dir[0], -dir[1], -dir[2]],
                            0.55 * trail_scale,
                            None,
                            crate::vfx::FxClass::Trail,
                        );
                        next_trail_tail = tail;
                    }
                } else if is_arty {
                    // Procedural / content-faction artillery smoke trail puff along the arc.
                    let spacing = 1.6;
                    let emit = match prev_trail_tail {
                        Some(a) if f.primed => dist3(a, tail) >= spacing,
                        _ => (tick + u64::from(id)).is_multiple_of(2),
                    };
                    if emit {
                        f.vfx.spawn_missile_trail(tail);
                        next_trail_tail = tail;
                    }
                }
            }
            f.prev_proj.insert(
                id,
                PrevProj {
                    army: p.army,
                    nuke: p.is_nuke,
                    last_pos: pos,
                    last_dir: dir,
                    target_pos,
                    speed_per_tick,
                    direct: p.direct,
                    t_frac,
                    last_trail_tail: next_trail_tail,
                    r,
                    frame_no,
                    bomb: p.drop_alt > 0,
                    slot: p.weapon_slot,
                    air_burst: p.target_air && !p.direct && p.drop_alt == 0,
                    aa: p.shell.aa,
                },
            );
            if key.is_some() {
                f.proj_draw.push(ProjDraw { key: key.cloned(), pos, dir, scale: pscale, tint: rgb });
            }
        }
        // Vanished projectiles: spawn impact at the REAL hit point!
        if f.prev_proj.len() > proj_count {
            let mut vanished_proj: Vec<(u32, PrevProj)> =
                f.prev_proj.iter().filter(|(_, pp)| pp.frame_no != frame_no).map(|(&id, &pp)| (id, pp)).collect();
            vanished_proj.sort_unstable_by_key(|(id, _)| *id);
            for (id, pp) in vanished_proj {
                f.prev_proj.remove(&id);
                f.proj_muzzle.remove(&id);
                f.proj_air_y.remove(&id);
                let shooter_tid = f.proj_shooter.remove(&id);
                // Phase 159: no impact burst for a shot that vanished in the fog.
                let hidden = f.proj_hidden.remove(&id).is_some();
                // Rules 52: a bullet or missile that flew out of its life leaves no burst; one
                // that ended at an enemy aircraft does.
                let aa_reach = pp.speed_per_tick * 1.6 + 3.0;
                let aa_miss = pp.aa
                    && !world.units().any(|o| {
                        o.alive
                            && o.domain == NavDomain::Air
                            && o.army != pp.army
                            && (o.pos.x as f32 / scale - pp.last_pos[0]).hypot(o.pos.y as f32 / scale - pp.last_pos[2])
                                <= aa_reach
                    });
                if f.primed && !hidden && !aa_miss {
                    // Phase 181: compute real impact point instead of lagging half a tick behind.
                    let hit_pos = if !pp.direct {
                        let d_tgt = (pp.last_pos[0] - pp.target_pos[0]).hypot(pp.last_pos[2] - pp.target_pos[2]);
                        if pp.t_frac >= 0.80 || d_tgt <= pp.speed_per_tick * 1.6 {
                            pp.target_pos
                        } else {
                            // Intercepted mid-air by TMD / SMD: burst at interception point.
                            pp.last_pos
                        }
                    } else {
                        let d_tgt = dist3(pp.last_pos, pp.target_pos);
                        let step = (pp.speed_per_tick * 0.5).min(d_tgt);
                        let mut cand = add_scaled(pp.last_pos, pp.last_dir, step);
                        let gy = crate::play::sample_terrain_y(scmap, cand[0], cand[2]) + 0.25;
                        if cand[1] < gy {
                            cand[1] = gy;
                        }
                        cand
                    };
                    let r = pp.r;
                    let reached = pp.t_frac >= 0.80 || dist3(pp.last_pos, pp.target_pos) <= pp.speed_per_tick * 1.6;
                    // Phase 259: a bomb bursts with its own weapon's FA impact emitters at FA's
                    // scale (`FxLandHitScale`), never the size-by-radius stand-in or the nuke
                    // look (the Ahwassa's 20 m bomb drew the ACU nuke).
                    let bomb_fx = (pp.bomb || pp.air_burst)
                        .then(|| shooter_tid.as_deref().and_then(|tid| shell_weapon_fx(&self.effects, tid, pp.slot)))
                        .flatten()
                        .filter(|w| !w.impact.is_empty());
                    let shielded = !pp.air_burst
                        && shields.iter().any(|s| {
                            let dx = hit_pos[0] - s.1[0];
                            let dz = hit_pos[2] - s.1[2];
                            dx * dx + dz * dz <= s.2 * s.2
                        });
                    // Owner playtest: a flak shell bursts in the air with a puff that reads from
                    // play zoom, on top of the weapon's own (small) FA impact emitters.
                    if pp.air_burst && !shielded {
                        f.vfx.spawn_flak_burst(hit_pos, r);
                    }
                    if let Some(w) = bomb_fx.filter(|_| !shielded) {
                        f.vfx.spawn_emitters(
                            &w.impact,
                            hit_pos,
                            [0.0, 1.0, 0.0],
                            w.impact_scale,
                            None,
                            crate::vfx::FxClass::Burst,
                        );
                    } else if pp.air_burst && !shielded {
                        // The puff above is the burst.
                    } else if pp.bomb && shielded {
                        // Absorbed by a dome: the ripple/flash comes from the shield HP diff.
                    } else if pp.nuke && crate::nuke_fx::enabled() {
                        // Phase 207: FA's staged nuke (the launcher's faction look) where it
                        // lands; shot down, the defender's interceptor burst in mid-air instead
                        // (FA spawns no nuke controller when the missile hits a projectile).
                        if reached {
                            let look = crate::nuke_fx::NukeLook::of_army(world, pp.army);
                            f.nukes.push(crate::nuke_fx::NukeSequence::impact(pp.target_pos, look));
                        } else {
                            let def = nearest_anti_nuke_look(world, pp.army, pp.last_pos);
                            f.nukes.push(crate::nuke_fx::NukeSequence::intercept(pp.last_pos, def));
                        }
                    } else if r >= 18.0 {
                        if !self.effects.nuke.is_empty() {
                            f.vfx.spawn_emitters(
                                &self.effects.nuke,
                                hit_pos,
                                [0.0, 1.0, 0.0],
                                2.5,
                                None,
                                crate::vfx::FxClass::Burst,
                            );
                        }
                        f.vfx.spawn_acu_nuke(hit_pos);
                    } else if shields.iter().any(|s| {
                        let dx = hit_pos[0] - s.1[0];
                        let dz = hit_pos[2] - s.1[2];
                        dx * dx + dz * dz <= s.2 * s.2
                    }) {
                        // Absorbed by a dome: the ripple/flash comes from the shield HP diff.
                    } else if let Some(imp) = shooter_tid
                        .as_deref()
                        .and_then(|tid| self.effects.unit_weapon_fx(tid))
                        .filter(|w| !w.impact.is_empty())
                        .map(|w| w.impact.as_slice())
                    {
                        f.vfx.spawn_emitters(
                            imp,
                            hit_pos,
                            [0.0, 1.0, 0.0],
                            (r * 0.65).clamp(0.6, 3.5),
                            None,
                            crate::vfx::FxClass::Burst,
                        );
                    } else {
                        let exp_fx = self.effects.explosion_fx(r);
                        if !exp_fx.is_empty() {
                            f.vfx.spawn_emitters(
                                exp_fx,
                                hit_pos,
                                [0.0, 1.0, 0.0],
                                (r * 0.55).clamp(0.6, 3.5),
                                None,
                                crate::vfx::FxClass::Burst,
                            );
                        } else {
                            f.vfx.spawn_explosion(hit_pos, r);
                        }
                    }
                    // A ground shell leaves a short-lived smoke and spark mark, never just
                    // a one-frame flash; sized to stay readable at play zoom.
                    if !pp.air_burst && !pp.nuke && r < 18.0 && !shielded {
                        let min_m = vm.px_to_world(hit_pos, IMPACT_MARK_MIN_PX);
                        f.vfx.spawn_impact_mark(hit_pos, (r * 0.5).max(0.5).max(min_m).min(6.0));
                    }
                }
            }
        }
        if f.proj_kind.len() > proj_count {
            f.proj_kind.retain(|id, _| f.prev_proj.contains_key(id));
        }
        if f.proj_shooter.len() > proj_count {
            f.proj_shooter.retain(|id, _| f.prev_proj.contains_key(id));
        }
        if f.proj_muzzle.len() > proj_count {
            f.proj_muzzle.retain(|id, _| f.prev_proj.contains_key(id));
        }
        if f.proj_air_y.len() > proj_count {
            f.proj_air_y.retain(|id, _| f.prev_proj.contains_key(id));
        }
        if f.proj_hidden.len() > proj_count {
            f.proj_hidden.retain(|id, _| f.prev_proj.contains_key(id));
        }

        // Phase 181: render-only visual AA shots for hitscan anti-air weapons (bounded by blueprint
        // trail length & flight time; vanish immediately on arrival with an AA flak/impact burst).
        for sp in aa_spawns {
            let d = dist3(sp.start, sp.target);
            if d < 0.25 {
                continue;
            }
            let flight_secs = (d / sp.speed_mps.max(25.0)).clamp(0.06, 0.9);
            if f.visual_shots.len() >= 256 {
                f.visual_shots.remove(0);
            }
            f.visual_shots.push(VisualShot {
                shooter_type: sp.shooter_type,
                army: sp.army,
                start: sp.start,
                target: sp.target,
                age: 0.0,
                flight_secs,
                speed_mps: sp.speed_mps,
                is_sam: sp.is_sam,
                last_smoke_pos: sp.start,
            });
        }
        let mut kept_shots = Vec::with_capacity(f.visual_shots.len());
        for mut vs in std::mem::take(&mut f.visual_shots) {
            if f.primed {
                vs.age += dt;
            } else {
                vs.age = vs.flight_secs * 0.35;
            }
            if vs.age >= vs.flight_secs {
                if f.primed && proj_seen(vs.army, vs.target) {
                    if let Some(imp) = self
                        .effects
                        .unit_weapon_fx(&vs.shooter_type)
                        .filter(|w| !w.impact.is_empty())
                        .map(|w| w.impact.as_slice())
                    {
                        f.vfx.spawn_emitters(imp, vs.target, [0.0, 1.0, 0.0], 0.75, None, crate::vfx::FxClass::Burst);
                        if !vs.is_sam {
                            f.vfx.spawn_flak_burst(vs.target, 1.2);
                        }
                    } else if !vs.is_sam {
                        f.vfx.spawn_flak_burst(vs.target, 1.2);
                    } else {
                        f.vfx.spawn_explosion(vs.target, 0.85);
                    }
                }
                continue;
            }
            let frac = (vs.age / vs.flight_secs).clamp(0.0, 1.0);
            let cur = [
                vs.start[0] + (vs.target[0] - vs.start[0]) * frac,
                vs.start[1] + (vs.target[1] - vs.start[1]) * frac,
                vs.start[2] + (vs.target[2] - vs.start[2]) * frac,
            ];
            let dir = normalize3(sub3(vs.target, vs.start));
            let dist_tr = dist3(vs.start, cur);
            if proj_seen(vs.army, cur) {
                let wfx = self.effects.unit_weapon_fx(&vs.shooter_type);
                let style = projectile_style(&vs.shooter_type, army_rgb_fast(vs.army));
                let mut drew_fa = false;
                if let Some(w) = wfx {
                    for poly in &w.poly_trails {
                        let tlen = poly.bp.trail_length.min(dist_tr);
                        if tlen < 0.05 {
                            continue;
                        }
                        let tail = add_scaled(cur, dir, -tlen);
                        let mid = add_scaled(cur, dir, -tlen * 0.5);
                        f.trails.push(TrailDraw {
                            pts: [cur, mid, tail, [0.0; 3], [0.0; 3]],
                            count: 3,
                            trail: Arc::clone(poly),
                            min_px: 2.2,
                            max_w: (poly.bp.size * 3.5).clamp(0.55, 1.8),
                            max_len_m: poly.bp.trail_length,
                        });
                        drew_fa = true;
                    }
                    if let Some(pbeam) = w.proj_beam.as_ref().filter(|b| b.bp.length <= 30.0) {
                        let blen = pbeam.bp.length.min(dist_tr);
                        if blen >= 0.05 {
                            f.beams.push(BeamDraw {
                                a: cur,
                                b: add_scaled(cur, dir, -blen),
                                beam: (**pbeam).clone(),
                                width_scale: 1.0,
                                min_px: 2.2,
                                fade_end: true,
                                tint: None,
                                max_len_m: pbeam.bp.length,
                                is_build: false,
                                fa_width: false,
                            });
                            drew_fa = true;
                        }
                    }
                }
                if !drew_fa {
                    let max_aa_len = 3.8f32;
                    let tlen = (vs.speed_mps * shutter_secs).clamp(0.8, max_aa_len).min(dist_tr);
                    if tlen >= 0.06 {
                        let tail = add_scaled(cur, dir, -tlen);
                        let mid = add_scaled(cur, dir, -tlen * 0.5);
                        f.streaks.push(RibbonDraw {
                            pts: [cur, mid, tail, [0.0; 3], [0.0; 3]],
                            count: 3,
                            width: if vs.is_sam { 0.26 } else { 0.20 },
                            min_px: 2.4,
                            max_w: 1.2,
                            head_color: style.aa_head,
                            tail_color: style.aa_tail,
                            additive: true,
                            taper_tail: true,
                            max_len_m: max_aa_len,
                            is_weapon_beam: false,
                        });
                    }
                }
                f.glows.push((cur, 0.45, 3.8, 1.5, style.aa_head));
                if vs.is_sam && dist3(vs.last_smoke_pos, cur) >= 1.1 {
                    f.vfx.spawn_missile_trail(cur);
                    vs.last_smoke_pos = cur;
                }
            }
            kept_shots.push(vs);
        }
        f.visual_shots = kept_shots;

        // Build beams (`BeamBlueprint`) and build sparks (`EmitterBlueprint`, ~24/s per active builder).
        let spark_n = if f.primed {
            f.spark_accum += dt * 24.0;
            let s = f.spark_accum.floor();
            f.spark_accum -= s;
            s as usize
        } else {
            6
        };
        // Phase 202: FA's Aeon / Seraphim build looks (slider, scale, being-built emitters).
        self.build_look_pass(f, world, alive, interp, scmap, viewer, zb);
        for (bi, b) in builders.iter().enumerate() {
            if b.style != crate::construction_style::ConstructionStyle::Fa {
                // Phase 191: the content factions' own builder effect instead of FA's beams.
                let seed = b.id.wrapping_mul(31).wrapping_add(bi as u32);
                for st in crate::construction_style::builder_strands(b.style, b.src, b.dst, t, seed, zb) {
                    // Chained 5-point ribbons sharing their end points, colours along the line.
                    let n = st.pts.len().saturating_sub(1).max(1) as f32;
                    let mut i = 0;
                    while i + 1 < st.pts.len() {
                        let j = (i + 4).min(st.pts.len() - 1);
                        let mut pts = [[0.0; 3]; 5];
                        pts[..=j - i].copy_from_slice(&st.pts[i..=j]);
                        let mix = |k: usize| -> [f32; 4] {
                            let f = k as f32 / n;
                            std::array::from_fn(|c| st.head[c] + (st.tail[c] - st.head[c]) * f)
                        };
                        f.streaks.push(RibbonDraw {
                            pts,
                            count: (j - i + 1) as u8,
                            width: st.width,
                            min_px: st.min_px,
                            max_w: st.width * 3.0,
                            head_color: mix(i),
                            tail_color: mix(j),
                            additive: true,
                            taper_tail: false,
                            max_len_m: 40.0,
                            is_weapon_beam: false,
                        });
                        i = j;
                    }
                }
                for m in crate::construction_style::builder_motes(b.style, b.dst, spark_n, t, seed, zb) {
                    f.vfx.spawn_mote(m.pos, m.vel, m.gravity, m.size, m.rgba, m.life);
                }
                continue;
            }
            for beam in self.effects.build_beam_fx(b.faction, b.factory) {
                // Phase 159: alpha-blended textured strands carry FA's material (Aeon's
                // `debris_alpha_03` liquid metal) in its own colour; only the glow beams take
                // the army / order tint.
                let material = beam.has_texture && !beam.bp.blend_mode.is_additive();
                f.beams.push(BeamDraw {
                    a: b.src,
                    b: b.dst,
                    beam: beam.clone(),
                    width_scale: zb.sqrt(),
                    min_px: 1.6,
                    fade_end: false,
                    tint: (!material).then_some(b.rgb),
                    max_len_m: 32.0,
                    is_build: true,
                    fa_width: false,
                });
            }
            // Phase 202: FA's Seraphim builders glow at their build bones (`seraphim_build_01`)
            // instead of throwing sparks at the target.
            if b.faction == crate::effects::Faction::Seraphim
                && crate::build_looks::enabled()
                && let Some(em) = self.effects.idle_emitter(crate::build_looks::SERAPHIM_BUILDER)
            {
                let pps = crate::build_looks::emit_per_sec(em) * 2.0;
                let ph = crate::vfx::hash32(b.id.wrapping_mul(131).wrapping_add(bi as u32)) as f32 / u32::MAX as f32;
                let n = if f.primed {
                    ((t * pps + ph).floor() - ((t - dt) * pps + ph).floor()).clamp(0.0, 4.0) as usize
                } else {
                    3
                };
                for _ in 0..n {
                    f.vfx.spawn_emitter_capped(
                        em,
                        b.src,
                        [0.0, 1.0, 0.0],
                        zb.sqrt(),
                        None,
                        crate::vfx::FxClass::Ambient,
                        1,
                        1.5 * zb.sqrt(),
                    );
                }
                continue;
            }
            let bfx = self.effects.build_sparks_fx(b.faction);
            if !bfx.is_empty() {
                if spark_n > 0 {
                    f.vfx.spawn_emitters(
                        bfx,
                        b.dst,
                        [0.0, 1.0, 0.0],
                        0.55 * zb.sqrt(),
                        Some(b.rgb),
                        crate::vfx::FxClass::Ambient,
                    );
                }
            } else {
                for _ in 0..spark_n.min(8) {
                    f.vfx.spawn_build_spark(b.dst, b.rgb);
                }
            }
        }

        drop(_sec);
        let _sec = crate::profiler::scope("render.begin.vfx");
        // Phase 207: staged nukes fire their due stages (sim-time paced, like the particles).
        if !f.nukes.is_empty() {
            let step_dt = if f.primed { dt } else { 0.05 };
            let mut nukes = std::mem::take(&mut f.nukes);
            for n in &mut nukes {
                n.advance(step_dt, &mut f.vfx, &self.effects);
                f.nuke_shakes.extend(n.take_shakes());
            }
            nukes.retain(crate::nuke_fx::NukeSequence::alive);
            f.nukes = nukes;
        }
        // Phase 217: deaths play FA's death threads (sim-time paced; nothing runs while no one dies).
        if !f.deaths.is_empty() {
            let step_dt = if f.primed { dt } else { 0.05 };
            let ground = |x: f32, z: f32| crate::play::sample_terrain_y(scmap, x, z);
            let mut deaths = std::mem::take(&mut f.deaths);
            for r in &mut deaths {
                r.advance(step_dt, &ground, &mut f.vfx, &self.effects);
                f.nuke_shakes.append(&mut r.shakes);
            }
            deaths.retain(crate::death_fx::DeathRun::alive);
            f.deaths = deaths;
        }
        // A fresh renderer (snapshot) advances newly seeded particles into mid-life.
        f.vfx.step(if f.primed { dt } else { 0.05 });
        f.primed = true;
    }

    /// Shield sphere `(center, radius)`: bubbles sit on the generator (lower half in the ground),
    /// personal shields wrap the unit and scale with its render size.
    fn shield_sphere(
        &self,
        u: &crate::skirmish::Unit,
        vis: crate::interp::UnitVisual,
        st: Option<&UnitVis>,
        scmap: &crate::scmap::ScMap,
        t: f32,
        zb: f32,
    ) -> ([f32; 3], f32) {
        let scale = crate::sim::SCALE as f32;
        let (lift, pos_ovr, _) = pose_override_of(st, u, vis, t);
        let (wx, gy, wz) = match pos_ovr {
            Some(p) => (p[0], p[1], p[2]),
            None => (vis.xz[0], crate::play::sample_terrain_y(scmap, vis.xz[0], vis.xz[1]) + lift, vis.xz[1]),
        };
        let r = u.shield_radius as f32 / scale;
        // Phase 220: FA's sphere (`ShieldSize / 2`, `ShieldVerticalOffset` below the origin).
        if let Some(v) = self.fa_shield_visual(u) {
            return v.bubble([wx, gy, wz]);
        }
        if self.fx_ref(&u.type_id).personal_shield {
            let rr = r.max((u.radius as f32 / scale) * 1.3) * (zb * 1.15).max(1.0);
            ([wx, gy + rr * 0.35, wz], rr)
        } else {
            ([wx, gy, wz], r)
        }
    }

    /// Lays out every queued pose in the frame's bone palette (one deferred segment per list, in
    /// list order) and patches each target record's `extra.x` (bone palette base + 1). Phase 74:
    /// the palettes themselves are sampled in [`Self::upload`], in parallel, straight into the
    /// GPU staging buffer (no per-frame palette vectors or staging copies).
    pub(crate) fn resolve_poses(&self, list: &mut crate::gpu_cull::UnitDrawList, jobs: Vec<Vec<(usize, PendingPose)>>) {
        let _p = crate::profiler::scope("render.poses");
        if jobs.iter().all(Vec::is_empty) {
            return;
        }
        let assets: &[UnitRenderAssets] = &self.assets;
        let mut f = self.frame.borrow_mut();
        for list_jobs in jobs {
            let mut base = f.palette.len();
            let start = base;
            let mut seg = Vec::with_capacity(list_jobs.len());
            for (rec, PendingPose(job)) in list_jobs {
                let len = pose_palette_len(assets, &job);
                if len > 0
                    && let Some(r) = list.records.get_mut(rec)
                {
                    r.inst.extra[0] = base as f32 + 1.0;
                }
                base += len;
                seg.push(job);
            }
            f.palette.append_poses(seg, base - start);
        }
    }

    /// The persistent pool shared by the parallel render passes (units, poses).
    pub(crate) fn render_pool(&self) -> &crate::jobs::WorkerPool {
        // Phase 74: workers poll briefly between the frame's back-to-back dispatches.
        self.pose_pool.get_or_init(|| {
            Arc::new(crate::jobs::WorkerPool::with_spin(
                crate::jobs::default_thread_count(),
                std::time::Duration::from_micros(RENDER_POOL_SPIN_US),
            ))
        })
    }

    /// Wreck render transform (`dy`, preserved `yaw`, `pitch`, `roll`); `None` hides the wreck
    /// while its unit is still playing a death clip.
    /// - Crashing air wrecks tumble from their last airborne altitude onto the ground/water.
    /// - Land wrecks settle smoothly into their crater with resting tilt.
    /// - Deep-water wrecks list and sink from the surface to the sea floor.
    #[allow(dead_code)] // the frame builder uses `with_wreck_view` (parallel wreck pass)
    pub fn wreck_pose(&self, w: &crate::skirmish::Wreck, scmap: &crate::scmap::ScMap) -> Option<WreckTransform> {
        self.with_wreck_view(|v| v.pose(w, scmap))
    }

    /// Phase 74: runs `f` with a thread-shareable [`WreckView`] of this frame (the parallel
    /// wreck pass calls [`WreckView::pose`] from the render pool).
    pub(crate) fn with_wreck_view<R>(&self, f: impl FnOnce(&WreckView<'_>) -> R) -> R {
        let fr = self.frame.borrow();
        let mut dying: Vec<u32> = fr.dying.iter().map(|d| d.id).collect();
        dying.sort_unstable();
        f(&WreckView { time: fr.time, dying, wrecks_seen: &fr.wrecks_seen, dead_poses: &fr.dead_poses })
    }

    /// Where the construction ghost of builder `u`'s job stands (the factory's `BuildAttachBone`
    /// pad, a mobile factory's hull, else the build site on the ground) and its render scale.
    fn ghost_anchor(
        &self,
        f: &LivingFrame,
        u: &crate::skirmish::Unit,
        built_is_structure: bool,
        interp: &crate::interp::RenderInterp,
        scmap: &crate::scmap::ScMap,
        zb: f32,
    ) -> ([f32; 3], f32) {
        let Some(job) = u.build.as_ref() else {
            return ([0.0; 3], 1.0);
        };
        let scale = crate::sim::SCALE as f32;
        let (mut wx, mut wz) = (job.x as f32 / scale, job.y as f32 / scale);
        let mut wy = crate::play::sample_terrain_y(scmap, wx, wz);
        let rs = if built_is_structure { zb.powf(0.45) } else { zb * 1.15 };
        // Anchor factory-produced units on the factory's `BuildAttachBone` pad when present
        // (or the factory's interpolated position for mobile factories).
        if (u.role.is_factory() || self.fx_ref(&u.type_id).is_factory)
            && !matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Upgrade(_)))
        {
            if let Some(fst) = f.units.get(&u.id)
                && let Some(finst) = fst.last_inst
                && let Some(frig) = fst.asset_idx.and_then(|i| self.assets.get(i)).and_then(|a| a.rig.as_ref())
                && let Some(ab) = frig.controls.build_attach_bone
            {
                let ap = transform_inst_point(&finst, frig.bone_norm_pos(ab, crate::sca::AimPose::default()));
                wx = ap[0];
                wy = ap[1];
                wz = ap[2];
            } else if u.speed > 0 {
                let fxy = interp.unit_visual(u).xz;
                wx = fxy[0];
                wz = fxy[1];
                wy = crate::play::sample_terrain_y(scmap, wx, wz);
            }
        }
        ([wx, wy, wz], rs)
    }

    /// Phase 202: FA's Aeon / Seraphim build looks for this frame's build sites: the build
    /// shader's mesh scale and the thread's slider (read by `append_frame_instances`), the
    /// being-built ambient emitters, and the Seraphim completion flash. A fresh renderer (a
    /// snapshot) emits a few generations so the emitters show mid-life.
    #[allow(clippy::too_many_arguments)]
    fn build_look_pass(
        &self,
        f: &mut LivingFrame,
        world: &crate::skirmish::Skirmish,
        alive: &[&crate::skirmish::Unit],
        interp: &crate::interp::RenderInterp,
        scmap: &crate::scmap::ScMap,
        viewer: Option<crate::skirmish::ArmyId>,
        zb: f32,
    ) {
        use crate::build_looks::{Anchor, Look, Scale, Thread};
        f.build_sites.clear();
        if !crate::build_looks::enabled() {
            return;
        }
        let (t, dt, frame_no, primed) = (f.time, f.dt, f.frame_no, f.primed);
        struct Fire<'e> {
            em: &'e crate::effects::CompiledEmitter,
            pos: [f32; 3],
            spread: [f32; 2],
            scale: f32,
            max: f32,
            n: usize,
        }
        let mut fires: Vec<Fire<'_>> = Vec::new();
        for u in alive.iter().filter(|u| u.alive) {
            let Some(job) = u.build.as_ref() else {
                continue;
            };
            if viewer.is_some_and(|a| world.intel_visibility(a, u) != crate::skirmish::IntelVisibility::Visible) {
                continue;
            }
            let key = (job.x, job.y, job.unit_type.clone());
            if f.build_sites.contains_key(&key) {
                continue;
            }
            let Some(jt) = world.catalog().get(&job.unit_type) else {
                continue;
            };
            let Some(look) = Look::of(crate::scene::shader_family(&job.unit_type)) else {
                continue;
            };
            if crate::construction_style::style_for(world, u.army, &job.unit_type)
                != crate::construction_style::ConstructionStyle::Fa
            {
                continue;
            }
            let raw = job.progress_permille() as f32 / 1000.0;
            let (anchor, rs) = self.ghost_anchor(f, u, jt.role.is_structure(), interp, scmap, zb);
            let upgrading = matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Upgrade(_)));
            let fixed_factory = (u.role.is_factory() || self.fx_ref(&u.type_id).is_factory) && u.speed == 0;
            let mut gl = GhostLook { dy: 0.0, scale: look.mesh_scale(raw.clamp(0.02, 0.98)) };
            if let Some(thread) = crate::build_looks::thread_of(
                &u.type_id,
                fixed_factory,
                upgrading,
                &job.unit_type,
                jt.role.is_structure(),
            ) {
                let ext = self.asset(&job.unit_type).map_or([None; 3], |a| a.mesh_extents);
                let fp = [jt.footprint_cells.0 as f32, jt.footprint_cells.1 as f32];
                let [sx, sy, sz] = crate::build_looks::extents(thread, ext, fp);
                let fp_size = fp[0].max(fp[1]);
                let flash_k = match thread {
                    Thread::SeraphimStructure => Some(crate::build_looks::FLASH_SIZE),
                    Thread::SeraphimExperimental => Some(crate::build_looks::FLASH_SIZE_EXPERIMENTAL),
                    _ => None,
                };
                let flash = flash_k.map(|k| (anchor, fp_size * k * rs));
                let time = f.build_clock.observe(
                    (job.x, job.y, &job.unit_type),
                    thread,
                    raw,
                    crate::build_looks::estimated_elapsed(&job.project),
                    t,
                    frame_no,
                    flash,
                );
                gl.dy = thread.slider(sy, time.elapsed, time.snap) * rs;
                let since_snap = time.snap.map(|s| time.elapsed - s);
                if time.elapsed >= thread.delay() && thread.emits_at(raw, since_snap) {
                    let base_dy = if thread.snap_at().is_some() { -0.05 * rs } else { 0.0 };
                    let base = [anchor[0], anchor[1] + base_dy, anchor[2]];
                    let unit_pos = [anchor[0], anchor[1] + gl.dy, anchor[2]];
                    let bones = self
                        .asset(&u.type_id)
                        .and_then(|a| a.rig.as_ref())
                        .map_or(1, |r| r.controls.build_effect_bones.len());
                    let copies = thread.copies(bones) as f32;
                    // Particles stay within the footprint (the library draws FA sizes × 2.4).
                    let max = (fp_size.max(1.0) * 1.25 * rs).max(1.0);
                    for (k, a) in thread.ambients().iter().enumerate() {
                        let Some(em) = self.effects.idle_emitter(a.path).filter(|e| idle_drawable(e)) else {
                            continue;
                        };
                        let pps = (crate::build_looks::emit_per_sec(em) * copies)
                            .min(crate::build_looks::MAX_EMIT_PER_SEC * 2.0);
                        let ph =
                            crate::vfx::hash32((job.x as u32).wrapping_mul(31).wrapping_add(job.y as u32 ^ k as u32))
                                as f32
                                / u32::MAX as f32;
                        let n = if primed {
                            ((t * pps + ph).floor() - ((t - dt) * pps + ph).floor()).clamp(0.0, 4.0) as usize
                        } else {
                            // Seed: about a third of a second's worth per generation (below).
                            ((pps * 0.35).round() as usize).clamp(1, 4)
                        };
                        if n == 0 {
                            continue;
                        }
                        let spread =
                            if a.scale == Scale::PoolSpread { [sx * 1.5 * rs, sz * 1.5 * rs] } else { [0.0; 2] };
                        let pos = if a.anchor == Anchor::Base { base } else { unit_pos };
                        let scale = crate::build_looks::emitter_scale(a, fp_size, sx, sz, raw) * rs;
                        fires.push(Fire { em, pos, spread, scale, max, n });
                    }
                }
            }
            f.build_sites.insert(key, gl);
        }
        // FA: the Seraphim completion flash (`CreateLightParticle … 'glow_02', 'ramp_blue_22'`).
        for (pos, size) in f.build_clock.sweep(frame_no) {
            let c = crate::build_looks::FLASH_RGB;
            f.vfx.spawn_mote(
                [pos[0], pos[1] + 0.3, pos[2]],
                [0.0; 3],
                0.0,
                [size, size],
                [[c[0], c[1], c[2], 0.9], [c[0], c[1], c[2], 0.0]],
                crate::build_looks::FLASH_SECS,
            );
        }
        if fires.is_empty() {
            return;
        }
        let gens = if primed { 1 } else { 4 };
        for g in 0..gens {
            for fire in &fires {
                for i in 0..fire.n {
                    let h = crate::vfx::hash32((frame_no as u32).wrapping_mul(7919).wrapping_add((g * 64 + i) as u32))
                        as f32
                        / u32::MAX as f32;
                    let h2 = crate::vfx::hash32(h.to_bits()) as f32 / u32::MAX as f32;
                    let pos = [
                        fire.pos[0] + (h * 2.0 - 1.0) * fire.spread[0] * 0.5,
                        fire.pos[1],
                        fire.pos[2] + (h2 * 2.0 - 1.0) * fire.spread[1] * 0.5,
                    ];
                    f.vfx.spawn_emitter_capped(
                        fire.em,
                        pos,
                        [0.0, 1.0, 0.0],
                        fire.scale,
                        None,
                        crate::vfx::FxClass::Ambient,
                        1,
                        fire.max,
                    );
                }
            }
            if !primed && g + 1 < gens {
                f.vfx.step(0.35);
            }
        }
    }

    /// Appends this frame's extra mesh instances: death-clip poses, construction build-up ghosts
    /// (`extra.w` = progress, `extra.y` = template height) and projectile meshes.
    #[allow(clippy::too_many_arguments)]
    pub fn append_frame_instances(
        &self,
        world: &crate::skirmish::Skirmish,
        alive: &[&crate::skirmish::Unit],
        interp: &crate::interp::RenderInterp,
        builders: &[usize],
        scmap: &crate::scmap::ScMap,
        viewer: Option<crate::skirmish::ArmyId>,
        zoom_boost: f32,
        strategic_zoom: bool,
        batches: &mut crate::gpu_cull::UnitDrawList,
        has_texture: &dyn Fn(&str) -> bool,
    ) {
        let mut fr = self.frame.borrow_mut();
        let f = &mut *fr;
        let t = f.time;
        if !strategic_zoom {
            // Death clips.
            for d in &f.dying {
                let Some(rig) = self.asset(&d.type_id).and_then(|a| a.rig.as_ref()) else {
                    // Phase 217: a unit without a rig stands as it was last drawn.
                    let mut inst = d.inst;
                    inst.extra[0] = 0.0;
                    batches.push_always(&d.type_id, inst);
                    continue;
                };
                let clip = d.clip.and_then(|c| rig.death.get(c));
                let pose = match clip {
                    Some(clip) => {
                        let ct = ((t - d.start) * d.rate).clamp(0.0, clip.clip.duration());
                        rig.sample_pose(Some(&clip.clip), ct, false)
                    }
                    // Phase 217: no clip: the unit stands (rest pose) until FA removes it.
                    None => rig.sample_pose(None, 0.0, false),
                };
                let mut mats = rig.palette_from_pose(&pose, crate::sca::AimPose::default());
                // Phase 139: a falling unit keeps its lowest point on the ground too.
                if let Some(g) = self.asset(&d.type_id).and_then(|a| a.ground.as_ref()) {
                    g.apply(&mut mats);
                }
                let mut inst = d.inst;
                if !mats.is_empty() {
                    inst.extra[0] = f.palette.push(&mats) as f32 + 1.0;
                }
                batches.push_always(&d.type_id, inst);
            }

            // Construction ghosts rising out of the ground (deduplicated per site).
            let zb = zoom_boost.max(1.0);
            let mut sites = BTreeSet::new();
            // `builders` = indices of the live units with a build job, ascending (Phase 74: the
            // unit pass collects them, so this loop skips the other units).
            for u in builders.iter().filter_map(|&i| alive.get(i)) {
                let Some(job) = u.build.as_ref().filter(|_| u.alive) else {
                    continue;
                };
                // Phase 218: FA hides the unit being upgraded into behind the old unit's
                // upgrade clip (`StructureUnit.StartUpgradeEffects`).
                if crate::clip_moments::upgrade_hides_new_unit(
                    matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Upgrade(_))),
                    self.fx_ref(&u.type_id).upgrade_hides_new,
                ) {
                    continue;
                }
                if viewer.is_some_and(|a| world.intel_visibility(a, u) != crate::skirmish::IntelVisibility::Visible) {
                    continue;
                }
                let Some(jt) = world.catalog().get(&job.unit_type) else {
                    continue;
                };
                if !sites.insert((job.x, job.y, job.unit_type.clone())) {
                    continue;
                }
                let prog = (job.progress_permille() as f32 / 1000.0).clamp(0.02, 0.98);
                let ([wx, wy, wz], rs) = self.ghost_anchor(f, u, jt.role.is_structure(), interp, scmap, zb);
                // Phase 159: FA's Aeon mercury pool under the unit being built (factories: 0.05
                // below the build bone), at the ghost's zoom boost.
                let upgrading = matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Upgrade(_)));
                let fixed_factory = (u.role.is_factory() || self.fx_ref(&u.type_id).is_factory) && u.speed == 0;
                if crate::aeon_pool::enabled()
                    && let Some(kind) = crate::aeon_pool::pool_kind(
                        &u.type_id,
                        fixed_factory,
                        upgrading,
                        &job.unit_type,
                        jt.role.is_structure(),
                    )
                {
                    let ext = self.asset(&job.unit_type).map_or([None; 3], |a| a.mesh_extents);
                    let fp = [jt.footprint_cells.0 as f32, jt.footprint_cells.1 as f32];
                    let scale = crate::aeon_pool::pool_scale(kind, ext, fp).map(|c| c * rs);
                    let py = if kind == crate::aeon_pool::PoolKind::Factory { wy - 0.05 * rs } else { wy };
                    let raw_prog = job.progress_permille() as f32 / 1000.0;
                    let frame_no = f.frame_no;
                    f.pools.observe((job.x, job.y, &job.unit_type), kind, [wx, py, wz], scale, raw_prog, t, frame_no);
                }
                let rgb = crate::play::army_rgb(world, u.army);
                let height = self.asset(&job.unit_type).map(|a| a.height).unwrap_or(2.0);
                let tex = if has_texture(&job.unit_type) { 1.0 } else { 0.0 };
                // Faction of the build-up look (viewer.rs): encoded as `-1 - family` in `extra.z`,
                // which the vet-glow rim (`extra.z > 0`) ignores; 0 UEF, 1 Cybran, 2 Aeon, 3 Seraphim.
                let fam_code = match crate::scene::shader_family(&job.unit_type) {
                    crate::scene::ShaderFamily::Unit => 0.0,
                    crate::scene::ShaderFamily::Insect => 1.0,
                    crate::scene::ShaderFamily::Aeon => 2.0,
                    crate::scene::ShaderFamily::Seraphim => 3.0,
                };
                // Phase 191: content factions build up in their own style (codes 4..6, with the
                // template half width in `extra.x`); FA ids keep exactly the FA extra.
                let style = crate::construction_style::style_for(world, u.army, &job.unit_type);
                let half_w = self.asset(&job.unit_type).map_or(1.0, |a| a.half_ext[0].max(a.half_ext[1]));
                let ghost_extra = crate::construction_style::ghost_extra(style, fam_code, height, half_w, prog);
                // Phase 202: FA's Aeon / Seraphim build shaders scale the mesh about its origin,
                // their sliders sink (Aeon) or lift (Seraphim factory) it; the Seraphim ghost is
                // translucent (its own pass, no shadow).
                let look = f.build_sites.get(&(job.x, job.y, job.unit_type.clone())).copied();
                let (dy, gscale) = look.map_or((0.0, 1.0), |l| (l.dy, l.scale));
                let inst = GpuUnitInstance::from_pos_yaw_scale(
                    [wx, wy + dy, wz],
                    0.0,
                    0.0,
                    rs * gscale,
                    crate::play::unit_team_tint(rgb),
                    [
                        tex,
                        crate::play::unit_light_model(world.catalog(), &job.unit_type),
                        0.0,
                        crate::play::TEAM_MASK_STRENGTH,
                    ],
                )
                .with_extra(ghost_extra)
                .icon_faded();
                if look.is_some() && fam_code == 3.0 {
                    batches.push_translucent(&job.unit_type, inst);
                } else {
                    batches.push_always(&job.unit_type, inst);
                }
            }
            let frame_no = f.frame_no;
            let pools = f.pools.draws(t, frame_no);
            if !pools.is_empty() && self.proj_meshes.contains_key(crate::aeon_pool::KEY) {
                let b = batches.batch(crate::aeon_pool::KEY);
                let chain = crate::gpu_cull::LodChain::new(&[(b, crate::aeon_pool::LOD_CUTOFF)]);
                let (tex, rgb) =
                    if self.pool_textured { (1.0, [1.0; 3]) } else { (0.0, crate::aeon_pool::FALLBACK_RGB) };
                for d in pools {
                    let inst = GpuUnitInstance::from_basis(
                        d.pos,
                        [1.0, 0.0, 0.0],
                        [0.0, 1.0, 0.0],
                        [0.0, 0.0, 1.0],
                        d.scale,
                        [rgb[0], rgb[1], rgb[2], crate::aeon_pool::SPECULAR],
                        [tex, 0.0, 0.0, 0.0],
                    )
                    .icon_faded();
                    batches.push(inst, d.pos, 0.8 * d.scale[0].max(d.scale[2]).max(d.scale[1]), chain);
                }
            }
        }

        // Projectile meshes oriented along their flight direction. Phase 74: shells of one weapon
        // share their key `Arc`, so the batch lookup is skipped while the key repeats.
        let mut last: Option<(&Arc<str>, u32)> = None;
        for p in &f.proj_draw {
            let Some(key) = &p.key else {
                continue;
            };
            let yaw = p.dir[0].atan2(p.dir[2]);
            let pitch_up = p.dir[1].clamp(-1.0, 1.0).asin();
            let (l, up, fw) = ypr_basis(yaw, pitch_up, 0.0);
            let b = match last {
                Some((k, b)) if Arc::ptr_eq(k, key) => b,
                _ => {
                    let b = batches.batch(key);
                    last = Some((key, b));
                    b
                }
            };
            batches.push_always_in(
                b,
                GpuUnitInstance::from_basis(
                    p.pos,
                    l,
                    up,
                    fw,
                    [p.scale; 3],
                    [p.tint[0], p.tint[1], p.tint[2], 0.75],
                    [1.0, 0.0, 0.0, 0.5],
                ),
            );
        }
    }

    /// The strategic icon of a remembered structure (fog memory): the resting texture of its
    /// type, `None` when no atlas is loaded.
    pub(crate) fn memory_icon(&self, type_id: &str, pos: [f32; 3], rgb: [f32; 3]) -> Option<IconAnchor> {
        let atlas = self.icon_atlas.as_ref()?;
        Some(icon_anchor(atlas, &self.icon_names, type_id, pos, rgb, crate::strategic_icons::IconState::Rest))
    }

    /// Queues a strategic icon for `u` (far zoom). Returns `false` when no atlas is loaded.
    #[allow(dead_code)] // the unit pass uses `UnitPassView::strategic_icon`
    pub fn push_strategic_icon(&self, u: &crate::skirmish::Unit, pos: [f32; 3], rgb: [f32; 3], selected: bool) -> bool {
        let Some(atlas) = &self.icon_atlas else {
            return false;
        };
        let state = crate::strategic_icons::IconState::of(selected, false);
        let icon = icon_anchor(atlas, &self.icon_names, &u.type_id, pos, rgb, state);
        self.frame.borrow_mut().icons.push(icon);
        true
    }

    /// Pushes this frame's bone palette, particles + projectile glows, shield domes, strategic
    /// icons and FoW mask to the GPU.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload(
        &self,
        device: &wgpu::Device,
        resources: &mut GpuSceneResources,
        world: &crate::skirmish::Skirmish,
        interp: &crate::interp::RenderInterp,
        scmap: &crate::scmap::ScMap,
        fow_viewer: Option<crate::skirmish::ArmyId>,
        camera: &OrbitCamera,
        width: u32,
        height: u32,
    ) {
        let queue = resources.queue();
        let mut f = self.frame.borrow_mut();
        let f = &mut *f;

        let _pal = crate::profiler::scope("render.living.palette");
        if f.palette.len() > 0 {
            let (palette, assets, pool) = (&f.palette, &self.assets[..], self.render_pool());
            resources.set_bone_palette_with(device, &queue, palette.len(), |dst| palette.write(assets, dst, pool));
        }

        // Phase 191: per battlefield and per GPU resources (a second renderer on the same cache,
        // e.g. a second snapshot in one process, sampled the blank array: build beams became planks).
        if (!f.vfx_tex_uploaded || !resources.has_vfx_texture_array())
            && let Some(ref arr) = self.effects.texture_array
        {
            resources.set_vfx_texture_array(device, &queue, arr.width, arr.height, &arr.layers);
            f.vfx_tex_uploaded = true;
        }

        let view = camera.view_matrix();
        let right = [view[0][0], view[1][0], view[2][0]];
        let up = [view[0][1], view[1][1], view[2][1]];
        drop(_pal);
        let _vfx = crate::profiler::scope("render.living.vfx");
        let eye = camera.eye_position();
        // Phase 78: the compute pool integrates and draws the particles when it is on; the CPU
        // fallback builds them here with the other VFX geometry (frustum-culled).
        let vp = camera.view_proj_matrix();
        let planes = crate::viewer::Frustum::from_view_proj(&vp).planes();
        f.vfx.set_eye(eye);
        f.vfx.set_backend(resources.gpu_particles_active());
        if f.vfx.is_gpu() {
            let _p = crate::profiler::scope("render.particles.upload");
            let frame = f.vfx.take_gpu_frame();
            resources.upload_particles(device, frame, right, up, &planes);
        }
        resources.set_particle_stats(f.vfx.stats());
        // Phase 74: particles, streaks, glows, beams and trails are built in parallel pieces
        // (local indices) and drawn in this order, one base-vertex range per piece.
        #[derive(Clone, Copy)]
        enum VfxPiece {
            Particles(usize, usize),
            Streaks(usize, usize),
            Glows(usize, usize),
            Beams(usize, usize),
            Trails(usize, usize),
        }
        const VFX_PIECE: usize = 1024;
        let mut pieces = Vec::new();
        let mut split = |n: usize, make: fn(usize, usize) -> VfxPiece| {
            for a in (0..n).step_by(VFX_PIECE) {
                pieces.push(make(a, (a + VFX_PIECE).min(n)));
            }
        };
        if !f.vfx.is_gpu() && f.vfx.active_count() > 0 {
            split(f.vfx.slot_count(), VfxPiece::Particles);
        }
        split(f.streaks.len(), VfxPiece::Streaks);
        split(f.glows.len(), VfxPiece::Glows);
        split(f.beams.len(), VfxPiece::Beams);
        split(f.trails.len(), VfxPiece::Trails);
        type VfxOut = std::sync::Mutex<(Vec<crate::vfx::VfxVertex>, Vec<u32>)>;
        let outs: Vec<VfxOut> = pieces.iter().map(|_| VfxOut::default()).collect();
        let vm = ViewMetrics {
            eye,
            fov_tan_over_h: (camera.fov_y_radians * 0.5).tan() / height.max(1) as f32,
            viewport_h: height.max(1) as f32,
            active: true,
        };
        {
            let (vfx, streaks, glows, beams, trails, time) =
                (&f.vfx, &f.streaks, &f.glows, &f.beams, &f.trails, f.time);
            self.render_pool().scoped_for_each(pieces.len(), &|k| {
                let mut g = outs[k].lock().unwrap_or_else(|e| e.into_inner());
                let (vv, vi) = &mut *g;
                match pieces[k] {
                    VfxPiece::Particles(a, b) => vfx.build_billboards_into(a..b, right, up, Some(&planes), vv, vi),
                    VfxPiece::Streaks(a, b) => {
                        for rd in &streaks[a..b] {
                            let n = usize::from(rd.count).min(rd.pts.len());
                            if n < 2 {
                                continue;
                            }
                            let min_w = vm.px_to_world(rd.pts[0], rd.min_px);
                            let w = rd.width.max(min_w).min(rd.max_w);
                            crate::vfx::append_tapered_ribbon(
                                vv,
                                vi,
                                &rd.pts[..n],
                                w,
                                rd.head_color,
                                rd.tail_color,
                                rd.additive,
                                rd.taper_tail,
                                eye,
                            );
                        }
                    }
                    VfxPiece::Glows(a, b) => {
                        for &(p, base_sz, min_px, max_sz, c) in &glows[a..b] {
                            let sz = base_sz.max(vm.px_to_world(p, min_px)).min(max_sz);
                            crate::vfx::append_glow(vv, vi, p, sz, c, right, up);
                        }
                    }
                    VfxPiece::Beams(a, b) => {
                        for bd in &beams[a..b] {
                            let mid = [(bd.a[0] + bd.b[0]) * 0.5, (bd.a[1] + bd.b[1]) * 0.5, (bd.a[2] + bd.b[2]) * 0.5];
                            let min_w = vm.px_to_world(mid, bd.min_px);
                            if bd.fa_width {
                                crate::vfx::append_fa_beam_w(
                                    vv,
                                    vi,
                                    bd.a,
                                    bd.b,
                                    &bd.beam,
                                    fa_beam_width(&bd.beam, bd.width_scale, min_w),
                                    bd.fade_end,
                                    time,
                                    eye,
                                    bd.tint,
                                );
                                continue;
                            }
                            crate::vfx::append_fa_beam_ex(
                                vv,
                                vi,
                                bd.a,
                                bd.b,
                                &bd.beam,
                                bd.width_scale,
                                min_w,
                                bd.fade_end,
                                time,
                                eye,
                                bd.tint,
                            );
                        }
                    }
                    VfxPiece::Trails(a, b) => {
                        for td in &trails[a..b] {
                            let n = usize::from(td.count).min(td.pts.len());
                            if n < 2 {
                                continue;
                            }
                            let min_w = vm.px_to_world(td.pts[0], td.min_px);
                            crate::vfx::append_fa_trail_ribbon(
                                vv,
                                vi,
                                &td.pts[..n],
                                &td.trail,
                                min_w,
                                td.max_w,
                                time,
                                eye,
                            );
                        }
                    }
                }
            });
        }
        let outs: Vec<(Vec<crate::vfx::VfxVertex>, Vec<u32>)> =
            outs.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner())).collect();
        let segs: Vec<(&[crate::vfx::VfxVertex], &[u32])> = outs
            .iter()
            .chain((!f.link_fx.0.is_empty()).then_some(&f.link_fx))
            .map(|(v, i)| (v.as_slice(), i.as_slice()))
            .collect();
        resources.set_vfx_segments(device, &segs, Some(self.render_pool()));
        resources.set_shield_instances(device, &f.shields);
        f.shield_fx.build_impacts(f.time);
        resources.set_shield_fx(device, &f.shield_fx, self.shield_assets.as_deref());

        if let Some(atlas) = &self.icon_atlas {
            // Phase 191: per battlefield and per GPU resources (see the VFX array above).
            if !f.icons_uploaded || !resources.has_strategic_icons_texture() {
                resources.set_strategic_icons_texture(device, &queue, &atlas.image);
                f.icons_uploaded = true;
            }
            // Phase 77: overlapping icons of one kind and army stack with a count at far zoom.
            // Phase 141: FA's native pixel sizes × the whole-pixel UI scale.
            let mut screen = project_icons(&f.icons, &camera.view_proj_matrix());
            let k = crate::strategic_icons::pixel_scale(width, height);
            for s in &mut screen {
                s.size = [s.size[0] * k, s.size[1] * k];
            }
            let (w, h) = (width.max(1) as f32, height.max(1) as f32);
            let stacked = crate::mesh_lod::declutter_icons(
                &screen,
                w,
                h,
                crate::mesh_lod::declutter_radius(crate::mesh_lod::lod_distance(camera)),
            );
            let digits = atlas.digit_uvs();
            let (iv, ii) = crate::mesh_lod::icon_quads(&stacked, w, h, digits.as_ref());
            resources.set_hud_strategic_icons(device, &iv, &ii);
        }

        drop(_vfx);
        let _fow = crate::profiler::scope("render.living.icons_fow");
        let mask = match fow_viewer {
            Some(army) => {
                let scale = crate::sim::SCALE as f32;
                let circles: Vec<(f32, f32, f32, f32)> = world
                    .units()
                    .filter(|u| u.alive && world.are_allies(army, u.army))
                    .map(|u| {
                        let xy = interp.unit_visual(u).xz;
                        (xy[0], xy[1], u.vision_radius as f32 / scale, u.radar_radius as f32 / scale)
                    })
                    .collect();
                build_fow_mask(scmap.heightmap_width as f32, scmap.heightmap_height as f32, &circles)
            }
            None => {
                // Phase 74: no fog: the constant all-visible mask (and its digest) is built once.
                static CLEAR: std::sync::OnceLock<(Vec<u8>, u64)> = std::sync::OnceLock::new();
                let (clear, digest) = CLEAR.get_or_init(|| {
                    let m = vec![255u8; 128 * 128 * 4];
                    let d = fnv1a_extend(FNV_OFFSET_BASIS, &m);
                    (m, d)
                });
                if f.fow_digest != Some(*digest) {
                    resources.update_fow_texture(&queue, clear);
                    f.fow_digest = Some(*digest);
                }
                return;
            }
        };
        let digest = fnv1a_extend(FNV_OFFSET_BASIS, &mask);
        if f.fow_digest != Some(digest) {
            resources.update_fow_texture(&queue, &mask);
            f.fow_digest = Some(digest);
        }
    }
}

/// Poses a unit: aircraft bank/bob along their flight heading, ships sway, then animated rigs
/// return a blended clip pose job with turret aim + recoil, which
/// [`LivingBattlefield::resolve_poses`] samples and patches into the instance's `extra.x`.
/// `sample_pose = false` marks a unit outside the (conservative) view frustum: render history
/// still advances, but no pose is sampled or uploaded.
#[allow(clippy::too_many_arguments)] // frame clock + unit state + instance, all per call
fn skin_unit(
    assets: &[UnitRenderAssets],
    (t, dt, frame_no): (f32, f32, u64),
    st: &mut UnitVis,
    u: &crate::skirmish::Unit,
    body_yaw: f32,
    mut inst: GpuUnitInstance,
    sample_pose: bool,
) -> (GpuUnitInstance, Option<PoseJob>) {
    use crate::flowfield::NavDomain;
    use crate::sca::{AimPose, AnimMode};

    // 1. Hull orientation: aircraft bank+pitch, ship rocking+heel, hover tilt, vehicle suspension,
    // or inherited transport attitude for slung cargo.
    let mut yaw = body_yaw;
    let fx_opt = st.asset_idx.and_then(|i| assets.get(i)).map(|a| &a.fx);
    let motion_kind = fx_opt.map(|fx| fx.motion_kind).unwrap_or(MotionAnimKind::Stationary);
    let reorient = if st.carried_override_pos.is_some() {
        if let Some(cy) = st.carried_override_yaw {
            yaw = cy;
        }
        Some((st.carried_override_pitch, st.carried_override_roll))
    } else {
        match u.domain {
            NavDomain::Air => {
                if st.heading_init {
                    yaw = st.heading;
                }
                Some((st.pitch, st.bank))
            }
            NavDomain::Naval => {
                if st.heading_init {
                    yaw = st.heading;
                }
                Some((st.pitch, st.bank))
            }
            _ => match motion_kind {
                MotionAnimKind::HoverModel => {
                    if st.heading_init {
                        yaw = st.heading;
                    }
                    Some((st.pitch, st.bank))
                }
                // Phase 139: suspension on top of the terrain slope (`ground_*` are 0 off land).
                MotionAnimKind::TrackedWheeled => {
                    let (p, r) = (st.pitch + st.ground_pitch, st.bank + st.ground_roll);
                    (p.abs() > 1e-4 || r.abs() > 1e-4).then_some((p, r))
                }
                _ => (st.ground_pitch.abs() > 1e-4 || st.ground_roll.abs() > 1e-4)
                    .then_some((st.ground_pitch, st.ground_roll)),
            },
        }
    };
    if let Some((pitch, roll)) = reorient {
        let pos = [inst.row0[3], inst.row1[3], inst.row2[3]];
        let s = (inst.row0[0] * inst.row0[0] + inst.row1[0] * inst.row1[0] + inst.row2[0] * inst.row2[0]).sqrt();
        let (l, up, fw) = ypr_basis(yaw, pitch, roll);
        inst = GpuUnitInstance::from_basis(pos, l, up, fw, [s; 3], inst.team_color, inst.flags).with_extra(inst.extra);
    }
    st.last_inst = Some(inst);
    st.last_inst_frame = frame_no;
    st.drawn_yaw = yaw;

    let Some(asset_idx) = st.asset_idx else {
        return (inst, None);
    };
    let asset = &assets[asset_idx];
    let Some(rig) = asset.rig.as_ref() else {
        return (inst, None);
    };
    let fx = &asset.fx;

    // 2. Clip crossfade bookkeeping.
    let mode = rig.mode_for(u.moving && u.carried_by.is_none());
    if st.mode != Some(mode) {
        match st.mode {
            Some(prev) => {
                st.prev_mode = prev;
                st.mode_since = t;
            }
            None => {
                st.prev_mode = mode;
                st.mode_since = f32::NEG_INFINITY;
            }
        }
        st.mode = Some(mode);
    }
    let w = crate::sca::crossfade_weight(t - st.mode_since, ANIM_BLEND_SECS);
    // Phase 151: the walk cycle advances with the ground speed (FA scales the walk animator
    // with the unit's speed), so feet stay planted while accelerating, braking or held to a
    // formation's speed; turning on the spot steps at the rim speed of the turn.
    if rig.walk.is_some() && (mode == AnimMode::Walk || st.prev_mode == AnimMode::Walk) {
        let rim = st.yaw_rate.abs() * asset.half_ext[0].max(asset.half_ext[1]) * inst_scale(&inst);
        st.walk_t = rig.advance_walk(st.walk_t, st.speed().max(rim), inst_scale(&inst), dt);
    }

    // 3. Turret aim. Engaged: the barrel slews in world space toward the sim turret yaw (which
    // already turns at the blueprint `TurretYawSpeed`), so a turning hull never drags it off
    // target. Idle: mobile turrets return to rest relative to the hull; structure turrets hold
    // their last heading (FA `weapon.lua`: `SetResetPoseTime(9999999)` for STRUCTURE).
    let hull_turn = crate::sca::wrap_angle_pi(yaw - st.aim_hull_yaw);
    st.aim_hull_yaw = yaw;
    if st.aim_init {
        match st.aim_target {
            Some((world_yaw, tp)) => {
                // Slew in world space; a target resting on the hull turns with it.
                let cur_world = st.aim_yaw + yaw - hull_turn;
                let next = crate::sca::slew_angle(cur_world, world_yaw, fx.yaw_speed * dt + hull_turn.abs());
                st.aim_yaw = crate::sca::wrap_angle_pi(next - yaw);
                st.aim_pitch = approach(st.aim_pitch, tp, fx.pitch_speed * dt);
            }
            None if u.role.is_structure() => {}
            None => {
                st.aim_yaw = crate::sca::slew_angle(st.aim_yaw, 0.0, fx.yaw_speed * dt);
                st.aim_pitch = approach(st.aim_pitch, 0.0, fx.pitch_speed * dt);
            }
        }
    } else {
        let (ty, tp) = st.aim_target.map(|(yw, p)| (crate::sca::wrap_angle_pi(yw - yaw), p)).unwrap_or((0.0, 0.0));
        st.aim_yaw = ty;
        st.aim_pitch = tp;
        st.aim_init = true;
    }
    let aim = AimPose {
        yaw: st.aim_yaw,
        pitch: st.aim_pitch,
        recoil: crate::sca::recoil_curve(t - st.shot_at, fx.recoil_return_secs),
    };
    // Phase 194: slew every turreted weapon on its own. Active weapons track the sim weapon's
    // world yaw (the sim already slews at `TurretYawSpeed`); idle weapons return to their bind
    // facing. Yaw is clamped to the FA manipulator arc (`TurretYaw ± TurretYawRange`, relative
    // to the bone's bind facing) and pitch to `TurretPitch ± TurretPitchRange`, so a stern
    // turret neither aims through the hull nor elevates like an AA gun.
    let mut weapon_aim = [AimPose::default(); crate::sca::MAX_WEAPON_AIM];
    let mut weapon_aim_mask = 0u16;
    // Settled weapons at rest keep the bind pose through the unit-wide aim, so an idle
    // turreted unit costs exactly the pre-Phase-194 path (no slew, no per-weapon pose).
    if !fx.weapon_aim.is_empty() && !(st.weapon_target.is_none() && st.aim_w_settled) {
        let hull_pos = [inst.row0[3], inst.row1[3], inst.row2[3]];
        let aim_w = st.aim_w.get_or_insert_with(|| Box::new(AimWState::default()));
        let mut all_rest = st.weapon_target.is_none();
        for (wi, w) in fx.weapon_aim.iter().enumerate().take(crate::sca::MAX_WEAPON_AIM) {
            if w.yaw_bone.is_none() && w.pitch_bone.is_none() {
                continue;
            }
            let active = st.weapon_target.as_deref().is_some_and(|tg| {
                if tg.air {
                    w.anti_air
                } else if !w.anti_surface {
                    false
                } else if w.sub_only {
                    tg.sub
                } else if w.naval_only {
                    tg.naval
                } else {
                    true
                }
            });
            let (desired_world, desired_pitch) = if active {
                let tg = *st.weapon_target.as_deref().unwrap();
                let sim_yaw = w
                    .sim_idx
                    .and_then(|i| u.weapons.get(i))
                    .map(|ws| ws.yaw as f32 / 1000.0)
                    .unwrap_or_else(|| (tg.pos[0] - hull_pos[0]).atan2(tg.pos[2] - hull_pos[2]));
                let arc = if w.splash && !tg.air { (tg.dist / 4.0).min(18.0) } else { 0.0 };
                let lo = w.pitch_center - w.pitch_range.abs();
                let hi = w.pitch_center + w.pitch_range.abs();
                let pitch = crate::sca::aim_pitch(tg.dist, tg.dy, arc, lo.min(hi), hi.max(lo));
                (sim_yaw, pitch.clamp(lo.min(hi), hi.max(lo)))
            } else {
                // Rest is the bind facing at bind elevation, as before Phase 194; the
                // pitch centre only bounds active elevation, it is not a rest angle.
                (yaw + w.bind_yaw + w.yaw_center, 0.0)
            };
            if !st.aim_w_init {
                aim_w.world[wi] = desired_world;
                aim_w.pitch[wi] = desired_pitch;
            } else {
                aim_w.world[wi] =
                    crate::sca::slew_angle(aim_w.world[wi], desired_world, w.yaw_speed * dt + hull_turn.abs());
                aim_w.pitch[wi] = approach(aim_w.pitch[wi], desired_pitch, w.pitch_speed * dt);
            }
            let mut rel = crate::sca::wrap_angle_pi(aim_w.world[wi] - yaw - w.bind_yaw);
            if w.yaw_range > 1e-3 && w.yaw_range < core::f32::consts::PI - 1e-3 {
                rel = rel.clamp(w.yaw_center - w.yaw_range, w.yaw_center + w.yaw_range);
                aim_w.world[wi] = yaw + w.bind_yaw + rel;
            }
            weapon_aim[wi] = AimPose { yaw: rel, pitch: aim_w.pitch[wi], recoil: aim.recoil };
            weapon_aim_mask |= 1u16 << wi;
            if all_rest
                && (crate::sca::wrap_angle_pi(aim_w.world[wi] - desired_world).abs() > 1e-3
                    || aim_w.pitch[wi].abs() > 1e-3)
            {
                all_rest = false;
            }
        }
        st.aim_w_settled = all_rest;
        st.aim_w_init = true;
    }
    let nacelle_tilt = if !rig.controls.nacelle_bones.is_empty() {
        let spd = st.speed();
        ((spd / 10.0).clamp(0.0, 1.0) * 0.45).clamp(0.0, 0.55)
    } else {
        0.0
    };
    let proc_pose = crate::sca::ProceduralPose {
        aim,
        weapon_aim,
        weapon_aim_mask,
        shot_seq: st.shot_seq,
        wheel_angle: if rig.controls.wheel_bones.is_empty() { 0.0 } else { st.wheel_angle },
        spinner_angle: if rig.controls.spinner_bones.is_empty() { 0.0 } else { st.spinner_angle },
        door_open: if rig.controls.door_bones.is_empty() { 0.0 } else { st.door_open },
        gear_deploy: if rig.controls.gear_bones.is_empty() { 0.0 } else { st.gear_deploy },
        nacelle_tilt,
        idle_clock: if rig.controls.idle_bones.is_empty() { [0.0; crate::sca::IDLE_GATES] } else { st.idle_clock },
        idle_open: if rig.controls.idle_bones.is_empty() { [0.0; crate::sca::IDLE_GATES] } else { st.idle_open },
        tread_phase: if rig.controls.tread_bones.is_empty() { [0.0; 2] } else { st.tread_phase },
        storage: rig
            .controls
            .idle_bones
            .iter()
            .any(|b| matches!(b.motion, crate::sca::IdleMotion::Storage { .. }))
            .then_some(st.storage_fill),
    };
    let hold_open_t = match (&rig.hold_open, asset.idle.as_ref()) {
        (Some(_), Some(i)) => st.idle_open[usize::from(i.open_gate).min(crate::sca::IDLE_GATES - 1)],
        _ => 0.0,
    };
    let (work_w, work_t) = (st.work_w, st.work_t);
    let door_w = if rig.door.is_some() { st.door_open } else { 0.0 };
    let upgrade_w = if rig.upgrade.is_some() { st.upgrade_w } else { 0.0 };
    let activate_on = rig.activate.is_some() && upgrade_w <= 1e-3;
    let water_w = if rig.water.is_some() { st.water_w } else { 0.0 };
    let gear_clip_on = rig.land.is_some() || rig.takeoff.is_some();
    let transport_open_w = if rig.transport_open.is_some() { st.transport_open } else { 0.0 };
    let unpack_w = if rig.weapon_unpack.is_some() { st.unpack_w } else { 0.0 };
    let fire_elapsed = if let Some(fc) = &rig.fire {
        let e = t - st.fire_anim_at;
        if e.is_finite() && e >= 0.0 && e < fc.play_secs() { e } else { -1.0 }
    } else {
        -1.0
    };
    let reload_elapsed = if let Some(rc) = &rig.reload {
        let e = t - st.reload_anim_at;
        if e.is_finite() && e >= 0.0 && e < rc.duration() { e } else { -1.0 }
    } else {
        -1.0
    };
    let blending = w < 1.0 && st.prev_mode != mode;
    let has_overlay = work_w > 1e-3
        || door_w > 1e-3
        || upgrade_w > 1e-3
        || activate_on
        || water_w > 1e-3
        || gear_clip_on
        || transport_open_w > 1e-3
        || unpack_w > 1e-3
        || fire_elapsed >= 0.0
        || reload_elapsed >= 0.0
        || hold_open_t > 1e-4;
    if mode == AnimMode::Rest && !blending && !has_overlay && proc_pose.is_neutral() {
        return (inst, None);
    }
    // Off-screen (culled) units keep their animation state but sample no pose.
    if !sample_pose {
        return (inst, None);
    }

    // 4. Pose = blend(prev clip, clip) -> overlays -> procedural layers -> palette (deferred).
    let job = PoseJob {
        asset_idx,
        mode,
        prev_mode: st.prev_mode,
        blending,
        w,
        t,
        phase: unit_anim_phase(u.id),
        walk_t: st.walk_t,
        work_w,
        work_t,
        door_w,
        upgrade_w,
        upgrade_prog: st.upgrade_prog,
        activate_t: st.activate_t,
        activate_on,
        water_w,
        gear_deploy: st.gear_deploy,
        gear_rising: st.gear_rising,
        gear_clip_on,
        transport_open_w,
        unpack_w,
        fire_elapsed,
        reload_elapsed,
        hold_open_t,
        proc_pose,
    };
    (inst, Some(job))
}

fn icon_anchor(
    atlas: &crate::scene::StrategicIconAtlas,
    icon_names: &BTreeMap<String, String>,
    type_id: &str,
    pos: [f32; 3],
    rgb: [f32; 3],
    state: crate::strategic_icons::IconState,
) -> IconAnchor {
    // Phase 141: FA's texture for the state at its native size, always in the army colour
    // (the overlay tint keeps the selection rim white and the outline black).
    let name = icon_names.get(type_id).map(String::as_str).unwrap_or("icon_land1_directfire");
    let r = atlas.rect(name, state);
    (pos, r.uv, [rgb[0], rgb[1], rgb[2], 1.0], r.size)
}

/// CPU-only snapshot warm-up: builds (and discards) the render frame for each of the last
/// [`SNAPSHOT_WARMUP_TICKS`] ticks before `final_tick`, so diff-derived effects (death clips,
/// shield ripples, recoil, banking, contrails, wakes, sinking wrecks, trails) have history when
/// the PNG frame is rendered. Never touches the simulation.
pub fn snapshot_warm_up(
    session: &crate::play::PlaySession,
    scmap: &ScMap,
    meshes: &crate::play::UnitMeshCache,
    aspect: f32,
    final_tick: u64,
) {
    {
        let mut t = session.decals.borrow_mut();
        t.pads.set_rules(meshes.living.tarmac_rules());
        t.observe(&session.world);
    }
    if session.world.tick() + SNAPSHOT_WARMUP_TICKS < final_tick {
        return;
    }
    let cam = crate::play::battle_snapshot_camera(&session.world, scmap, aspect);
    let _ = crate::play::build_skirmish_render_frame(session, scmap, meshes, &cam);
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-6 { [v[0] / l, v[1] / l, v[2] / l] } else { [0.0, 1.0, 0.0] }
}

/// Projects world-space icon anchors to screen icons (NDC centres; off-screen ones dropped).
fn project_icons(icons: &[IconAnchor], vp: &[[f32; 4]; 4]) -> Vec<crate::mesh_lod::ScreenIcon> {
    let mut out = Vec::with_capacity(icons.len());
    for &(p, uv, color, size) in icons {
        let cx = vp[0][0] * p[0] + vp[1][0] * p[1] + vp[2][0] * p[2] + vp[3][0];
        let cy = vp[0][1] * p[0] + vp[1][1] * p[1] + vp[2][1] * p[2] + vp[3][1];
        let cw = vp[0][3] * p[0] + vp[1][3] * p[1] + vp[2][3] * p[2] + vp[3][3];
        if cw <= 1e-4 {
            continue;
        }
        let (nx, ny) = (cx / cw, cy / cw);
        if nx.abs() > 1.1 || ny.abs() > 1.1 {
            continue;
        }
        out.push(crate::mesh_lod::ScreenIcon { ndc: [nx, ny], uv, color, size, count: 1 });
    }
    out
}

/// Projects world-space icon anchors to NDC quads (`px` pixels wide) for the HUD pass.
#[cfg(test)]
fn build_icon_quads(
    icons: &[IconAnchor],
    vp: &[[f32; 4]; 4],
    width: u32,
    height: u32,
) -> (Vec<crate::viewer::HudVertex>, Vec<u32>) {
    crate::mesh_lod::icon_quads(&project_icons(icons, vp), width as f32, height as f32, None)
}

// ---------------------------------------------------------------------------
// Phase 61: `farust anim --coverage` roster audit & showcase snapshot suite
// ---------------------------------------------------------------------------

/// Per-unit animation audit produced by [`compute_anim_coverage`].
#[derive(Debug, Clone)]
pub struct UnitAnimAudit {
    pub id: String,
    pub faction: String,
    pub tier: u8,
    pub is_mobile: bool,
    pub is_air: bool,
    pub is_factory: bool,
    pub is_builder: bool,
    pub is_transport: bool,
    pub has_weapons: bool,
    pub motion_kind: MotionAnimKind,
    pub has_idle: bool,
    pub has_death: bool,
    pub has_work: bool,
    pub has_door: bool,
    pub has_procedural_doors: bool,
    pub has_upgrade: bool,
    pub has_activate: bool,
    pub has_fire_clip: bool,
    pub has_unpack_clip: bool,
    pub has_reload_clip: bool,
    pub has_turret: bool,
    pub has_recoil: bool,
    pub has_muzzle_bones: bool,
    pub has_build_bones: bool,
    pub has_gear_anim: bool,
    /// FA provides a landing / take-off clip for this aircraft (blueprint `AnimationLand` /
    /// `AnimationTakeOff` or a `_aland` / `_atakeoff` clip in the unit folder) that binds to at
    /// least one bone of its mesh. Independent of what the rig resolved (`has_gear_clip`).
    pub fa_gear_clip_expected: bool,
    /// The rig resolved a land or take-off clip (gear bones not counted).
    pub has_gear_clip: bool,
    pub has_transport_open: bool,
    pub has_transport_attach: bool,
    pub has_water_clip: bool,
    pub has_wheels: bool,
    pub has_spinners: bool,
}

impl UnitAnimAudit {
    /// True when a mobile unit has a working move animation or flight/naval/hover/vehicle model.
    pub fn has_move_or_flight(&self) -> bool {
        self.motion_kind.has_move_or_flight()
    }
}

/// Summary report returned by [`compute_anim_coverage`].
#[derive(Debug, Clone, Default)]
pub struct AnimCoverageReport {
    pub units: Vec<UnitAnimAudit>,
}

impl AnimCoverageReport {
    pub fn mobile_total(&self) -> usize {
        self.units.iter().filter(|u| u.is_mobile).count()
    }

    pub fn mobile_covered(&self) -> usize {
        self.units.iter().filter(|u| u.is_mobile && u.has_move_or_flight()).count()
    }

    pub fn mobile_pct(&self) -> f64 {
        let tot = self.mobile_total();
        if tot == 0 { 100.0 } else { self.mobile_covered() as f64 * 100.0 / tot as f64 }
    }

    pub fn roster_total(&self) -> usize {
        self.units.len()
    }

    /// Units that either have a working move/flight model (mobile) or active construction/structure
    /// animation (stationary structures all rise with build progress + wreck settle, plus any
    /// turret/door/work/activate/upgrade/death clips).
    pub fn roster_animated(&self) -> usize {
        self.units.iter().filter(|u| if u.is_mobile { u.has_move_or_flight() } else { true }).count()
    }
}

/// Audits animation coverage across every playable unit of the FA roster using the exact same
/// [`build_unit_rig_and_fx`] pipeline used by [`LivingBattlefield::load`].
pub fn compute_anim_coverage(game_dir: &Path) -> Result<AnimCoverageReport, String> {
    use crate::flowfield::NavDomain;
    let catalog = crate::skirmish::Catalog::load(game_dir)?;
    let units_scd = crate::scd::gamedata_dir(game_dir).join("units.scd");

    let mut playable_ids: Vec<(String, String, u8)> = Vec::new();
    for (id, entry) in &catalog.roster.entries {
        if entry.status != crate::roster::Status::Playable {
            continue;
        }
        let fac = entry
            .faction
            .and_then(|fi| crate::roster::FACTION_CATS.get(fi).map(|(k, _)| (*k).to_string()))
            .unwrap_or_else(|| "-".to_string());
        playable_ids.push((id.clone(), fac, entry.tier));
    }
    playable_ids.sort_by(|a, b| a.0.cmp(&b.0));

    let mut wanted = BTreeSet::new();
    let mut unit_dirs = BTreeSet::new();
    for (id, _, _) in &playable_ids {
        let l = id.to_ascii_lowercase();
        unit_dirs.insert(format!("units/{l}/"));
        wanted.insert(format!("units/{l}/{l}_unit.bp"));
        wanted.insert(format!("units/{l}/{l}_lod0.scm"));
        wanted.insert(format!("units/{l}/{l}_lod1.scm"));
    }
    let files: BTreeMap<String, Vec<u8>> = crate::scd::read_scd_matching(&units_scd, |n| wanted.contains(&lc_norm(n)))
        .map_err(|e| format!("{}: {e}", units_scd.display()))?
        .into_iter()
        .map(|(k, b)| (lc_norm(&k), b))
        .collect();
    let file = |id: &str, suffix: &str| {
        let l = id.to_ascii_lowercase();
        files.get(&format!("units/{l}/{l}{suffix}"))
    };

    let threads = crate::jobs::default_thread_count();
    let infos: Vec<Option<crate::scene::UnitDisplayInfo>> = par_map_ordered(&playable_ids, threads, |_, (id, _, _)| {
        let bytes = file(id, "_unit.bp")?;
        let bp = crate::blueprint::parse_blueprint(&String::from_utf8_lossy(bytes)).ok()?;
        Some(crate::scene::parse_unit_display_info(&bp))
    });

    let mut anim_paths = BTreeSet::new();
    for info in infos.iter().flatten() {
        collect_display_anim_paths(info, &mut anim_paths);
    }
    let anim_raw: Vec<(String, Vec<u8>)> = crate::scd::read_scd_matching(&units_scd, |n| {
        let ln = lc_norm(n);
        if anim_paths.contains(&ln) {
            return true;
        }
        if !ln.ends_with(".sca") {
            return false;
        }
        if let Some((dir, base)) = ln.rsplit_once('/') {
            let prefix = format!("{dir}/");
            if unit_dirs.contains(&prefix) {
                return [
                    "_afire",
                    "_attack",
                    "_abuild",
                    "_aopen",
                    "_aplatform",
                    "_aactivate",
                    "_apump",
                    "_atakeoff",
                    "_aland",
                    "_areload",
                    "_aload",
                    "_aupgrade",
                    "_awheels",
                    "_aswim",
                    "_aconstruct",
                    "_aunfold",
                    "_aloop",
                ]
                .iter()
                .any(|pat| base.contains(pat));
            }
        }
        false
    })
    .unwrap_or_default();

    let mut folder_scas: HashMap<String, Vec<String>> = HashMap::new();
    for (k, _) in &anim_raw {
        let ln = lc_norm(k);
        if let Some((dir, _)) = ln.rsplit_once('/') {
            folder_scas.entry(dir.to_string()).or_default().push(ln);
        }
    }
    for list in folder_scas.values_mut() {
        list.sort();
    }
    let anims: BTreeMap<String, crate::sca::ScaAnimation> = par_map_ordered(&anim_raw, threads, |_, (k, b)| {
        crate::sca::ScaAnimation::parse(b).ok().map(|a| (lc_norm(k), a))
    })
    .into_iter()
    .flatten()
    .collect();

    let no_proj = |_: &Option<String>| -> Option<String> { None };
    let idle_scripts = unit_scripts_playing_idle(&units_scd, &unit_dirs);
    let units: Vec<UnitAnimAudit> = par_map_ordered(&playable_ids, threads, |i, (id, fac, tier)| {
        let utype = catalog.types.get(id)?;
        let scm = [("_lod0.scm", true), ("_lod1.scm", false)].into_iter().find_map(|(suf, _)| {
            let m = ScmMesh::parse(file(id, suf)?).ok()?;
            (!m.vertices.is_empty() && !m.indices.is_empty() && m.bounds.is_some()).then_some(m)
        });
        let dir_key = format!("units/{}", id.to_ascii_lowercase());
        let fscas = folder_scas.get(&dir_key).map(Vec::as_slice).unwrap_or(&[]);
        let (rig, fx) = match scm {
            Some(ref m) => {
                let b = m.bounds.unwrap();
                let span_raw = raw_mesh_span(b.min, b.max);
                let bp_scale = infos[i].as_ref().and_then(|inf| inf.has_uniform_scale.then_some(inf.uniform_scale));
                let (off, sc) = normalization_for_bounds(b.min, b.max, unit_mesh_span(utype, span_raw, bp_scale));
                let (rig, fx, _) = build_unit_rig_and_fx(
                    utype,
                    m,
                    off,
                    sc,
                    span_raw,
                    infos[i].as_ref(),
                    &anims,
                    fscas,
                    idle_scripts.contains(&dir_key),
                    &no_proj,
                    content_name_rules(),
                );
                (Some(rig), fx)
            }
            None => (None, UnitFxInfo::default()),
        };
        let is_mobile = !utype.role.is_structure();
        let is_air = utype.domain == NavDomain::Air;
        let has_weapons = !utype.weapons.is_empty();
        Some(UnitAnimAudit {
            id: id.clone(),
            faction: fac.clone(),
            tier: *tier,
            is_mobile,
            is_air,
            is_factory: fx.is_factory,
            is_builder: fx.is_builder,
            is_transport: fx.is_transport,
            has_weapons,
            motion_kind: fx.motion_kind,
            has_idle: rig.as_ref().is_some_and(|r| r.idle.is_some()),
            has_death: rig.as_ref().is_some_and(|r| !r.death.is_empty()),
            has_work: rig.as_ref().is_some_and(|r| r.work.is_some()),
            has_door: rig.as_ref().is_some_and(|r| r.door.is_some() || !r.controls.door_bones.is_empty()),
            has_procedural_doors: rig.as_ref().is_some_and(|r| r.door.is_none() && !r.controls.door_bones.is_empty()),
            has_upgrade: rig.as_ref().is_some_and(|r| r.upgrade.is_some()),
            has_activate: rig.as_ref().is_some_and(|r| r.activate.is_some()),
            has_fire_clip: rig.as_ref().is_some_and(|r| r.fire.is_some()),
            has_unpack_clip: rig.as_ref().is_some_and(|r| r.weapon_unpack.is_some()),
            has_reload_clip: rig.as_ref().is_some_and(|r| r.reload.is_some()),
            has_turret: rig.as_ref().is_some_and(|r| r.has_turret()),
            has_recoil: rig.as_ref().is_some_and(|r| !r.controls.recoil_bones.is_empty()),
            has_muzzle_bones: rig.as_ref().is_some_and(|r| !r.controls.muzzle_bones.is_empty()),
            has_build_bones: rig.as_ref().is_some_and(|r| !r.controls.build_effect_bones.is_empty()),
            has_gear_anim: rig
                .as_ref()
                .is_some_and(|r| r.land.is_some() || r.takeoff.is_some() || !r.controls.gear_bones.is_empty()),
            fa_gear_clip_expected: is_air
                && scm.as_ref().is_some_and(|m| {
                    let names: Vec<&str> = m.bones.iter().map(|b| b.name.as_str()).collect();
                    let binds = |p: &str| {
                        anims.get(&lc_norm(p)).is_some_and(|a| crate::sca::AnimClip::new(a.clone(), &names).is_some())
                    };
                    let bp = infos[i]
                        .as_ref()
                        .is_some_and(|inf| [&inf.land_anim, &inf.takeoff_anim].into_iter().flatten().any(|p| binds(p)));
                    bp || fscas.iter().any(|p| {
                        let base = p.rsplit('/').next().unwrap_or(p);
                        (base.contains("_aland") || base.contains("_atakeoff")) && binds(p)
                    })
                }),
            has_gear_clip: rig.as_ref().is_some_and(|r| r.land.is_some() || r.takeoff.is_some()),
            has_transport_open: rig.as_ref().is_some_and(|r| r.transport_open.is_some()),
            has_transport_attach: rig.as_ref().is_some_and(|r| !r.controls.transport_attach_bones.is_empty()),
            has_water_clip: rig.as_ref().is_some_and(|r| r.water.is_some()),
            has_wheels: rig.as_ref().is_some_and(|r| !r.controls.wheel_bones.is_empty()),
            has_spinners: rig.as_ref().is_some_and(|r| !r.controls.spinner_bones.is_empty()),
        })
    })
    .into_iter()
    .flatten()
    .collect();

    Ok(AnimCoverageReport { units })
}

/// Phase 218: every FA unit's clip keys (blueprint and script) judged against the clip slots
/// its loaded rig plays (see [`crate::clip_moments`]).
pub fn compute_clip_key_rows(game_dir: &Path) -> Result<Vec<crate::clip_moments::KeyRow>, String> {
    use crate::clip_moments::{SlotLive, UnitFacts, UnitInput};
    let catalog = crate::skirmish::Catalog::load(game_dir)?;
    let living = LivingBattlefield::load(Some(game_dir), &catalog);
    let ids: BTreeSet<String> = catalog
        .types
        .iter()
        .filter(|(id, t)| t.ext.content_art.is_none() && living.asset(id).is_some())
        .map(|(id, _)| id.clone())
        .collect();
    let data = crate::clip_moments::read_fa_clip_data(game_dir, &ids)?;
    let id_list: Vec<String> = ids.iter().cloned().collect();
    let extracted = crate::structure_idle::extract_fa(game_dir, &id_list);
    let inputs: Vec<UnitInput> = ids
        .iter()
        .filter_map(|id| {
            let a = living.asset(id)?;
            let life = extracted.get(id).map(|e| &e.life);
            let facts = UnitFacts {
                id: id.clone(),
                idle_open: life.and_then(|l| l.open_clip.clone()),
                idle_loop: life.and_then(|l| l.loop_clip.clone()),
                idle_idle: life.is_some_and(|l| l.idle_clip),
                unpacks: data.blueprints.get(id).map(crate::clip_moments::weapon_unpacks).unwrap_or_default(),
                is_transport: a.fx.is_transport,
            };
            let live = SlotLive { builds: a.fx.is_builder || a.fx.is_factory, transport: a.fx.is_transport };
            Some(UnitInput {
                uses: crate::clip_moments::unit_uses(id, &data),
                slots: a.rig.as_ref().map(|r| crate::clip_moments::rig_slots(r, live)).unwrap_or_default(),
                bones: a
                    .rig
                    .as_ref()
                    .map(|r| r.bones.iter().map(|b| b.name.trim().to_ascii_lowercase()).collect())
                    .unwrap_or_default(),
                facts,
            })
        })
        .collect();
    Ok(crate::clip_moments::compute_rows(&inputs, &data.anims))
}

/// CLI handler for `farust anim --coverage [GAME_DIR] [--faction F] [--missing] [--json]`.
pub fn cmd_anim_coverage(args: &[String]) -> Result<(), String> {
    let flag_val = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let only_fac = flag_val("--faction").map(|s| s.to_ascii_lowercase());
    let show_missing = args.iter().any(|a| a == "--missing");
    let json = args.iter().any(|a| a == "--json");
    let game_dir = args
        .iter()
        .enumerate()
        .skip(2)
        .find(|&(i, a)| {
            !a.starts_with("--")
                && !a.eq_ignore_ascii_case("coverage")
                && args.get(i.saturating_sub(1)).map(String::as_str) != Some("--faction")
        })
        .map(|(_, a)| std::path::PathBuf::from(a))
        .unwrap_or_else(crate::scd::default_game_dir);

    // Phase 179: `--idle` reports only the structure idle life (works without FA data).
    let idle_only = args.iter().any(|a| a == "--idle");
    let has_fa = crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file();
    if idle_only || !has_fa {
        let rows = compute_idle_coverage(has_fa.then_some(game_dir.as_path()))?;
        if !idle_only && !json {
            println!("anim coverage: FA data not found ({}); content units only", game_dir.display());
        }
        cmd_idle_coverage(args, &rows, idle_only, json);
        return Ok(());
    }

    let full = compute_anim_coverage(&game_dir)?;
    let units: Vec<UnitAnimAudit> = full
        .units
        .into_iter()
        .filter(|u| only_fac.as_ref().is_none_or(|f| u.faction.starts_with(f.as_str())))
        .collect();
    let rep = AnimCoverageReport { units };

    let mob_tot = rep.mobile_total();
    let mob_cov = rep.mobile_covered();
    let mob_pct = rep.mobile_pct();
    let tot = rep.roster_total();
    let struct_tot = tot - mob_tot;

    let count = |f: fn(&UnitAnimAudit) -> bool| rep.units.iter().filter(|u| f(u)).count();
    let walk_n = count(|u| u.motion_kind == MotionAnimKind::WalkClip);
    let flight_n = count(|u| u.motion_kind == MotionAnimKind::FlightModel);
    let naval_n = count(|u| u.motion_kind == MotionAnimKind::NavalModel);
    let hover_n = count(|u| u.motion_kind == MotionAnimKind::HoverModel);
    let veh_n = count(|u| u.motion_kind == MotionAnimKind::TrackedWheeled);
    let none_mob_n = count(|u| u.is_mobile && u.motion_kind == MotionAnimKind::None);

    let armed_n = count(|u| u.has_weapons);
    let muzzle_n = count(|u| u.has_weapons && u.has_muzzle_bones);
    let turret_n = count(|u| u.has_weapons && u.has_turret);
    let recoil_n = count(|u| u.has_weapons && u.has_recoil);
    let fire_n = count(|u| u.has_fire_clip);
    let unpack_n = count(|u| u.has_unpack_clip);
    let reload_n = count(|u| u.has_reload_clip);

    let builder_fac_n = count(|u| u.is_builder || u.is_factory);
    let build_bones_n = count(|u| (u.is_builder || u.is_factory) && u.has_build_bones);
    let fac_n = count(|u| u.is_factory);
    let fac_door_n = count(|u| u.is_factory && u.has_door);
    let fac_proc_door_n = count(|u| u.is_factory && u.has_procedural_doors);
    let fac_work_n = count(|u| u.is_factory && u.has_work);
    let upgrade_n = count(|u| u.has_upgrade);
    let activate_n = count(|u| u.has_activate);
    let spinner_n = count(|u| u.has_spinners);
    let wheel_n = count(|u| u.has_wheels);
    let death_n = count(|u| u.has_death);
    let air_n = count(|u| u.is_air);
    let air_gear_clip_n = count(|u| u.is_air && u.has_gear_anim);
    let air_gear_exp_n = count(|u| u.fa_gear_clip_expected);
    let air_gear_res_n = count(|u| u.is_air && u.has_gear_clip);
    let trans_n = count(|u| u.is_transport);
    let trans_open_n = count(|u| u.is_transport && u.has_transport_open);
    let trans_attach_n = count(|u| u.is_transport && u.has_transport_attach);
    let water_n = count(|u| u.has_water_clip);
    let idle_n = count(|u| u.has_idle);
    let overall_pct = if tot == 0 { 100.0 } else { rep.roster_animated() as f64 * 100.0 / tot as f64 };

    if json {
        println!(
            "{{\"roster_total\":{tot},\"mobile_total\":{mob_tot},\"mobile_covered\":{mob_cov},\"mobile_pct\":{mob_pct:.2},\"structures\":{struct_tot},\"overall_pct\":{overall_pct:.2},\"motion\":{{\"walk_clip\":{walk_n},\"flight_model\":{flight_n},\"naval_model\":{naval_n},\"hover_model\":{hover_n},\"tracked_wheeled\":{veh_n},\"wheel_bones\":{wheel_n},\"missing\":{none_mob_n}}},\"weapons\":{{\"armed\":{armed_n},\"muzzle_bones\":{muzzle_n},\"turret\":{turret_n},\"recoil\":{recoil_n},\"fire_clip\":{fire_n},\"unpack_clip\":{unpack_n},\"reload_clip\":{reload_n}}},\"construction\":{{\"builders_and_factories\":{builder_fac_n},\"build_effect_bones\":{build_bones_n},\"factories\":{fac_n},\"factory_doors\":{fac_door_n},\"factory_procedural_doors\":{fac_proc_door_n},\"factory_work_clips\":{fac_work_n},\"upgrade_clips\":{upgrade_n},\"activate_clips\":{activate_n}}},\"air_and_transport\":{{\"aircraft\":{air_n},\"takeoff_landing\":{flight_n},\"landing_gear\":{air_gear_clip_n},\"transports\":{trans_n},\"transport_open_clips\":{trans_open_n},\"transport_attach_bones\":{trans_attach_n}}},\"death_clips\":{death_n},\"wreck_settle\":{tot},\"spinners\":{spinner_n},\"water_clips\":{water_n},\"idle_clips\":{idle_n}}}"
        );
        return Ok(());
    }

    println!("anim coverage: {tot} playable roster units ({mob_tot} mobile, {struct_tot} structures)");
    println!(
        "  move / flight model (mobile): {mob_cov}/{mob_tot} ({mob_pct:.1}%) | roster overall: {}/{tot} ({overall_pct:.1}%)",
        rep.roster_animated()
    );
    println!(
        "    walk_clip={walk_n}  flight_model={flight_n}  naval_model={naval_n}  hover_model={hover_n}  tracked_wheeled={veh_n} (wheels={wheel_n})  missing={none_mob_n}"
    );
    println!(
        "  construction & structures: rise+nano-seam={tot}/{tot}  build_effect_bones={build_bones_n}/{builder_fac_n}  factory_doors={fac_door_n}/{fac_n} (clip={} proc={fac_proc_door_n})  factory_work={fac_work_n}/{fac_n}  upgrade={upgrade_n}  activate={activate_n}  spinners={spinner_n}",
        fac_door_n.saturating_sub(fac_proc_door_n)
    );
    println!(
        "  weapons: muzzle_bones={muzzle_n}/{armed_n}  turret_aim={turret_n}/{armed_n}  recoil={recoil_n}/{armed_n}  fire_clip={fire_n}  unpack_clip={unpack_n}  reload_clip={reload_n}"
    );
    println!(
        "  air / transports / naval / death: takeoff+landing={flight_n}/{air_n}  landing_gear(clip/bones)={air_gear_clip_n}/{air_n}  gear_clips(FA provides/resolved)={air_gear_exp_n}/{air_gear_res_n}  transports_attach={trans_attach_n}/{trans_n} (open_clips={trans_open_n})  naval_rocking={naval_n}/{naval_n}  water_clips={water_n}  idle_clips={idle_n}  death_clips={death_n}  wreck_settle={tot}/{tot}"
    );

    // Per-faction table.
    println!("  per-faction mobile move/flight coverage:");
    for &(fkey, _) in &crate::roster::FACTION_CATS {
        if only_fac.as_ref().is_some_and(|f| !fkey.starts_with(f.as_str())) {
            continue;
        }
        let fm: Vec<&UnitAnimAudit> = rep.units.iter().filter(|u| u.faction == fkey && u.is_mobile).collect();
        let fc = fm.iter().filter(|u| u.has_move_or_flight()).count();
        let ft = rep.units.iter().filter(|u| u.faction == fkey).count();
        let fp = if fm.is_empty() { 100.0 } else { fc as f64 * 100.0 / fm.len() as f64 };
        println!("    {fkey:<10} mobile {fc:>2}/{:<2} ({fp:5.1}%) | total roster {ft:>3}", fm.len());
    }
    cmd_idle_coverage(args, &compute_idle_coverage(Some(&game_dir))?, false, false);
    // Phase 218: every blueprint clip key against the moment it plays (`--keys`: list the
    // waived / gap rows, `--keys --all`: every row; `--check`: fail on a gap).
    let keys = compute_clip_key_rows(&game_dir)?;
    let detail = match (args.iter().any(|a| a == "--keys"), args.iter().any(|a| a == "--all")) {
        (true, true) => 2,
        (true, false) => 1,
        _ => 0,
    };
    let keys_result = crate::clip_moments::print_report(&keys, detail, args.iter().any(|a| a == "--check"));

    if show_missing {
        let missing_mob: Vec<&UnitAnimAudit> =
            rep.units.iter().filter(|u| u.is_mobile && !u.has_move_or_flight()).collect();
        if missing_mob.is_empty() {
            println!("  missing mobile move/flight: none");
        } else {
            println!("  missing mobile move/flight ({}):", missing_mob.len());
            for u in missing_mob {
                println!("    {:<8} {:<9} T{}", u.id, u.faction, u.tier);
            }
        }
    }
    keys_result
}

/// Phase 179: one structure of the idle-life coverage report.
#[derive(Debug, Clone)]
pub struct IdleCoverageRow {
    pub id: String,
    pub faction: String,
    /// `fa` (script extraction) or `bp` (`Display.IdleLife`).
    pub source: &'static str,
    pub summary: String,
    pub res: Option<IdleResolve>,
    /// Effects drawn (an emitter compiled or a procedural kind) / effects resolved.
    pub fx_drawn: (usize, usize),
    pub notes: Vec<crate::structure_idle::Note>,
    pub waiver: Option<&'static str>,
    /// Phase 210: every bone the renderer moves by itself on this unit, with its source.
    pub motions: Vec<ProcMotion>,
    /// Phase 210: a content unit listed only for its name-moved bones (no idle life to cover).
    pub lint_only: bool,
}

impl IdleCoverageRow {
    /// Phase 210: bones moved only for their name (`None` source).
    pub fn name_only(&self) -> impl Iterator<Item = &ProcMotion> {
        self.motions.iter().filter(|m| m.source.is_none())
    }

    /// Why this row is not fully drawn (`None`: drawn, or waived by name).
    pub fn gap(&self) -> Option<String> {
        if self.waiver.is_some() || self.lint_only {
            return None;
        }
        let mut why = Vec::new();
        match &self.res {
            None => why.push("no render asset / rig".to_string()),
            Some(r) => {
                for (name, (ok, tot)) in
                    [("rotators", r.rotators), ("sliders", r.sliders), ("clips", r.clips), ("effects", r.effects)]
                {
                    if ok < tot {
                        why.push(format!("{name} {ok}/{tot}"));
                    }
                }
            }
        }
        if self.fx_drawn.0 < self.fx_drawn.1 {
            why.push(format!("effects drawn {}/{}", self.fx_drawn.0, self.fx_drawn.1));
        }
        for n in &self.notes {
            if n.kind == crate::structure_idle::NoteKind::Unread {
                why.push(format!("unread: {}", n.text));
            }
        }
        // Phase 210: an FA unit moves nothing for its bone names alone.
        if self.source == "fa" {
            for m in self.name_only() {
                why.push(format!("{} moved by name only ({})", m.bone, m.kind));
            }
        }
        (!why.is_empty()).then(|| why.join("; "))
    }
}

/// Faction key of a unit id (FA's second letter, content ids' prefix).
fn idle_faction(id: &str) -> String {
    if let Some((pre, _)) = id.split_once('_') {
        return pre.to_string();
    }
    match id.as_bytes().get(1).map(u8::to_ascii_uppercase) {
        Some(b'E') => "uef",
        Some(b'A') => "aeon",
        Some(b'R') => "cybran",
        Some(b'S') => "seraphim",
        _ => "-",
    }
    .to_string()
}

/// Phase 179: a catalog of the content packages' units alone (no FA data: the synthetic
/// probe catalog plus every `*_unit.bp` of `mods`), for idle coverage and snapshots.
pub fn content_only_catalog(mods: &[crate::mods::Mod]) -> crate::skirmish::Catalog {
    let (_, mut catalog) = crate::perf_cmds::synthetic_probe_map_and_catalog();
    for m in mods {
        for (path, text) in &m.files {
            if !path.to_ascii_lowercase().ends_with("_unit.bp") {
                continue;
            }
            let Ok(root) = crate::blueprint::parse_blueprint(text) else { continue };
            let Some(id) = root.get_str("BlueprintId").map(str::to_ascii_uppercase) else { continue };
            let info = crate::roster::BpInfo::from_blueprint(&id, &root);
            let role = crate::roster::infer_role(&info).unwrap_or(if info.has("STRUCTURE") {
                crate::skirmish::Role::MassStorage
            } else {
                crate::skirmish::Role::Mobile
            });
            catalog.types.insert(id.clone(), crate::skirmish::UnitType::from_blueprint(&id, role, &root));
        }
        if let Some(d) = &m.dir {
            catalog.content_dirs.push(d.clone());
        }
    }
    catalog
}

/// Phase 179: the structure idle-life coverage: every FA structure the script extraction
/// found idle life (or an unread pattern) for, and every content unit declaring
/// `Display.IdleLife` (plus content economy / intel structures missing one), resolved
/// against the rigs, clips and effect library the renderer loads. Works without FA data
/// (content rows only).
pub fn compute_idle_coverage(game_dir: Option<&Path>) -> Result<Vec<IdleCoverageRow>, String> {
    let mods = crate::faction::mods_with_content(None);
    let fa = game_dir.filter(|g| crate::scd::gamedata_dir(g).join("units.scd").is_file());
    let catalog = match fa {
        Some(g) => crate::skirmish::Catalog::load_with_mods(g, &mods)?,
        None => content_only_catalog(&mods),
    };
    let living = LivingBattlefield::load(fa, &catalog);
    let extracted = match fa {
        Some(g) => crate::structure_idle::extract_fa(g, &fa_script_ids(&catalog)),
        None => BTreeMap::new(),
    };
    let row_for = |id: &str, source: &'static str, life: &crate::structure_idle::IdleLife| {
        let asset = living.asset(id);
        let thrust = extracted.get(id).map_or(&[][..], |e| e.thrust.as_slice());
        let motions = asset
            .and_then(|a| a.rig.as_ref())
            .map_or_else(Vec::new, |r| proc_motions(r, (!life.is_empty() || source == "bp").then_some(life), thrust));
        let res = asset.and_then(|a| a.idle_res);
        let fx_drawn = asset.and_then(|a| a.idle.as_ref()).map_or((0, 0), |rt| {
            let drawn = rt
                .fx
                .iter()
                .filter(|f| {
                    f.kind.is_some()
                        || f.emitters.iter().chain(&f.emitters_off).any(|p| living.effects.idle_emitter(p).is_some())
                })
                .count();
            // Refraction-only effects compile but are skipped by design (no refraction pass).
            (drawn, rt.fx.len())
        });
        IdleCoverageRow {
            id: id.to_string(),
            faction: idle_faction(id).to_ascii_lowercase(),
            source,
            summary: life.summary(),
            res,
            fx_drawn,
            notes: Vec::new(),
            waiver: crate::structure_idle::waiver(id),
            motions,
            lint_only: false,
        }
    };
    let mut rows = Vec::new();
    for (id, ex) in &extracted {
        let mut row = row_for(id, "fa", &ex.life);
        if ex.life.is_empty() && ex.notes.is_empty() && row.motions.is_empty() {
            continue;
        }
        if ex.life.is_empty() {
            row.res = Some(IdleResolve::default());
        }
        row.notes = ex.notes.clone();
        rows.push(row);
    }
    for (id, t) in &catalog.types {
        if t.ext.content_art.is_none() {
            continue;
        }
        // Phase 212: a table that only declares wheels / clip-only bones has no idle life to
        // cover; it is listed like an undeclared unit (its motions, with their sources).
        match t.ext.idle_life.as_deref().filter(|l| l.has_runtime()) {
            Some(life) => rows.push(row_for(id, "bp", life)),
            None if crate::structure_idle::wants_idle_life(t) => {
                let mut row = row_for(id, "bp", &crate::structure_idle::IdleLife::default());
                row.notes.push(crate::structure_idle::Note {
                    kind: crate::structure_idle::NoteKind::Unread,
                    text: "economy / intel structure without Display.IdleLife".into(),
                });
                row.res = Some(IdleResolve::default());
                rows.push(row);
            }
            None => {
                // Phase 210: content units that move bones by name only (lint).
                let none = crate::structure_idle::IdleLife::default();
                let row = row_for(id, "bp", t.ext.idle_life.as_deref().unwrap_or(&none));
                if !row.motions.is_empty() {
                    rows.push(IdleCoverageRow { lint_only: true, ..row });
                }
            }
        }
    }
    rows.sort_by(|a, b| a.faction.cmp(&b.faction).then_with(|| a.id.cmp(&b.id)));
    Ok(rows)
}

fn cmd_idle_coverage(args: &[String], rows: &[IdleCoverageRow], detail: bool, json: bool) {
    let only_fac =
        args.iter().position(|a| a == "--faction").and_then(|i| args.get(i + 1)).map(|s| s.to_ascii_lowercase());
    let all: Vec<&IdleCoverageRow> =
        rows.iter().filter(|r| only_fac.as_ref().is_none_or(|f| r.faction.starts_with(f.as_str()))).collect();
    let rows: Vec<&IdleCoverageRow> = all.iter().copied().filter(|r| !r.lint_only).collect();
    // Phase 210: procedural motions (FA: each with its script source; content: name-moved bones).
    let fa_moving: Vec<&IdleCoverageRow> =
        all.iter().copied().filter(|r| r.source == "fa" && !r.motions.is_empty()).collect();
    let fa_bones: usize = fa_moving.iter().map(|r| r.motions.len()).sum();
    let fa_name_only: usize = fa_moving.iter().map(|r| r.name_only().count()).sum();
    let content_named: Vec<&IdleCoverageRow> =
        all.iter().copied().filter(|r| r.source == "bp" && r.name_only().next().is_some()).collect();
    let content_name_only: usize = content_named.iter().map(|r| r.name_only().count()).sum();
    let gaps: Vec<(&IdleCoverageRow, String)> = rows.iter().filter_map(|r| Some((*r, r.gap()?))).collect();
    let waived = rows.iter().filter(|r| r.waiver.is_some()).count();
    let drawn = rows.len() - gaps.len() - waived;
    let mut facs: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for r in &rows {
        let e = facs.entry(r.faction.as_str()).or_default();
        e.0 += 1;
        if r.waiver.is_some() {
            e.2 += 1;
        } else if r.gap().is_none() {
            e.1 += 1;
        }
    }
    if json {
        let fac_json: Vec<String> = facs
            .iter()
            .map(|(f, (n, d, w))| format!("\"{f}\":{{\"rows\":{n},\"drawn\":{d},\"waived\":{w}}}"))
            .collect();
        println!(
            "{{\"idle_life\":{{\"rows\":{},\"drawn\":{drawn},\"waived\":{waived},\"gaps\":{},\"factions\":{{{}}}}},\"motions\":{{\"fa_units\":{},\"fa_bones\":{fa_bones},\"fa_name_only\":{fa_name_only},\"content_units_name_only\":{},\"content_name_only\":{content_name_only}}}}}",
            rows.len(),
            gaps.len(),
            fac_json.join(","),
            fa_moving.len(),
            content_named.len()
        );
        return;
    }
    let pct = if rows.is_empty() { 100.0 } else { (drawn + waived) as f64 * 100.0 / rows.len() as f64 };
    println!(
        "  idle life (Phase 179, FA mobile units since Phase 210): {} units, drawn {drawn}, waived {waived}, gaps {} ({pct:.1}% drawn or waived)",
        rows.len(),
        gaps.len()
    );
    for (f, (n, d, w)) in &facs {
        println!("    {f:<10} {d:>3} drawn + {w:>2} waived / {n:>3}");
    }
    for (r, why) in &gaps {
        println!("    GAP {:<26} {:<3} {}", r.id, r.source, why);
    }
    if detail {
        for r in &rows {
            let res = r.res.map_or_else(
                || "-".to_string(),
                |x| {
                    format!(
                        "rot {}/{} slide {}/{} clip {}/{} fx {}/{} drawn {}",
                        x.rotators.0,
                        x.rotators.1,
                        x.sliders.0,
                        x.sliders.1,
                        x.clips.0,
                        x.clips.1,
                        x.effects.0,
                        x.effects.1,
                        r.fx_drawn.0
                    )
                },
            );
            println!("    {:<26} {:<9} {:<3} {:<30} {res}", r.id, r.faction, r.source, r.summary);
            if let Some(w) = r.waiver {
                println!("        waiver: {w}");
            }
            for n in &r.notes {
                println!("        {}: {}", n.kind.name(), n.text);
            }
        }
    }
    println!(
        "  procedural motions (Phase 210): {fa_bones} bones on {} FA units, {fa_name_only} moved by name only; content: {content_name_only} bones on {} units moved by name only",
        fa_moving.len(),
        content_named.len()
    );
    // The exit list of Phase 210: per FA unit, every procedural motion and where it comes from.
    {
        for r in &fa_moving {
            for m in &r.motions {
                println!(
                    "    {:<8} {:<26} {:<7} {:<6} {}",
                    r.id,
                    m.bone,
                    m.kind,
                    m.gate,
                    m.source.as_deref().unwrap_or("NONE: moved by name only")
                );
            }
        }
    }
    for r in &content_named {
        for m in r.name_only() {
            println!(
                "    LINT {:<28} bone '{}' moves by name ({}): declare it in Display.IdleLife",
                r.id, m.bone, m.kind
            );
        }
    }
}

/// Phase 179: the T1–T3 power generators of every faction (FA's four, then the content
/// factions), for snapshots and the idle timing base.
pub const IDLE_PGENS: [(&str, [&str; 3]); 7] = [
    ("uef", ["UEB1101", "UEB1201", "UEB1301"]),
    ("aeon", ["UAB1101", "UAB1201", "UAB1301"]),
    ("cybran", ["URB1101", "URB1201", "URB1301"]),
    ("seraphim", ["XSB1101", "XSB1201", "XSB1301"]),
    ("bloom", ["BLOOM_SUN_SPIRE", "BLOOM_SUN_SPIRE_T2", "BLOOM_SUN_SPIRE_T3"]),
    ("lattice", ["LATTICE_CORE", "LATTICE_CORE_T2", "LATTICE_CORE_T3"]),
    ("rustborn", ["RUSTBORN_GENERATOR", "RUSTBORN_REACTOR_TRUCK_T2", "RUSTBORN_REACTOR_TRUCK_T3"]),
];

/// Phase 179: a sandbox on `map_name` with the content factions loaded, and a flat dry spot.
pub(crate) fn idle_sandbox(
    game_dir: &Path,
    map_name: &str,
) -> Result<(crate::skirmish::Skirmish, crate::skirmish::MapContext, crate::skirmish::Catalog, (i64, i64)), String> {
    use crate::sim::SCALE;
    use crate::skirmish::{Catalog, GameOptions, MapContext, Skirmish, VictoryCondition};
    let catalog = Catalog::load_with_mods(game_dir, &crate::faction::mods_with_content(None))?;
    let map = MapContext::load(game_dir, map_name)?;
    let w = Skirmish::on_map(catalog.clone(), &map, &[(0, 0), (1, 1)], 1)?
        .with_options(GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() });
    let s = w.armies()[0].start;
    let mut center = s;
    'ring: for ring in 2..24i64 {
        for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)] {
            let (cx, cz) = (s.0 + dx * ring * 8 * SCALE, s.1 + dz * ring * 8 * SCALE);
            let ok = (-2..=2).all(|k: i64| {
                let (fx, fz) = ((cx + k * 6 * SCALE) as f32 / SCALE as f32, cz as f32 / SCALE as f32);
                let h = crate::scene::sample_scmap_height(&map.scmap, fx, fz);
                !map.scmap.water.has_water || h > map.scmap.water.elevation + 0.8
            });
            if ok && w.site_is_free("UEB1301", cx, cz) {
                center = (cx, cz);
                break 'ring;
            }
        }
    }
    Ok((w, map, catalog, center))
}

/// Phase 179: `farust anim --idle-snapshots DIR [GAME_DIR] [--map M] [--size WxH]`: per
/// faction, its T1–T3 power generators side by side as a short frame sequence
/// (`<faction>_pgens_f<k>.png`, 0.4 s apart) after they ran a few seconds.
pub fn cmd_idle_snapshots(
    game_dir: &Path,
    map_name: &str,
    out_dir: &Path,
    width: u32,
    height: u32,
) -> Result<(), String> {
    use crate::sim::SCALE;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;
    let (_, _, catalog, _) = idle_sandbox(game_dir, map_name)?;
    let meshes = crate::play::UnitMeshCache::load(Some(game_dir), &catalog);
    let aspect = width as f32 / height.max(1) as f32;
    for (fac, ids) in IDLE_PGENS {
        let (mut w, map, _, c) = idle_sandbox(game_dir, map_name)?;
        let spacing = if fac == "uef" || fac == "aeon" || fac == "cybran" || fac == "seraphim" { 7 } else { 4 };
        for (k, id) in ids.iter().enumerate() {
            let dx = (k as i64 - 1) * spacing * SCALE;
            if w.spawn_unit(0, id, (c.0 + dx, c.1)).is_none() {
                return Err(format!("cannot spawn {id} ({fac})"));
            }
        }
        let mut session = crate::play::PlaySession::new(w, 0, true, 1);
        session.fog_of_war = false;
        let (fx, fz) = (c.0 as f32 / SCALE as f32, c.1 as f32 / SCALE as f32);
        let fy = crate::play::sample_terrain_y(&map.scmap, fx, fz);
        let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, fy, aspect);
        cam.target = [fx, fy + 1.2, fz];
        cam.distance = if spacing == 7 { 26.0 } else { 17.0 };
        cam.yaw = 0.35;
        cam.pitch = 0.38;
        for _ in 0..40 {
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.world.step();
            let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
        }
        for f in 0..3 {
            for _ in 0..4 {
                session.interp.borrow_mut().capture_before_step(&session.world);
                session.world.step();
                let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
            }
            let out = out_dir.join(format!("{fac}_pgens_f{f}.png"));
            let gpu = crate::play::render_skirmish_snapshot(
                Some(game_dir),
                &session,
                &map,
                &meshes,
                width,
                height,
                &out,
                Some(cam.clone()),
            )?;
            println!(
                "snapshot [{fac} pgens f{f}]: {} ({width}x{height}, {gpu}, tick={})",
                out.display(),
                session.world.tick()
            );
        }
    }
    Ok(())
}

/// Phase 179: `farust anim --idle-bench [GAME_DIR] [--frames N]`: a 40-structure base (each
/// faction's T1–T3 power generators plus mass extractors / fabricators / radars) rendered
/// headless; prints CPU ms per frame for the frame build + bone palette sampling. Run with
/// `FARUST_IDLE_LIFE=0` for the before number.
pub fn cmd_idle_bench(game_dir: &Path, frames: usize) -> Result<(), String> {
    use crate::sim::SCALE;
    let (mut w, map, catalog, c) = idle_sandbox(game_dir, "SCMP_001")?;
    let extra = [
        "UEB1103",
        "UAB1103",
        "URB1103",
        "XSB1103",
        "UEB3101",
        "UAB3101",
        "URB3101",
        "XSB3101",
        "UEB1104",
        "UAB1104",
        "URB1104",
        "XSB1104",
        "BLOOM_TAP_ROOT",
        "LATTICE_SIPHON",
        "RUSTBORN_TAPPER",
        "LATTICE_WELL",
        "BLOOM_MYCELIUM_SENSOR",
        "LATTICE_LISTENING_ARRAY",
        "URB1301",
    ];
    let mut ids: Vec<&str> = IDLE_PGENS.iter().flat_map(|(_, l)| l.iter().copied()).collect();
    ids.extend(extra);
    ids.truncate(40);
    let mut placed = 0;
    for (k, id) in ids.iter().enumerate() {
        let (gx, gz) = ((k % 8) as i64 - 4, (k / 8) as i64 - 2);
        if w.spawn_unit(0, id, (c.0 + gx * 7 * SCALE, c.1 + gz * 7 * SCALE)).is_some() {
            placed += 1;
        }
    }
    let t0 = std::time::Instant::now();
    let meshes = crate::play::UnitMeshCache::load(Some(game_dir), &catalog);
    let load_ms = t0.elapsed().as_secs_f64() * 1e3;
    let mut session = crate::play::PlaySession::new(w, 0, true, 1);
    session.fog_of_war = false;
    let (fx, fz) = (c.0 as f32 / SCALE as f32, c.1 as f32 / SCALE as f32);
    let fy = crate::play::sample_terrain_y(&map.scmap, fx, fz);
    let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, fy, 16.0 / 9.0);
    cam.target = [fx, fy, fz];
    cam.distance = 70.0;
    cam.pitch = 0.6;
    let mut times = Vec::with_capacity(frames);
    let mut pose_jobs = 0usize;
    for f in 0..frames + 30 {
        if f % 6 == 0 {
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.world.step();
        }
        let t = std::time::Instant::now();
        let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &meshes, &cam);
        let pal = meshes.living.palette_snapshot();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        if f >= 30 {
            times.push(ms);
            pose_jobs = pal.len();
        }
    }
    times.sort_by(f64::total_cmp);
    let p = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
    let mean = times.iter().sum::<f64>() / times.len().max(1) as f64;
    println!(
        "idle bench: {placed} structures, idle life {}, {frames} frames: mean {mean:.3} ms, p50 {:.3}, p95 {:.3}, p99 {:.3} (frame build + palette, {pose_jobs} bone matrices; asset load {load_ms:.0} ms)",
        if crate::structure_idle::enabled() { "on" } else { "off" },
        p(0.5),
        p(0.95),
        p(0.99)
    );
    Ok(())
}

/// Renders the Phase 61 offscreen showcase snapshot set (`construction.png`, `firing.png`,
/// `banking.png`) on `map_name` using the existing GPU skirmish snapshot renderer.
pub fn cmd_anim_snapshots(
    game_dir: &Path,
    map_name: &str,
    out_dir: &Path,
    width: u32,
    height: u32,
) -> Result<(), String> {
    use crate::sim::{SCALE, TICK_HZ};
    use crate::skirmish::{Catalog, Command, GameOptions, MapContext, Skirmish, VictoryCondition};
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;

    let mut base_cat = Catalog::load(game_dir)?;
    if let Some(t) = base_cat.types.get_mut("UEL0001") {
        t.storage_mass = 5_000_000 * SCALE;
        t.storage_energy = 50_000_000 * SCALE;
        t.mass_per_tick = 10_000 * SCALE / TICK_HZ as i64;
        t.energy_per_tick = 100_000 * SCALE / TICK_HZ as i64;
    }
    let map = MapContext::load(game_dir, map_name)?;
    let meshes = crate::play::UnitMeshCache::load(Some(game_dir), &base_cat);
    let aspect = width as f32 / height.max(1) as f32;
    let scale_f = SCALE as f32;

    let make_sandbox = || -> Result<(Skirmish, (i64, i64)), String> {
        let w = Skirmish::on_map(base_cat.clone(), &map, &[(0, 0), (1, 1)], 1)?
            .with_options(GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() });
        let s = w.armies()[0].start;
        // Find a flat, open dry patch near Army 0's start.
        let mut center = s;
        for ring in 0..16i64 {
            let mut found = None;
            for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)] {
                let cx = s.0 + dx * ring * 6 * SCALE;
                let cz = s.1 + dz * ring * 6 * SCALE;
                let fx = cx as f32 / scale_f;
                let fz = cz as f32 / scale_f;
                let h = crate::scene::sample_scmap_height(&map.scmap, fx, fz);
                if (!map.scmap.water.has_water || h > map.scmap.water.elevation + 0.8)
                    && w.site_is_free("UEB0101", cx, cz)
                {
                    found = Some((cx, cz));
                    break;
                }
            }
            if let Some(p) = found {
                center = p;
                break;
            }
        }
        Ok((w, center))
    };

    // 1. Construction snapshot: ACU + engineers raising T1 structures with build beams + active factory.
    {
        let (mut w, c) = make_sandbox()?;
        let acu = w.commander_of(0).map(|u| u.id);
        let acu_pos = w.commander_of(0).map(|u| (u.pos.x, u.pos.y)).unwrap_or(c);
        // Place construction cluster right next to the ACU so build beams start immediately!
        let site_fac = (acu_pos.0 + 7 * SCALE, acu_pos.1 + SCALE);
        let site_pgen = (acu_pos.0 - 6 * SCALE, acu_pos.1 + 5 * SCALE);
        let e1 = w.spawn_unit(0, "UEL0105", (site_pgen.0 + 3 * SCALE, site_pgen.1 + 3 * SCALE));
        let e2 = w.spawn_unit(0, "UEL0105", (acu_pos.0 + 3 * SCALE, acu_pos.1 + 5 * SCALE));
        let e3 = w.spawn_unit(0, "UEL0105", (acu_pos.0 - 5 * SCALE, acu_pos.1 - 3 * SCALE));
        let fac = w.spawn_unit(0, "UEB0101", (acu_pos.0 - 9 * SCALE, acu_pos.1 - 6 * SCALE));
        if let Some(id) = acu {
            w.issue(
                0,
                Command::Build { builder: id, unit_type: "UEB0102".into(), x: site_fac.0, y: site_fac.1, queue: false },
            );
        }
        if let Some(id) = e1 {
            w.issue(
                0,
                Command::Build {
                    builder: id,
                    unit_type: "UEB1101".into(),
                    x: site_pgen.0,
                    y: site_pgen.1,
                    queue: false,
                },
            );
        }
        if let (Some(id), Some(aid)) = (e2, acu) {
            w.issue(0, Command::Assist { units: vec![id], target: aid, queue: false });
        }
        if let (Some(id), Some(fid)) = (e3, fac) {
            w.issue(0, Command::Assist { units: vec![id], target: fid, queue: false });
        }
        if let Some(fid) = fac {
            w.issue(0, Command::Produce { factory: fid, unit_type: "UEL0201".into(), count: 3 });
        }
        let mut session = crate::play::PlaySession::new(w, 0, true, 1);
        session.fog_of_war = false;
        let fx = acu_pos.0 as f32 / scale_f;
        let fz = acu_pos.1 as f32 / scale_f;
        let fy = crate::play::sample_terrain_y(&map.scmap, fx, fz);
        let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, fy, aspect);
        cam.target = [fx, fy + 1.5, fz];
        cam.distance = 27.0;
        cam.yaw = 0.55;
        cam.pitch = 0.42;
        let m_fresh = meshes.clone();
        for _ in 0..90 {
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.world.step();
            let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &m_fresh, &cam);
            let active_builds = session
                .world
                .units()
                .filter_map(|u| u.build.as_ref().map(|b| b.progress_permille()))
                .filter(|p| (250..=800).contains(p))
                .count();
            if session.world.tick() >= 25 && active_builds >= 2 {
                break;
            }
        }
        let out = out_dir.join("construction.png");
        let gpu = crate::play::render_skirmish_snapshot(
            Some(game_dir),
            &session,
            &map,
            &m_fresh,
            width,
            height,
            &out,
            Some(cam),
        )?;
        println!("snapshot [construction]: {} ({width}x{height}, {gpu}, tick={})", out.display(), session.world.tick());
    }

    // 2. Firing snapshot: tanks, Ravager (AnimationFire) & unpacked artillery firing with muzzle flashes, recoil & beams.
    {
        let (mut w, c) = make_sandbox()?;
        let mut uef_units = Vec::new();
        for (tid, dx, dz) in
            [("UEL0202", -8, -4), ("UEL0202", -8, 0), ("UEL0201", -7, 4), ("XEB2306", -10, -1), ("UEL0304", -12, 3)]
        {
            if let Some(id) = w.spawn_unit(0, tid, (c.0 + dx * SCALE, c.1 + dz * SCALE)) {
                uef_units.push(id);
            }
        }
        let mut cyb_units = Vec::new();
        for (tid, dx, dz) in
            [("URL0202", 7, -3), ("URL0202", 7, 1), ("URL0303", 8, 4), ("URL0107", 6, -5), ("URL0202", 9, -1)]
        {
            if let Some(id) = w.spawn_unit(1, tid, (c.0 + dx * SCALE, c.1 + dz * SCALE)) {
                cyb_units.push(id);
            }
        }
        if let Some(&tgt) = cyb_units.first() {
            w.issue(0, Command::Attack { units: uef_units.clone(), target: tgt, queue: false });
        }
        if let Some(&tgt) = uef_units.first() {
            w.issue(1, Command::Attack { units: cyb_units.clone(), target: tgt, queue: false });
        }
        let mut session = crate::play::PlaySession::new(w, 0, true, 1);
        session.fog_of_war = false;
        let fx = c.0 as f32 / scale_f;
        let fz = c.1 as f32 / scale_f;
        let fy = crate::play::sample_terrain_y(&map.scmap, fx, fz);
        let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, fy, aspect);
        cam.target = [fx - 1.0, fy + 1.2, fz];
        cam.distance = 28.0;
        cam.yaw = 0.42;
        cam.pitch = 0.36;
        let m_fresh = meshes.clone();
        for _ in 0..90 {
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.world.step();
            let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &m_fresh, &cam);
            let now_t = session.world.tick();
            let firing_now = session
                .world
                .units()
                .filter(|u| u.last_shot.is_some_and(|(_, st)| now_t.saturating_sub(st) <= 1))
                .count();
            if now_t >= 20 && firing_now >= 3 {
                break;
            }
        }
        let out = out_dir.join("firing.png");
        let gpu = crate::play::render_skirmish_snapshot(
            Some(game_dir),
            &session,
            &map,
            &m_fresh,
            width,
            height,
            &out,
            Some(cam),
        )?;
        println!("snapshot [firing]: {} ({width}x{height}, {gpu}, tick={})", out.display(), session.world.tick());
    }

    // 3. Banking snapshot: turning fighter/bomber squadron + slung transport cargo + air staging platform.
    {
        let (mut w, c) = make_sandbox()?;
        let mut air = Vec::new();
        for (tid, dx, dz) in [
            ("UEA0102", -6, -3),
            ("UEA0102", -4, 0),
            ("UEA0102", -6, 3),
            ("UEA0103", -8, -1),
            ("UEA0303", -8, 2),
            ("UEA0203", -3, 3),
        ] {
            if let Some(id) = w.spawn_unit(0, tid, (c.0 + dx * SCALE, c.1 + dz * SCALE)) {
                air.push(id);
            }
        }
        let tr = w.spawn_unit(0, "UEA0104", (c.0 - 2 * SCALE, c.1 - 4 * SCALE));
        let p1 = w.spawn_unit(0, "UEL0201", (c.0 - 2 * SCALE, c.1 - 4 * SCALE));
        let p2 = w.spawn_unit(0, "UEL0201", (c.0 - SCALE, c.1 - 4 * SCALE));
        let _pad = w.spawn_unit(0, "UEB5202", (c.0 + 6 * SCALE, c.1 + 5 * SCALE));
        if let Some(tid) = tr {
            let passengers: Vec<u32> = [p1, p2].into_iter().flatten().collect();
            if !passengers.is_empty() {
                w.issue(0, Command::Load { units: passengers, transport: tid, queue: false });
            }
        }
        // First fly +X so contrails and headings establish, then whip sharply perpendicular for peak bank.
        w.issue(0, Command::Move { units: air.clone(), x: c.0 + 30 * SCALE, y: c.1, queue: false });
        let mut session = crate::play::PlaySession::new(w, 0, true, 1);
        session.fog_of_war = false;
        let fx = c.0 as f32 / scale_f;
        let fz = c.1 as f32 / scale_f;
        let fy = crate::play::sample_terrain_y(&map.scmap, fx, fz);
        let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, fy, aspect);
        cam.target = [fx - 3.0, fy + 10.0, fz];
        cam.distance = 20.0;
        cam.yaw = 0.75;
        cam.pitch = 0.24;
        let m_fresh = meshes.clone();
        for step in 0..40 {
            if step == 8
                && let Some(tid) = tr
            {
                // Transport flies right alongside the squadron with slung cargo!
                session.world.issue(
                    0,
                    Command::Move { units: vec![tid], x: c.0 + 20 * SCALE, y: c.1 - 2 * SCALE, queue: false },
                );
            }
            if step == 18 {
                // Sharp 110-degree bank turn mid-flight!
                session.world.issue(
                    0,
                    Command::Move { units: air.clone(), x: c.0 - 15 * SCALE, y: c.1 - 35 * SCALE, queue: false },
                );
                if let Some(tid) = tr {
                    session.world.issue(
                        0,
                        Command::Move { units: vec![tid], x: c.0 - 15 * SCALE, y: c.1 - 35 * SCALE, queue: false },
                    );
                }
            }
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.world.step();
            let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &m_fresh, &cam);
            if step == 23 {
                let mut sum = [0.0f32; 3];
                let mut n = 0.0f32;
                let interp = session.interp.borrow();
                for &aid in &air {
                    if let Some(u) = session.world.unit(aid) {
                        let uvis = interp.unit_visual(u);
                        let (ux, uz) = (uvis.xz[0], uvis.xz[1]);
                        let (lift, _, _) =
                            m_fresh.living.unit_render_pose_override(u, uvis, m_fresh.living.frame_time());
                        sum[0] += ux;
                        sum[1] += crate::play::sample_terrain_y(&map.scmap, ux, uz) + lift;
                        sum[2] += uz;
                        n += 1.0;
                    }
                }
                drop(interp);
                if n > 0.0 {
                    cam.target = [sum[0] / n, sum[1] / n, sum[2] / n];
                }
                break;
            }
        }
        let out = out_dir.join("banking.png");
        let gpu = crate::play::render_skirmish_snapshot(
            Some(game_dir),
            &session,
            &map,
            &m_fresh,
            width,
            height,
            &out,
            Some(cam),
        )?;
        println!("snapshot [banking]: {} ({width}x{height}, {gpu}, tick={})", out.display(), session.world.tick());
    }

    // 4. Phase 194 naval snapshot: UEF battleship + submarine against a Cybran battleship in
    // open water (per-weapon turret aim, wakes, a submerged boat). Evidence only; the PNG
    // holds FA units, so it stays out of git.
    if map.scmap.water.has_water {
        let (mut w, _) = make_sandbox()?;
        // Deepest water spot on a coarse grid.
        let mut spot: Option<(i64, i64)> = None;
        let mut best = f32::MAX;
        for gz in (20..map.scmap.map_height as i64 - 20).step_by(16) {
            for gx in (20..map.scmap.map_width as i64 - 20).step_by(16) {
                let h = crate::scene::sample_scmap_height(&map.scmap, gx as f32, gz as f32);
                if h < map.scmap.water.elevation - 2.5 && h < best {
                    best = h;
                    spot = Some((gx * SCALE, gz * SCALE));
                }
            }
        }
        if let Some(c) = spot {
            let mut uef = Vec::new();
            for (tid, dx, dz) in [("UES0302", -14, 0), ("UES0203", -10, 6), ("UES0201", -8, -6)] {
                if let Some(id) = w.spawn_unit(0, tid, (c.0 + dx * SCALE, c.1 + dz * SCALE)) {
                    uef.push(id);
                }
            }
            let mut cyb = Vec::new();
            for (tid, dx, dz) in [("URS0302", 14, 2), ("URS0201", 10, -5)] {
                if let Some(id) = w.spawn_unit(1, tid, (c.0 + dx * SCALE, c.1 + dz * SCALE)) {
                    cyb.push(id);
                }
            }
            if let (Some(&a), Some(&b)) = (uef.first(), cyb.first()) {
                w.issue(0, Command::Attack { units: uef.clone(), target: b, queue: false });
                w.issue(1, Command::Attack { units: cyb.clone(), target: a, queue: false });
                let mut session = crate::play::PlaySession::new(w, 0, true, 1);
                session.fog_of_war = false;
                let fx = c.0 as f32 / scale_f;
                let fz = c.1 as f32 / scale_f;
                let fy = crate::play::sample_terrain_y(&map.scmap, fx, fz);
                let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, fy, aspect);
                cam.target = [fx, fy + 1.0, fz];
                cam.distance = 42.0;
                cam.yaw = 0.6;
                cam.pitch = 0.34;
                let m_fresh = meshes.clone();
                for _ in 0..120 {
                    session.interp.borrow_mut().capture_before_step(&session.world);
                    session.world.step();
                    let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &m_fresh, &cam);
                    let now_t = session.world.tick();
                    let firing = session
                        .world
                        .units()
                        .filter(|u| u.last_shot.is_some_and(|(_, st)| now_t.saturating_sub(st) <= 1))
                        .count();
                    if now_t >= 30 && firing >= 2 {
                        break;
                    }
                }
                let out = out_dir.join("naval.png");
                let gpu = crate::play::render_skirmish_snapshot(
                    Some(game_dir),
                    &session,
                    &map,
                    &m_fresh,
                    width,
                    height,
                    &out,
                    Some(cam),
                )?;
                println!(
                    "snapshot [naval]: {} ({width}x{height}, {gpu}, tick={})",
                    out.display(),
                    session.world.tick()
                );
            } else {
                println!("snapshot [naval]: skipped (no deep-water spawn)");
            }
        } else {
            println!("snapshot [naval]: skipped (no deep water on {})", map_name);
        }
    }

    // 5. Phase 209 seabed snapshot: seabed walkers (`RULEUMT_Amphibious`: Monkeylord, UEF ACU,
    // Wagner) and a floating engineer (`RULEUMT_AmphibiousFloating`) walk from a shore into
    // deep water. `seabed_shore.png` is taken while the ACU walks down the slope,
    // `seabed_deep.png` once the Monkeylord is in deep water. Evidence only (FA units).
    if map.scmap.water.has_water {
        let wl = map.scmap.water.elevation;
        let h_at = |x: f32, z: f32| crate::scene::sample_scmap_height(&map.scmap, x, z);
        let (mw, mh) = (map.scmap.map_width, map.scmap.map_height);
        // Deep spot (at least 6 m of water) with the nearest shore (dry land) within 90 m.
        let mut best: Option<(f32, [f32; 2], [f32; 2])> = None;
        for gz in (24..map.scmap.map_height as i64 - 24).step_by(12) {
            for gx in (24..map.scmap.map_width as i64 - 24).step_by(12) {
                let (fx, fz) = (gx as f32, gz as f32);
                if h_at(fx, fz) > wl - 6.0 {
                    continue;
                }
                for k in 0..16 {
                    let a = k as f32 * std::f32::consts::TAU / 16.0;
                    let (dx, dz) = (a.cos(), a.sin());
                    let shore = (1..90).map(|s| s as f32).find(|&s| h_at(fx + dx * s, fz + dz * s) > wl + 0.8);
                    // A walkable shore: no step over 0.35 m per metre from the deep spot to 6 m
                    // inland (cliffs stop the walkers at the waterline).
                    let gentle = |s: f32| {
                        (0..(s as i32 + 6)).all(|i| {
                            let i = i as f32;
                            (h_at(fx + dx * (i + 1.0), fz + dz * (i + 1.0)) - h_at(fx + dx * i, fz + dz * i)).abs()
                                < 0.35
                        })
                    };
                    if let Some(s) = shore.filter(|&s| s >= 12.0 && gentle(s)) {
                        let land = [fx + dx * (s + 6.0), fz + dz * (s + 6.0)];
                        let inside = land[0] > 8.0 && land[1] > 8.0 && land[0] < mw - 8.0 && land[1] < mh - 8.0;
                        if inside && h_at(land[0], land[1]) > wl + 0.5 && best.is_none_or(|b| s < b.0) {
                            best = Some((s, [fx, fz], land));
                        }
                    }
                }
            }
        }
        if let Some((_, deep, land)) = best {
            let (mut w, _) = make_sandbox()?;
            let dir = {
                let d = [deep[0] - land[0], deep[1] - land[1]];
                let n = d[0].hypot(d[1]).max(1e-3);
                [d[0] / n, d[1] / n]
            };
            let side = [-dir[1], dir[0]];
            let at = |back: f32, lat: f32| {
                let p = [land[0] - dir[0] * back + side[0] * lat, land[1] - dir[1] * back + side[1] * lat];
                ((p[0] * scale_f) as i64, (p[1] * scale_f) as i64)
            };
            let mut ids = Vec::new();
            for (tid, back, lat) in
                [("URL0402", 4.0, -9.0), ("UEL0001", 0.0, 0.0), ("URL0203", 0.0, 5.0), ("URL0105", 0.0, 9.0)]
            {
                if let Some(id) = w.spawn_unit(0, tid, at(back, lat)) {
                    ids.push((tid, id));
                }
            }
            for &(_, id) in &ids {
                let goal = ((deep[0] * scale_f) as i64, (deep[1] * scale_f) as i64);
                w.issue(0, Command::Move { units: vec![id], x: goal.0, y: goal.1, queue: false });
            }
            let mut session = crate::play::PlaySession::new(w, 0, true, 1);
            session.fog_of_war = false;
            let m_fresh = meshes.clone();
            let depth_of = |s: &crate::play::PlaySession, tid: &str| {
                ids.iter().find(|(t, _)| *t == tid).and_then(|&(_, id)| s.world.unit(id)).map(|u| {
                    let (x, z) = (u.pos.x as f32 / scale_f, u.pos.y as f32 / scale_f);
                    (wl - h_at(x, z), [x, z])
                })
            };
            let mut shots = 0;
            for _ in 0..1200 {
                session.interp.borrow_mut().capture_before_step(&session.world);
                session.world.step();
                let acu = depth_of(&session, "UEL0001");
                let ml = depth_of(&session, "URL0402");
                let (name, focus) = match (shots, acu, ml) {
                    (0, Some((d, p)), _) if d > 1.2 => ("seabed_shore", p),
                    (1, _, Some((d, p))) if d > 4.0 => ("seabed_deep", p),
                    _ => {
                        let cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, wl, aspect);
                        let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &m_fresh, &cam);
                        continue;
                    }
                };
                let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, wl, aspect);
                cam.target = [focus[0], wl, focus[1]];
                cam.distance = 46.0;
                cam.yaw = dir[0].atan2(dir[1]) + 1.2;
                cam.pitch = 0.42;
                let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &m_fresh, &cam);
                let out = out_dir.join(format!("{name}.png"));
                let gpu = crate::play::render_skirmish_snapshot(
                    Some(game_dir),
                    &session,
                    &map,
                    &m_fresh,
                    width,
                    height,
                    &out,
                    Some(cam),
                )?;
                println!(
                    "snapshot [{name}]: {} ({width}x{height}, {gpu}, tick={})",
                    out.display(),
                    session.world.tick()
                );
                for &(tid, id) in &ids {
                    if let Some(u) = session.world.unit(id) {
                        let (x, z) = (u.pos.x as f32 / scale_f, u.pos.y as f32 / scale_f);
                        let (lift, _, _) = m_fresh.living.unit_render_pose_override(
                            u,
                            session.interp.borrow().unit_visual(u),
                            m_fresh.living.frame_time(),
                        );
                        let drawn = crate::play::sample_terrain_y(&map.scmap, x, z) + lift;
                        println!(
                            "  {tid}: water depth {:.2} m, bed y {:.2}, surface y {:.2}, drawn origin y {:.2}",
                            wl - h_at(x, z),
                            crate::scene::sample_terrain_mesh_height(&map.scmap, x, z),
                            wl,
                            drawn
                        );
                    }
                }
                shots += 1;
                if shots == 2 {
                    break;
                }
            }
            if shots < 2 {
                println!("snapshot [seabed]: only {shots} of 2 shots (walkers did not reach the depths)");
            }
            // `seabed_acu.png`: the submerged ACU close up, selected and damaged (selection ring,
            // health bar, strategic icon), building a sonar from the bed (build beams).
            if let Some(&(_, acu)) = ids.iter().find(|(t, _)| *t == "UEL0001") {
                session.world.set_unit_hp_pct(acu, 60);
                session.selected = vec![acu];
                // A sonar (a water structure) a few metres deeper than the ACU: built from the bed.
                let p = session.world.unit(acu).map(|u| (u.pos.x, u.pos.y)).unwrap_or_default();
                let site = session.world.snap_build_pos(
                    "UEB3102",
                    p.0 + (dir[0] * 7.0 * scale_f) as i64,
                    p.1 + (dir[1] * 7.0 * scale_f) as i64,
                );
                session.world.issue(
                    0,
                    Command::Build { builder: acu, unit_type: "UEB3102".into(), x: site.0, y: site.1, queue: false },
                );
                let mut taken = false;
                for _ in 0..600 {
                    session.interp.borrow_mut().capture_before_step(&session.world);
                    session.world.step();
                    let Some((d, p)) = depth_of(&session, "UEL0001") else { break };
                    let building = session.world.unit(acu).is_some_and(|u| u.build.is_some());
                    let mut cam = OrbitCamera::for_map(map.scmap.map_width, map.scmap.map_height, wl, aspect);
                    cam.target = [p[0], wl - 1.0, p[1]];
                    cam.distance = 24.0;
                    cam.yaw = dir[0].atan2(dir[1]) + 1.5;
                    cam.pitch = 0.5;
                    let _ = crate::play::build_skirmish_render_frame(&session, &map.scmap, &m_fresh, &cam);
                    if !(building && d > 0.8 && session.world.tick().is_multiple_of(5)) {
                        continue;
                    }
                    let out = out_dir.join("seabed_acu.png");
                    let gpu = crate::play::render_skirmish_snapshot(
                        Some(game_dir),
                        &session,
                        &map,
                        &m_fresh,
                        width,
                        height,
                        &out,
                        Some(cam),
                    )?;
                    println!(
                        "snapshot [seabed_acu]: {} ({width}x{height}, {gpu}, tick={}, ACU in {d:.2} m of water)",
                        out.display(),
                        session.world.tick()
                    );
                    taken = true;
                    break;
                }
                if !taken {
                    println!("snapshot [seabed_acu]: skipped (the ACU did not build from under water)");
                }
            }
        } else {
            println!("snapshot [seabed]: skipped (no deep water near a shore on {map_name})");
        }
    }

    Ok(())
}

/// Phase 207: the faction look of the anti-nuke that most likely shot down `army`'s missile at
/// `at` (the nearest enemy strategic-defence structure; the sim's intercept event names none).
fn nearest_anti_nuke_look(
    world: &crate::skirmish::Skirmish,
    army: crate::skirmish::ArmyId,
    at: [f32; 3],
) -> crate::nuke_fx::NukeLook {
    let s = crate::sim::SCALE as f32;
    world
        .units()
        .filter(|u| u.role == crate::skirmish::Role::MissileDefense && !world.are_allies(army, u.army))
        .min_by(|a, b| {
            let d = |u: &crate::skirmish::Unit| (u.pos.x as f32 / s - at[0]).hypot(u.pos.y as f32 / s - at[2]);
            d(a).total_cmp(&d(b))
        })
        .map_or(crate::nuke_fx::NukeLook::Uef, |u| crate::nuke_fx::NukeLook::of_army(world, u.army))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;

    /// Phase 259: a bomb leaves level with the bomber, keeps its ground speed and falls on a
    /// parabola onto the landing point, nose turning down.
    #[test]
    fn phase259_bomb_falls_on_a_parabola_from_the_bomber() {
        let (p0, d0) = bomb_fall_pose([0.0, 0.0], [27.0, 0.0], 10.0, 10.0, 18.0, 0.0);
        assert!((p0[1] - 28.0).abs() < 1e-4 && p0[0].abs() < 1e-4, "starts at the bomber: {p0:?}");
        assert!(d0[1].abs() < 1e-4 && d0[0] > 0.99, "leaves level: {d0:?}");
        let (ph, dh) = bomb_fall_pose([0.0, 0.0], [27.0, 0.0], 10.0, 10.0, 18.0, 0.5);
        assert!((ph[0] - 13.5).abs() < 1e-4, "keeps its ground speed");
        assert!((ph[1] - 23.5).abs() < 1e-4, "a quarter of the fall at half time: {ph:?}");
        assert!(dh[1] < 0.0);
        let (p1, d1) = bomb_fall_pose([0.0, 0.0], [27.0, 0.0], 10.0, 10.0, 18.0, 1.0);
        assert!((p1[0] - 27.0).abs() < 1e-4 && (p1[1] - 10.0).abs() < 1e-4, "lands: {p1:?}");
        assert!(d1[1] < -0.7, "steeply down at impact: {d1:?}");
        // Lands on lower ground: falls the extra height.
        let (pl, _) = bomb_fall_pose([0.0, 0.0], [27.0, 0.0], 10.0, 6.0, 18.0, 1.0);
        assert!((pl[1] - 6.0).abs() < 1e-4);
    }

    /// A flak shell climbs on a straight line from the muzzle to the aircraft's height.
    #[test]
    fn flak_shell_climbs_from_the_muzzle_to_the_aircraft() {
        let sp = [0.0, 3.0, 0.0];
        let tp = [30.0, 21.0, 0.0];
        let (p0, d, _, tot) = flak_shell_pose(sp, [0.0, 0.0], tp, [0.0, 0.0], 0.0);
        assert!(dist3(p0, sp) < 1e-4, "leaves the muzzle: {p0:?}");
        assert!(d[1] > 0.4 && d[0] > 0.8, "points up at the aircraft: {d:?}");
        assert!((tot - dist3(sp, tp)).abs() < 1e-3);
        let (ph, ..) = flak_shell_pose(sp, [0.0, 0.0], tp, [15.0, 0.0], 0.5);
        assert!((ph[1] - 12.0).abs() < 1e-3 && (ph[0] - 15.0).abs() < 1e-3, "half way up: {ph:?}");
        let (p1, ..) = flak_shell_pose(sp, [0.0, 0.0], tp, [30.0, 0.0], 1.0);
        assert!(dist3(p1, tp) < 1e-3, "bursts at the aircraft, not on the ground: {p1:?}");
        // Straight up (aircraft overhead): the height follows the flight fraction.
        let (pv, ..) = flak_shell_pose(sp, [0.0, 0.0], [0.0, 21.0, 0.0], [0.0, 0.0], 0.5);
        assert!((pv[1] - 12.0).abs() < 1e-3);
    }

    /// Phase 209: a unit that died on the seabed (or a submerged sub) sinks from where it was
    /// drawn; a ship that died on the surface still sinks from the surface.
    #[test]
    fn phase209_deep_water_wreck_sinks_from_where_the_unit_was_drawn() {
        let mut sm = crate::pick_tests::flat_scmap();
        sm.heightmap.iter_mut().for_each(|h| *h = 400); // 4 m bed under 10 m water
        let w = crate::skirmish::Wreck {
            id: 3,
            type_id: "RT".into(),
            pos: crate::sim::Vec2 { x: 100 * SCALE, y: 100 * SCALE },
            mass_left: 1,
        };
        let pose = |world_y: f32, age: f32| {
            let mut dead = U32Map::default();
            dead.insert(3, DeadPose { yaw: 0.0, pitch: 0.0, roll: 0.0, world_y, was_air: false, impacted: false });
            let mut seen = U32Map::default();
            seen.insert(3, (0.0, 0));
            let v = WreckView { time: age, dying: Vec::new(), wrecks_seen: &seen, dead_poses: &dead };
            v.pose(&w, &sm).unwrap().dy
        };
        // On the bed (drawn origin y 4): stays on the bed from the first frame.
        assert!((pose(4.0, 0.0) + 6.0).abs() < 1e-4);
        assert!((pose(4.0, 30.0) + 6.0).abs() < 1e-4);
        // On the surface: starts at the surface, ends on the bed (unchanged behaviour).
        assert!(pose(10.0, 0.0).abs() < 1e-4);
        assert!((pose(10.0, 30.0) + 6.0).abs() < 1e-4);
        // Half way down (a submerged sub): starts there.
        assert!((pose(8.0, 0.0) + 2.0).abs() < 1e-4);
    }

    /// Phase 211: every FA slider and storage manip travels as far in the drawn scene as in
    /// FA. Sliders (`CreateSlider` goals) are raw mesh units in the bone's frame, so FA moves
    /// them `goal × UniformScale` metres; storage manips (`CreateStorageManip`) are metres in
    /// the bone's frame. Measured from the skinning palette of the real rig.
    #[test]
    fn fa_slider_and_storage_travel_matches_fa_metres() {
        let game_dir = crate::scd::default_game_dir();
        let units_scd = crate::scd::gamedata_dir(&game_dir).join("units.scd");
        if !crate::structure_idle::enabled() || !units_scd.is_file() {
            return;
        }
        let catalog = crate::skirmish::Catalog::load(&game_dir).unwrap();
        let idle = FaIdle::load(&game_dir, &catalog);
        let mut rows = 0;
        for (id, life) in idle.lives.iter().filter(|(_, l)| !l.sliders.is_empty() || !l.storage.is_empty()) {
            let Some(utype) = catalog.types.get(id) else { continue };
            let l = id.to_ascii_lowercase();
            let read = |suf: &str| crate::scd::read_scd_file_ci(&units_scd, &format!("units/{l}/{l}{suf}")).unwrap().1;
            let scm = ScmMesh::parse(&read("_lod0.scm")).unwrap();
            let bp = crate::blueprint::parse_blueprint(&String::from_utf8_lossy(&read("_unit.bp"))).unwrap();
            let s = crate::scene::bp_uniform_scale(&bp).unwrap();
            let b = scm.bounds.unwrap();
            let span_raw = raw_mesh_span(b.min, b.max);
            let target = unit_mesh_span(utype, span_raw, Some(s));
            let (off, sc) = normalization_for_bounds(b.min, b.max, target);
            let mut rig = crate::sca::UnitRig::new(scm.bones.clone(), off, sc);
            rig.set_idle_bones(life, span_raw / target);
            let all = rig.controls.idle_bones.clone();
            let pose = rig.bind_pose();
            for ib in all {
                use crate::sca::IdleMotion as M;
                let (kind, fa_m, clock) = match ib.motion {
                    M::Hold { goal, .. } => ("slider", goal.iter().map(|v| v * v).sum::<f32>().sqrt() * s, 0.0),
                    M::PingPong { goal, speed } => {
                        let len = goal.iter().map(|v| v * v).sum::<f32>().sqrt();
                        ("ping-pong slider", len * s, len / speed.max(1e-6))
                    }
                    M::Storage { empty, full, .. } => {
                        // Back to metres: the rig holds them in raw mesh units.
                        let d = [0, 1, 2].map(|k| (full[k] - empty[k]) * target / span_raw);
                        ("storage", d.iter().map(|v| v * v).sum::<f32>().sqrt(), 0.0)
                    }
                    _ => continue,
                };
                rig.controls.idle_bones = vec![ib];
                let at = |pp: crate::sca::ProceduralPose| rig.palette_from_pose_ex(&pose, pp)[ib.bone][3];
                let rest = at(crate::sca::ProceduralPose { storage: Some([0.0, 0.0]), ..Default::default() });
                let far = at(crate::sca::ProceduralPose {
                    storage: Some([1.0, 1.0]),
                    idle_open: [1e4; crate::sca::IDLE_GATES],
                    idle_clock: [clock; crate::sca::IDLE_GATES],
                    ..Default::default()
                });
                let d = [0, 1, 2].map(|k| far[k] - rest[k]);
                let drawn = d.iter().map(|v| v * v).sum::<f32>().sqrt();
                let name = &scm.bones[ib.bone].name;
                eprintln!("{id} {name} {kind}: FA {fa_m:.3} m, drawn {drawn:.3} m (up {:+.3})", d[1]);
                assert!((drawn - fa_m).abs() <= 0.1 * fa_m.max(1e-3), "{id} {name}: FA {fa_m} drawn {drawn}");
                // Read in the bone's own frame, every FA store rises straight up as it fills
                // (in the mesh frame most of them would slide sideways).
                assert!(kind != "storage" || d[1] >= 0.99 * drawn, "{id} {name}: {d:?}");
                rows += 1;
            }
        }
        assert!(rows >= 13, "{rows} slider / storage bones");
    }

    /// Phase 210: the idle emitters of every FA unit (mobile ones and shield generators
    /// included) still find a sprite layer in the VFX sprite array (two 256-layer pages).
    #[test]
    fn fa_idle_emitters_all_get_a_sprite_layer() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::structure_idle::enabled() || !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return;
        }
        let catalog = crate::skirmish::Catalog::load(&game_dir).unwrap();
        let idle = FaIdle::load(&game_dir, &catalog);
        let paths = idle.emitter_paths(&catalog);
        let ids: Vec<String> = catalog.types.keys().cloned().collect();
        let lib = crate::effects::load_effect_library_with(&game_dir, &ids, &paths);
        let layers = lib.texture_array.as_ref().map_or(0, |t| t.layers.len());
        let untextured: Vec<&String> =
            paths.iter().filter(|p| lib.idle_emitter(p).is_some_and(|e| !e.has_texture)).collect();
        eprintln!("idle emitters {} compiled {} layers {layers}", paths.len(), lib.idle.len());
        assert!(untextured.is_empty(), "{untextured:?}");
        assert!(layers <= crate::effects::MAX_VFX_TEX_LAYERS);
    }

    /// Phase 193: artillery barrels elevate to FA's ballistic launch angle.
    #[test]
    fn artillery_barrel_pitch_is_the_fa_launch_angle() {
        let lobo = crate::skirmish::ArtySpec {
            high_arc: true,
            velocity: 14_000,
            reduce_dist: 28_000,
            randomness_milli: 500,
            fragments: 0,
            fragment_center: false,
            fragment_ring: 0,
        };
        let deg = |p: f32| p.to_degrees();
        // 28 m: tan θ = (v² + sqrt(v⁴ - g² d²)) / (g d) = 2.449 → 67.8° (old lob: 45°).
        assert!((deg(fa_launch_pitch(&lobo, 28.0, 0.0)) - 67.8).abs() < 0.2);
        // Below MuzzleVelocityReduceDistance the angle of 28 m is kept.
        assert!((deg(fa_launch_pitch(&lobo, 10.0, 0.0)) - 67.8).abs() < 0.2);
        let t3 = crate::skirmish::ArtySpec { velocity: 22_000, reduce_dist: 85_000, ..lobo };
        assert!((deg(fa_launch_pitch(&t3, 86.0, 0.0)) - 59.7).abs() < 0.3);
        // Out of reach: 45°.
        assert!((deg(fa_launch_pitch(&t3, 200.0, 0.0)) - 45.0).abs() < 0.01);
        let low = crate::skirmish::ArtySpec { high_arc: false, ..t3 };
        assert!(deg(fa_launch_pitch(&low, 86.0, 0.0)) < 31.0);
    }

    fn make_unit(id: u32, wx: f32, wz: f32, hp: i64, max_hp: i64) -> SimUnitSnapshot {
        SimUnitSnapshot {
            id,
            blueprint_id: "UAL0001".to_string(),
            x: (wx * SCALE as f32).round() as i64,
            y: (wz * SCALE as f32).round() as i64,
            hp,
            max_hp,
        }
    }

    #[test]
    fn test_deterministic_parallel_vs_single_thread_512_units() {
        let view_proj = [[0.5, 0.0, 0.0, 0.0], [0.0, 0.5, 0.0, 0.0], [0.0, 0.0, 0.2, 1.0], [0.0, 0.0, 10.0, 50.0]];
        let camera_eye = [0.0, 20.0, -50.0];

        let units: Vec<SimUnitSnapshot> = (0..512u32)
            .map(|i| {
                let wx = ((i as i32 % 32) - 16) as f32 * 8.0;
                let wz = ((i as i32 / 32) - 4) as f32 * 25.0;
                make_unit(i + 1, wx, wz, 50 + (i as i64 % 50), 100)
            })
            .collect();

        let frame_1 = prepare_render_frame(&units, None, view_proj, camera_eye, 1);
        let frame_4 = prepare_render_frame(&units, None, view_proj, camera_eye, 4);

        assert_eq!(frame_1, frame_4);
        assert_eq!(frame_1.digest_fnv1a, frame_4.digest_fnv1a);
        assert!(!frame_1.instances.is_empty());
        assert!(frame_1.culled_count > 0);
        assert_eq!(frame_1.instances.len() + frame_1.culled_count, units.len());
    }

    #[test]
    fn test_frustum_culling_behind_camera_and_visible() {
        let view_proj = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]];
        let camera_eye = [0.0, 0.0, 0.0];

        let units = vec![
            make_unit(1, 0.0, 20.0, 100, 100),
            make_unit(2, 0.0, -10.0, 100, 100),
            make_unit(3, 0.0, 0.0, 100, 100),
            make_unit(4, 100.0, 10.0, 100, 100),
        ];

        let frame = prepare_render_frame(&units, None, view_proj, camera_eye, 2);
        assert_eq!(frame.instances.len(), 1);
        assert_eq!(frame.culled_count, 3);
        assert_eq!(frame.instances[0].unit_id, 1);
    }

    #[test]
    fn test_lod_assignment_by_distance() {
        let view_proj = [[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 1000.0]];
        let camera_eye = [0.0, 0.0, 0.0];

        let units = vec![
            make_unit(10, 50.0, 0.0, 80, 100),
            make_unit(20, 150.0, 0.0, 50, 100),
            make_unit(30, 300.0, 0.0, 25, 100),
        ];

        let frame = prepare_render_frame(&units, None, view_proj, camera_eye, 1);
        assert_eq!(frame.culled_count, 0);
        assert_eq!(frame.instances.len(), 3);
        assert_eq!(frame.instances[0].lod, 0);
        assert_eq!(frame.instances[1].lod, 1);
        assert_eq!(frame.instances[2].lod, 2);
        assert_eq!(frame.lod_counts, [1, 1, 1]);
        assert!((frame.instances[0].health_ratio - 0.8).abs() < 1e-6);
    }

    /// Phase 159: an Aeon engineer building a structure and an Aeon factory producing each draw
    /// FA's mercury pool (the procedural one here, no install); another faction's build draws
    /// none, and the pools are gone shortly after the jobs end.
    #[test]
    fn phase202_seraphim_and_aeon_builds_follow_fa_build_shaders() {
        use crate::sim::SCALE;
        use crate::skirmish::{ArmySetup, Command, Skirmish};
        if !crate::build_looks::enabled() {
            return; // FARUST_BUILD_LOOKS=0 in the environment
        }
        let mut cat = crate::skirmish::tests::test_catalog();
        for (src, id) in [
            ("RENG", "XSL0105"),
            ("RP", "XSB1101"),
            ("RF", "XSB0101"),
            ("RT", "XSL0201"),
            ("RENG", "UAL0105"),
            ("RP", "UAB1101"),
        ] {
            let mut t = cat.get(src).expect(src).clone();
            t.id = id.into();
            cat.types.insert(id.into(), t);
        }
        let f0 = &mut cat.factions[0];
        f0.engineer = "XSL0105".into();
        f0.generator = "XSB1101".into();
        f0.factory = "XSB0101".into();
        f0.land_units = vec!["XSL0201".into()];
        let f1 = &mut cat.factions[1];
        f1.engineer = "UAL0105".into();
        f1.generator = "UAB1101".into();
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(48, 48, 4 * SCALE),
            (192 * SCALE, 192 * SCALE),
            vec![],
            &[
                ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
                ArmySetup { name: "ARMY_2".into(), faction: 1, start: (150 * SCALE, 150 * SCALE), team: 1 },
            ],
            7,
        )
        .expect("skirmish");
        let ser_eng = w.spawn_unit(0, "XSL0105", (60 * SCALE, 60 * SCALE)).unwrap();
        let ser_fac = w.spawn_unit(0, "XSB0101", (100 * SCALE, 60 * SCALE)).unwrap();
        let aeon_eng = w.spawn_unit(1, "UAL0105", (60 * SCALE, 120 * SCALE)).unwrap();
        let build = |builder, unit_type: &str, x: i64, y: i64| Command::Build {
            builder,
            unit_type: unit_type.into(),
            x: x * SCALE,
            y: y * SCALE,
            queue: false,
        };
        w.issue(0, build(ser_eng, "XSB1101", 64, 60));
        w.issue(0, Command::Produce { factory: ser_fac, unit_type: "XSL0201".into(), count: 1 });
        w.issue(1, build(aeon_eng, "UAB1101", 64, 120));

        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        let living = LivingBattlefield::load(None, w.catalog());
        let mut interp = crate::interp::RenderInterp::default();
        let (mut ser_seen, mut aeon_seen, mut aeon_sunk) = (0usize, 0usize, false);
        let (mut ser_scales, mut ser_alphas) = (Vec::new(), Vec::new());
        for _ in 0..3000 {
            for a in [0, 1] {
                w.bench_set_resources(a, 10_000 * SCALE, 100_000 * SCALE);
            }
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            interp.set_alpha(1.0);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            living.begin_frame(&w, &alive, &interp, &scmap, None, 1.0);
            let builders: Vec<usize> = (0..alive.len()).filter(|&i| alive[i].build.is_some()).collect();
            let mut batches = crate::gpu_cull::UnitDrawList::default();
            living.append_frame_instances(
                &w,
                &alive,
                &interp,
                &builders,
                &scmap,
                None,
                1.0,
                false,
                &mut batches,
                &|_| false,
            );
            let scale_of = |i: &GpuUnitInstance| (i.row0[0].powi(2) + i.row1[0].powi(2) + i.row2[0].powi(2)).sqrt();
            // Seraphim ghosts: only in the translucent list (FA `SeraphimBuild`), growing from
            // 25 % of their size, never cut.
            for key in ["XSB1101", "XSL0201"] {
                if let Some(b) = batches.batch_index(key) {
                    assert!(batches.records.iter().all(|r| r.lod[0] != b), "{key}: no opaque ghost");
                }
            }
            for (b, inst) in &batches.translucent {
                let key = &batches.keys[*b as usize];
                assert!(key.starts_with("XS"), "only Seraphim ghosts are translucent ({key})");
                assert_eq!(inst.extra[2], -4.0, "Seraphim family code");
                let p = inst.extra[3];
                let rs = if key == "XSB1101" { 1.0 } else { 1.15 };
                let sc = scale_of(inst) / rs;
                assert!((sc - (0.25 + 0.75 * p)).abs() < 0.03, "{key}: scale {sc} at {p}");
                ser_scales.push(sc);
                ser_alphas.push(crate::build_looks::seraphim_alpha(p));
                ser_seen += 1;
            }
            // Aeon ghost: opaque, scaled by max(f, 0.75), sunk into the pool by the slider.
            if let Some(b) = batches.batch_index("UAB1101") {
                for r in batches.records.iter().filter(|r| r.lod[0] == b) {
                    let sc = scale_of(&r.inst);
                    let p = r.inst.extra[3];
                    assert!((sc - p.max(0.75)).abs() < 0.03, "Aeon scale {sc} at {p}");
                    let ground = crate::play::sample_terrain_y(&scmap, r.inst.row0[3], r.inst.row2[3]);
                    assert!(r.inst.row1[3] <= ground + 1e-4, "the Aeon slider never lifts");
                    aeon_sunk |= r.inst.row1[3] < ground - 0.05;
                    aeon_seen += 1;
                }
            }
            if ser_seen > 10 && aeon_seen > 10 && alive.iter().all(|u| u.build.is_none()) {
                break;
            }
        }
        assert!(ser_seen > 10 && aeon_seen > 10, "{ser_seen} / {aeon_seen}");
        assert!(aeon_sunk, "the Aeon unit rises out of the pool");
        let (lo, hi) = ser_scales.iter().fold((f32::MAX, 0.0f32), |(a, b), &s| (a.min(s), b.max(s)));
        assert!(lo < 0.4 && hi > 0.9, "the Seraphim ghost grows ({lo} .. {hi})");
        assert!(ser_alphas.iter().all(|&a| (0.25..=1.0).contains(&a)));
    }

    /// Phase 213: a unit under construction is drawn as a ghost at its rest pose: no bone
    /// palette (FA starts idle threads, `AnimationPermOpen`, the active animation and
    /// movement effects in `OnStopBeingBuilt`), for a structure site and a factory build.
    #[test]
    fn phase213_construction_ghosts_carry_no_pose() {
        use crate::sim::SCALE;
        use crate::skirmish::{ArmySetup, Command, Skirmish};
        let cat = crate::skirmish::tests::test_catalog();
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(48, 48, 4 * SCALE),
            (192 * SCALE, 192 * SCALE),
            vec![],
            &[
                ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
                ArmySetup { name: "ARMY_2".into(), faction: 1, start: (150 * SCALE, 150 * SCALE), team: 1 },
            ],
            7,
        )
        .expect("skirmish");
        let eng = w.spawn_unit(0, "RENG", (60 * SCALE, 60 * SCALE)).unwrap();
        let fac = w.spawn_unit(0, "RF", (100 * SCALE, 60 * SCALE)).unwrap();
        w.issue(0, Command::Build { builder: eng, unit_type: "RP".into(), x: 64 * SCALE, y: 60 * SCALE, queue: false });
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 });
        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        let living = LivingBattlefield::load(None, w.catalog());
        let mut interp = crate::interp::RenderInterp::default();
        let mut seen = [0usize; 2];
        for _ in 0..3000 {
            w.bench_set_resources(0, 10_000 * SCALE, 100_000 * SCALE);
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            interp.set_alpha(1.0);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            living.begin_frame(&w, &alive, &interp, &scmap, None, 1.0);
            let builders: Vec<usize> = (0..alive.len()).filter(|&i| alive[i].build.is_some()).collect();
            let mut batches = crate::gpu_cull::UnitDrawList::default();
            living.append_frame_instances(
                &w,
                &alive,
                &interp,
                &builders,
                &scmap,
                None,
                1.0,
                false,
                &mut batches,
                &|_| false,
            );
            for (k, key) in ["RP", "RT"].iter().enumerate() {
                if let Some(b) = batches.batch_index(key) {
                    for r in batches.records.iter().filter(|r| r.lod[0] == b) {
                        assert!(r.inst.extra[0] <= 0.0, "{key}: a ghost has no bone palette ({})", r.inst.extra[0]);
                        assert!((0.0..=1.0).contains(&r.inst.extra[3]), "{key}: build fraction");
                        seen[k] += 1;
                    }
                }
            }
            if seen.iter().all(|&n| n > 3) && alive.iter().all(|u| u.build.is_none()) {
                break;
            }
        }
        assert!(seen.iter().all(|&n| n > 3), "ghosts seen {seen:?}");
    }

    #[test]
    fn phase159_aeon_builds_draw_the_mercury_pool() {
        use crate::sim::SCALE;
        use crate::skirmish::{ArmySetup, Command, Skirmish};
        if !crate::aeon_pool::enabled() {
            return; // FARUST_AEON_POOL=0 in the environment
        }
        let mut cat = crate::skirmish::tests::test_catalog();
        for (src, id) in [("RENG", "UAL0105"), ("RP", "UAB1101"), ("RF", "UAB0101"), ("RT", "UAL0201")] {
            let mut t = cat.get(src).expect(src).clone();
            t.id = id.into();
            cat.types.insert(id.into(), t);
        }
        let f0 = &mut cat.factions[0];
        f0.engineer = "UAL0105".into();
        f0.generator = "UAB1101".into();
        f0.factory = "UAB0101".into();
        f0.land_units = vec!["UAL0201".into()];
        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(48, 48, 4 * SCALE),
            (192 * SCALE, 192 * SCALE),
            vec![],
            &[
                ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
                ArmySetup { name: "ARMY_2".into(), faction: 1, start: (150 * SCALE, 150 * SCALE), team: 1 },
            ],
            7,
        )
        .expect("skirmish");
        let eng = w.spawn_unit(0, "UAL0105", (60 * SCALE, 60 * SCALE)).unwrap();
        let fac = w.spawn_unit(0, "UAB0101", (100 * SCALE, 60 * SCALE)).unwrap();
        let other = w.spawn_unit(1, "BENG", (60 * SCALE, 120 * SCALE)).unwrap();
        let build = |builder, unit_type: &str, x: i64, y: i64| Command::Build {
            builder,
            unit_type: unit_type.into(),
            x: x * SCALE,
            y: y * SCALE,
            queue: false,
        };
        w.issue(0, build(eng, "UAB1101", 64, 60));
        w.issue(0, Command::Produce { factory: fac, unit_type: "UAL0201".into(), count: 1 });
        w.issue(1, build(other, "BP", 64, 120));

        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        let living = LivingBattlefield::load(None, w.catalog());
        let mut interp = crate::interp::RenderInterp::default();
        let (mut most, mut after_jobs) = (0usize, None);
        for _ in 0..4000 {
            for a in [0, 1] {
                w.bench_set_resources(a, 10_000 * SCALE, 100_000 * SCALE);
            }
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            interp.set_alpha(1.0);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            living.begin_frame(&w, &alive, &interp, &scmap, None, 1.0);
            let builders: Vec<usize> = (0..alive.len()).filter(|&i| alive[i].build.is_some()).collect();
            let mut batches = crate::gpu_cull::UnitDrawList::default();
            living.append_frame_instances(
                &w,
                &alive,
                &interp,
                &builders,
                &scmap,
                None,
                1.0,
                false,
                &mut batches,
                &|_| false,
            );
            let pools = batches
                .batch_index(crate::aeon_pool::KEY)
                .map_or(0, |b| batches.records.iter().filter(|r| r.lod[0] == b).count());
            assert!(pools <= 2, "only the two Aeon builds draw a pool ({pools})");
            most = most.max(pools);
            let aeon_jobs = alive.iter().filter(|u| u.army == 0 && u.build.is_some()).count();
            if aeon_jobs == 0 && most == 2 {
                let t = w.tick();
                let since = *after_jobs.get_or_insert(t);
                if t - since > crate::sim::TICK_HZ {
                    assert_eq!(pools, 0, "pools gone 1 s after the jobs ended");
                    return;
                }
            }
        }
        panic!("builds did not finish (most pools drawn at once: {most})");
    }

    /// Phase 159: enemy shells outside the viewer team's vision are neither drawn nor burst on
    /// impact; without fog (or for the shooting army) the same shells are drawn.
    #[test]
    fn phase159_enemy_shots_in_the_fog_are_not_drawn() {
        let mut w = crate::skirmish::tests::test_world(5);
        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        let target = w.spawn_unit(0, "RT", (60 * crate::sim::SCALE, 60 * crate::sim::SCALE)).unwrap();
        // Test artillery: range 30 m; the target sees 26 m, so shells start in its fog.
        for dx in [-1_500, 0, 1_500] {
            w.spawn_unit(1, "BA", (60 * crate::sim::SCALE + dx, 89 * crate::sim::SCALE + 500)).unwrap();
        }
        // Rules 54: the guns fire at what their radar picks up (they cannot see the target).
        w.spawn_unit(1, "BRAD", (60 * crate::sim::SCALE, 130 * crate::sim::SCALE)).unwrap();
        let _ = target;
        let (fog, clear, own) =
            (LivingBattlefield::default(), LivingBattlefield::default(), LivingBattlefield::default());
        let mut interp = crate::interp::RenderInterp::default();
        let (mut hidden_seen, mut shown_seen) = (0, 0);
        for _ in 0..400 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            interp.set_alpha(1.0);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            fog.begin_frame(&w, &alive, &interp, &scmap, Some(0), 1.0);
            clear.begin_frame(&w, &alive, &interp, &scmap, None, 1.0);
            own.begin_frame(&w, &alive, &interp, &scmap, Some(1), 1.0);
            let vision = VisionCircles::of(&w, 0);
            let (ff, cf, of) = (fog.frame.borrow(), clear.frame.borrow(), own.frame.borrow());
            assert!(cf.proj_hidden.is_empty() && of.proj_hidden.is_empty(), "no fog / own shots: all drawn");
            for (idx, p) in w.projectiles().enumerate().filter(|(_, p)| p.army == 1) {
                let pv = interp.proj_visual_aligned(idx, p);
                let hidden = ff.proj_hidden.contains_key(&p.id);
                assert_eq!(hidden, !vision.sees(pv.xz[0], pv.xz[1]), "shell {} at {:?}", p.id, pv.xz);
                if hidden {
                    hidden_seen += 1;
                } else {
                    shown_seen += 1;
                }
            }
            assert!(ff.glows.len() <= cf.glows.len());
        }
        assert!(hidden_seen > 0, "some shells flew through the fog");
        assert!(shown_seen > 0, "some shells reached the target's vision");
    }

    /// Phase 207: a strategic missile landing in the viewer's fog plays no nuke for that viewer
    /// (FA hands the army to every emitter; the Phase 159 rule: a shot hidden in the fog
    /// draws no impact). One landing in sight plays, and without fog both play.
    #[test]
    fn phase207_nuke_in_the_fog_plays_nothing_for_that_viewer() {
        if !crate::nuke_fx::enabled() {
            return;
        }
        let s = crate::sim::SCALE;
        let mut w = crate::skirmish::tests::test_world(5);
        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        // 70 m from army 0's commander (50, 50): its death nuke stays out of the count.
        w.spawn_unit(0, "RT", (60 * s, 120 * s)).unwrap();
        let seen = w.bench_spawn_nuke(1, (200 * s, 120 * s), (60 * s, 120 * s));
        let fogged = w.bench_spawn_nuke(1, (200 * s, 120 * s), (160 * s, 40 * s));
        let (fog, clear) = (LivingBattlefield::default(), LivingBattlefield::default());
        let mut interp = crate::interp::RenderInterp::default();
        let (mut fog_max, mut clear_max) = (0, 0);
        for _ in 0..600 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            interp.set_alpha(1.0);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            fog.begin_frame(&w, &alive, &interp, &scmap, Some(0), 1.0);
            clear.begin_frame(&w, &alive, &interp, &scmap, None, 1.0);
            fog_max = fog_max.max(fog.live_nukes());
            clear_max = clear_max.max(clear.live_nukes());
            if !w.projectiles().any(|p| p.id == seen || p.id == fogged) {
                break;
            }
        }
        assert!(!w.projectiles().any(|p| p.id == seen || p.id == fogged), "both missiles landed");
        assert_eq!(clear_max, 2, "no fog: both nukes play");
        assert_eq!(fog_max, 1, "the one landing in the viewer's fog plays nothing");
    }

    #[test]
    fn living_normalization_matches_template_space() {
        let (off, s) = normalization_for_bounds([-2.0, 1.0, -4.0], [2.0, 5.0, 4.0], 4.0);
        // Phase 139: the mesh origin (not the lowest vertex) is the ground line.
        assert_eq!(off, [0.0, 0.0, 0.0]);
        assert!((s - 0.5).abs() < 1e-6);
        // Degenerate bounds never divide by zero.
        let (_, s2) = normalization_for_bounds([0.0; 3], [0.0; 3], 2.0);
        assert!(s2.is_finite() && s2 > 0.0);
    }

    #[test]
    fn living_shot_and_death_diffing() {
        assert!(is_new_shot(100, None, 102));
        assert!(!is_new_shot(90, None, 102));
        assert!(is_new_shot(101, Some(100), 140));
        assert!(!is_new_shot(100, Some(100), 101));

        let mut prev = BTreeMap::new();
        prev.insert(1u32, 10);
        prev.insert(2u32, 20);
        prev.insert(3u32, 30);
        let mut now = BTreeMap::new();
        now.insert(2u32, 21);
        now.insert(4u32, 40);
        assert_eq!(vanished(&prev, &now), vec![(1, 10), (3, 30)]);

        for id in [0u32, 1, 7, 123_456, u32::MAX] {
            let p = unit_anim_phase(id);
            assert!((0.0..1.0).contains(&p));
        }
        assert_ne!(unit_anim_phase(1), unit_anim_phase(2));
    }

    #[test]
    fn living_fow_mask_marks_vision_and_radar() {
        // 256x256 map, 2 world units per cell; vision r=10 at (64,64), radar r=40 there too.
        let mask = build_fow_mask(256.0, 256.0, &[(64.0, 64.0, 10.0, 40.0)]);
        assert_eq!(mask.len(), 128 * 128 * 4);
        let at = |x: f32, z: f32| mask[((z / 2.0) as usize * 128 + (x / 2.0) as usize) * 4];
        assert_eq!(at(64.0, 64.0), 255);
        assert_eq!(at(64.0 + 25.0, 64.0), 110);
        assert_eq!(at(200.0, 200.0), 0);
        assert!(mask.chunks(4).all(|p| p[3] == 255));
        // Circles hanging off the map edge clamp safely.
        let edge = build_fow_mask(256.0, 256.0, &[(-5.0, 300.0, 30.0, 0.0)]);
        assert_eq!(edge.len(), 128 * 128 * 4);
    }

    #[test]
    fn living_icon_quads_project_and_cull() {
        let cam = crate::camera::OrbitCamera::for_map(256.0, 256.0, 0.0, 1.0);
        let vp = cam.view_proj_matrix();
        let icons = vec![
            (cam.target, [0.0, 0.0, 0.5, 0.5], [1.0; 4], [20.0, 16.0]),
            ([cam.target[0] + 1.0e5, 0.0, cam.target[2]], [0.0; 4], [1.0; 4], [20.0, 16.0]),
        ];
        let (v, i) = build_icon_quads(&icons, &vp, 400, 400);
        assert_eq!(v.len(), 4);
        assert_eq!(i, vec![0, 1, 2, 0, 2, 3]);
        let w = v[1].pos[0] - v[0].pos[0];
        assert!((w - 0.1).abs() < 1e-4, "20px of 400px = 0.1 NDC, got {w}");
        let hgt = v[0].pos[1] - v[3].pos[1];
        assert!((hgt - 0.08).abs() < 1e-4, "16px of 400px = 0.08 NDC, got {hgt}");
        // Pixel-aligned: the left edge sits on a whole pixel.
        let left_px = (v[0].pos[0] + 1.0) * 200.0;
        assert!((left_px - left_px.round()).abs() < 1e-3, "{left_px}");
        assert!(v[0].pos[0].abs() < 0.1 && v[0].pos[1].abs() < 0.1);
    }

    #[test]
    fn air_bank_pitch_takeoff_and_approach_curves() {
        // Winged aircraft climb nose-up and dive nose-down; VTOL pitches nose-down when moving forward.
        assert!(air_pitch_for_motion(4.0, 10.0, 0.0, 0.0, true) > 0.25);
        assert!(air_pitch_for_motion(-4.0, 10.0, 0.0, 0.0, true) < -0.25);
        assert!(air_pitch_for_motion(0.0, 10.0, 2.0, 0.0, false) < -0.10);
        assert!(air_pitch_for_motion(0.0, 0.0, -5.0, 0.0, false) > 0.10);
        assert_eq!(air_pitch_for_motion(f32::NAN, 10.0, 0.0, 0.0, true), 0.0);

        // Takeoff smoothstep rises from 0 to 1.
        assert_eq!(takeoff_climb_factor(0.0, 2.0), 0.0);
        assert!((takeoff_climb_factor(1.0, 2.0) - 0.5).abs() < 1e-5);
        assert_eq!(takeoff_climb_factor(2.0, 2.0), 1.0);

        // Staging approach descends smoothly from 1.0 far away to 0.05 at pad_r.
        assert!((approach_descent_factor(40.0, 3.0, 28.0) - 1.0).abs() < 1e-5);
        assert!(approach_descent_factor(15.0, 3.0, 28.0) > 0.4 && approach_descent_factor(15.0, 3.0, 28.0) < 0.65);
        assert!((approach_descent_factor(2.0, 3.0, 28.0) - 0.05).abs() < 1e-5);
    }

    #[test]
    fn naval_rocking_hover_and_vehicle_suspension_behave_smoothly() {
        // Smaller ship (r=1.2) rocks deeper than battleship (r=6.0) and heels outward on turns.
        let (_, r_small_turn, h_small) = naval_rocking(0.5, 0.0, 1.2, 0.8, 10.0);
        let (_, r_big_still, _) = naval_rocking(0.5, 0.0, 6.0, 0.0, 10.0);
        assert!(r_small_turn.abs() > r_big_still.abs());
        assert!(h_small.abs() < 0.4);
        // Firing impulse perturbs roll relative to non-firing.
        let (_, r_idle, _) = naval_rocking(1.0, 0.5, 2.0, 0.0, 5.0);
        let (_, r_shot, _) = naval_rocking(1.0, 0.5, 2.0, 0.0, 0.15);
        assert!((r_shot - r_idle).abs() > 1e-3);

        // Hover units float above terrain and lean into turns/forward speed.
        let (hp, hr, hl) = hover_motion(0.2, 0.0, 6.0, 1.0, 1.0);
        assert!(hl > 0.1 && hp < 0.0 && hr > 0.0);

        // Tracked vehicle suspension squats on acceleration and rumbles while driving.
        let (vp_still, vr_still) = vehicle_suspension(1.0, 0.0, 0.0, 0.0);
        assert_eq!((vp_still, vr_still), (0.0, 0.0));
        let (vp_accel, _) = vehicle_suspension(0.0, 0.0, 3.0, 4.0);
        assert!(vp_accel > 0.01);
    }

    #[test]
    fn land_and_air_wreck_settle_curves() {
        // Land wreck starts at initial attitude and settles down into the crater over duration.
        let (dy0, p0, r0) = land_wreck_settle(0.0, 1.0, 0.0, 0.0, 0.15, -0.2, 0.16);
        assert!(dy0.abs() < 1e-5 && p0.abs() < 1e-5 && r0.abs() < 1e-5);
        let (dy1, p1, r1) = land_wreck_settle(2.0, 1.0, 0.0, 0.0, 0.15, -0.2, 0.16);
        assert!((dy1 + 0.16).abs() < 1e-5 && (p1 - 0.15).abs() < 1e-5 && (r1 + 0.2).abs() < 1e-5);

        // Air crash wreck tumbles from start_dy to 0 and flags impact at fall_secs.
        let (ady0, _, _, hit0) = air_wreck_fall(0.0, 1.2, 12.0, 3);
        assert!((ady0 - 12.0).abs() < 1e-4 && !hit0);
        let (adym, _, rollm, hitm) = air_wreck_fall(0.6, 1.2, 12.0, 3);
        assert!((adym - 9.0).abs() < 1e-4 && !hitm && rollm.abs() > 1.0);
        let (ady1, _, _, hit1) = air_wreck_fall(1.5, 1.2, 12.0, 3);
        assert_eq!(ady1, 0.0);
        assert!(hit1);
    }

    #[test]
    fn transform_inst_point_applies_yaw_and_translation() {
        // 90 deg yaw rotates local +Z (0, 0, 2) -> (+2, 0, 0), translated by (10, 5, 20).
        let inst = GpuUnitInstance::from_pos_yaw_scale(
            [10.0, 5.0, 20.0],
            std::f32::consts::FRAC_PI_2,
            0.0,
            1.0,
            [1.0; 4],
            [0.0; 4],
        );
        let w = transform_inst_point(&inst, [0.0, 1.0, 2.0]);
        assert!((w[0] - 12.0).abs() < 1e-4 && (w[1] - 6.0).abs() < 1e-4 && (w[2] - 20.0).abs() < 1e-4);
    }

    /// Phase 161: the work / door / upgrade clip a factory gets, as `(work, door, upgrade)`.
    fn factory_clips(display: &str, folder: &[&str]) -> (Option<(String, bool)>, Option<String>, Option<String>) {
        let bp = crate::blueprint::parse_blueprint(&format!("UnitBlueprint {{ Display = {{ {display} }}, }}")).unwrap();
        let info = crate::scene::parse_unit_display_info(&bp);
        let folder: Vec<String> = folder.iter().map(|s| s.to_string()).collect();
        let host = WorkClipHost { structure_factory: true, structure: true, ..WorkClipHost::default() };
        let c = choose_work_clips(&info, &folder, host);
        (c.work.into_iter().next(), c.door.into_iter().next(), c.upgrade.into_iter().next())
    }

    /// The T1 land factory of each faction, with its stock FA `Display` keys and `.sca` folder.
    const T1_LAND_FACTORIES: [(&str, &str, &[&str]); 4] = [
        (
            "ueb0101",
            "AnimationUpgrade = '/units/ueb0101/ueb0101_aupgrade.sca',",
            &["units/ueb0101/ueb0101_aupgrade.sca"],
        ),
        ("uab0101", "AnimationUpgrade = '/units/uab0101/uab0101_aopen.sca',", &["units/uab0101/uab0101_aopen.sca"]),
        (
            "urb0101",
            "AnimationBuild = '/units/urb0101/urb0101_abuild.sca', AnimationUpgrade = '/units/urb0101/urb0101_aopen.sca',",
            &["units/urb0101/urb0101_abuild.sca", "units/urb0101/urb0101_aopen.sca"],
        ),
        (
            "xsb0101",
            "AnimationUpgrade = '/units/xsb0101/xsb0101_aupgrade.sca',",
            &["units/xsb0101/xsb0101_adeath.sca", "units/xsb0101/xsb0101_aupgrade.sca"],
        ),
    ];

    /// The pinned `(work, door, upgrade)` clip of each T1 land factory.
    fn t1_expected(id: &str) -> (Option<(String, bool)>, Option<String>, Option<String>) {
        let s = |p: &str| p.to_string();
        match id {
            // UEF: beams only while building; the upgrade riser plays only during the upgrade.
            "ueb0101" => (None, None, Some(s("units/ueb0101/ueb0101_aupgrade.sca"))),
            // Aeon: build pool effects only; `uab0101_aopen.sca` is the upgrade clip, never a door.
            "uab0101" => (None, None, Some(s("units/uab0101/uab0101_aopen.sca"))),
            // Cybran: loops its build arms; `urb0101_aopen.sca` is the upgrade clip, never a door.
            "urb0101" => {
                (Some((s("units/urb0101/urb0101_abuild.sca"), true)), None, Some(s("units/urb0101/urb0101_aopen.sca")))
            }
            // Seraphim: build effects only (the pod spinner is script-driven).
            "xsb0101" => (None, None, Some(s("units/xsb0101/xsb0101_aupgrade.sca"))),
            _ => unreachable!(),
        }
    }

    #[test]
    fn phase161_t1_land_factory_clips_follow_fa_blueprints() {
        for (id, display, folder) in T1_LAND_FACTORIES {
            assert_eq!(factory_clips(display, folder), t1_expected(id), "{id}");
        }

        // Cybran naval: no `AnimationBuild` (FA slides the arms in script); the folder
        // `*_abuild.sca` moving the same arm bones is the deliberate stand-in.
        let urb0103 = factory_clips(
            "AnimationUpgrade = '/units/urb0103/urb0103_aupgrade.sca',",
            &["units/urb0103/urb0103_abuild.sca", "units/urb0103/urb0103_aupgrade.sca"],
        );
        assert_eq!(urb0103.0, Some(("units/urb0103/urb0103_abuild.sca".to_string(), true)));
        // UEF air: the launch platform plays per produced unit; no folder `_aopen` fallback.
        let ueb0102 = factory_clips(
            "AnimationUpgrade = '/units/ueb0102/ueb0102_aupgrade.sca', \
             AnimationFinishBuildLand = '/units/ueb0102/ueb0102_aplatform.sca',",
            &["units/ueb0102/ueb0102_aplatform.sca", "units/ueb0102/ueb0102_aupgrade.sca"],
        );
        assert_eq!(
            ueb0102,
            (
                None,
                Some("units/ueb0102/ueb0102_aplatform.sca".to_string()),
                Some("units/ueb0102/ueb0102_aupgrade.sca".to_string())
            )
        );
        // Cybran T3 land: the unused `urb0301_aopen.sca` is not played as a door.
        let urb0301 = factory_clips(
            "AnimationBuild = '/units/urb0301/urb0301_abuild.sca',",
            &["units/urb0301/urb0301_abuild.sca", "units/urb0301/urb0301_aopen.sca"],
        );
        assert_eq!(urb0301.1, None);
        // Megalith egg: opens once (FA `CConstructionEggUnit` plays `AnimationOpen`).
        let xrl0002 =
            factory_clips("AnimationOpen = '/units/xrl0002/xrl0002_aopen.sca',", &["units/xrl0002/xrl0002_aopen.sca"]);
        assert_eq!(xrl0002, (Some(("units/xrl0002/xrl0002_aopen.sca".to_string(), false)), None, None));

        // Fatboy (`TMobileFactoryUnit`) opens its `AnimationBuild` once instead of looping it.
        let bp = crate::blueprint::parse_blueprint(
            "UnitBlueprint { Display = { AnimationBuild = '/units/uel0401/uel0401_aactivate.sca', }, }",
        )
        .unwrap();
        let info = crate::scene::parse_unit_display_info(&bp);
        let fatboy = choose_work_clips(&info, &[], WorkClipHost { mobile_factory: true, ..WorkClipHost::default() });
        assert_eq!(fatboy.work, vec![("units/uel0401/uel0401_aactivate.sca".to_string(), false)]);
    }

    /// Phase 161: the same pins against the installed FA data (skipped without a game install).
    #[test]
    fn phase161_t1_land_factory_clips_from_installed_fa_data() {
        let units_scd = crate::scd::gamedata_dir(&crate::scd::default_game_dir()).join("units.scd");
        if !units_scd.is_file() {
            eprintln!("skipping: no FA units.scd at {}", units_scd.display());
            return;
        }
        for (id, _, _) in T1_LAND_FACTORIES {
            let dir = format!("units/{id}/");
            let files = crate::scd::read_scd_matching(&units_scd, |n| lc_norm(n).starts_with(&dir)).unwrap();
            let bp_text = files
                .iter()
                .find(|(n, _)| lc_norm(n) == format!("{dir}{id}_unit.bp"))
                .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_else(|| panic!("{id}: no blueprint"));
            let info = crate::scene::parse_unit_display_info(&crate::blueprint::parse_blueprint(&bp_text).unwrap());
            let folder: Vec<String> = files.iter().map(|(n, _)| lc_norm(n)).filter(|n| n.ends_with(".sca")).collect();
            let host = WorkClipHost { structure_factory: true, structure: true, ..WorkClipHost::default() };
            let c = choose_work_clips(&info, &folder, host);
            let got = (c.work.into_iter().next(), c.door.into_iter().next(), c.upgrade.into_iter().next());
            assert_eq!(got, t1_expected(id), "{id}");
        }
    }

    /// Phase 181 regression: no projectile trail, procedural tracer, projectile beam, visual AA shot,
    /// or weapon beam may draw longer than its blueprint length (or weapon range), and none may
    /// persist once its projectile has landed or its beam weapon has stopped firing.
    #[test]
    fn phase181_projectiles_trails_and_beams_respect_length_bounds_and_never_persist() {
        use crate::sim::SCALE;
        use crate::skirmish::{ArmySetup, Command, Skirmish};

        // 1. Direct-fire, artillery, hitscan AA, and beam engagement using the synthetic test
        //    catalog (works with `FA_PATH=/nonexistent`).
        let mut cat = crate::skirmish::tests::test_catalog();
        let mut beam_t = cat.get("RT").expect("RT").clone();
        beam_t.id = "RBEAM".into();
        for w in &mut beam_t.weapons {
            w.beam = true;
            w.splash_radius = 0;
            w.range = 24 * SCALE;
            w.reset = 10;
        }
        cat.types.insert(beam_t.id.clone(), beam_t);

        let mut w = Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(32, 32, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "ARMY_1".into(), faction: 0, start: (60 * SCALE, 60 * SCALE), team: 0 },
                ArmySetup { name: "ARMY_2".into(), faction: 1, start: (120 * SCALE, 60 * SCALE), team: 1 },
            ],
            18101,
        )
        .expect("skirmish");
        let tank = w.spawn_unit(0, "RT", (60 * SCALE, 60 * SCALE)).unwrap();
        let arty = w.spawn_unit(0, "RA", (56 * SCALE, 64 * SCALE)).unwrap();
        let beam_u = w.spawn_unit(0, "RBEAM", (64 * SCALE, 56 * SCALE)).unwrap();
        let aa_u = w.spawn_unit(0, "RAIR", (60 * SCALE, 66 * SCALE)).unwrap();
        let target = w.spawn_unit(1, "BP", (74 * SCALE, 60 * SCALE)).unwrap();
        let air_target = w.spawn_unit(1, "BAIR", (74 * SCALE, 66 * SCALE)).unwrap();
        // Give targets high HP so they survive multiple volleys, then kill them to verify cleanup.
        for tid in [target, air_target] {
            if let Some(u) = w.bench_unit_mut(tid) {
                u.max_hp = 50_000 * SCALE;
                u.hp = 50_000 * SCALE;
            }
        }
        w.issue(0, Command::Attack { units: vec![tank, arty, beam_u], target, queue: false });
        w.issue(0, Command::Attack { units: vec![aa_u], target: air_target, queue: false });

        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        let living = LivingBattlefield::default();
        let mut interp = crate::interp::RenderInterp::default();

        let mut saw_projectile_fx = false;
        let mut saw_weapon_beam = false;
        for _ in 0..35 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            for alpha in [0.25f32, 0.75] {
                interp.set_alpha(alpha);
                let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
                living.begin_frame(&w, &alive, &interp, &scmap, None, 1.0);
                for rec in living.audit_projectile_bounds() {
                    assert!(
                        rec.drawn_len <= rec.max_allowed_len + 1e-2,
                        "Phase 181 length violation ({}): drawn={:.3}m > max={:.3}m",
                        rec.kind,
                        rec.drawn_len,
                        rec.max_allowed_len
                    );
                    if rec.kind == "proc_weapon_beam" || rec.kind == "fa_weapon_beam" {
                        saw_weapon_beam = true;
                    } else {
                        saw_projectile_fx = true;
                    }
                }
            }
        }
        assert!(saw_projectile_fx, "expected live projectile tracers/trails during combat");
        assert!(saw_weapon_beam, "expected live weapon beam while beam unit fired");

        // 2. Kill the targets and stop all attackers, then advance until every airborne projectile
        //    has resolved; verify ZERO trails, tracers, meshes, visual AA shots, or beams persist.
        w.issue(0, Command::Stop { units: vec![tank, arty, beam_u, aa_u] });
        for tid in [target, air_target] {
            if let Some(u) = w.bench_unit_mut(tid) {
                u.hp = 0;
            }
        }
        for _ in 0..80 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            interp.set_alpha(1.0);
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            living.begin_frame(&w, &alive, &interp, &scmap, None, 1.0);
            for rec in living.audit_projectile_bounds() {
                assert!(
                    rec.drawn_len <= rec.max_allowed_len + 1e-2,
                    "Phase 181 length violation during wind-down ({}): drawn={:.3}m > max={:.3}m",
                    rec.kind,
                    rec.drawn_len,
                    rec.max_allowed_len
                );
            }
            if w.projectiles().next().is_none() && living.active_projectile_fx_count() == 0 {
                break;
            }
        }
        assert_eq!(w.projectiles().count(), 0, "all projectiles should have resolved");
        assert_eq!(
            living.active_projectile_fx_count(),
            0,
            "no projectile mesh, trail, tracer, visual AA shot, or weapon beam may persist after combat ended"
        );
    }

    /// Phase 181 regression: with an FA install, poly-trail lengths are bounded by `TrailBp::trail_length`
    /// even when zoomed far out (`zoom_boost = 3.2`).
    #[test]
    fn phase181_fa_poly_trails_never_exceed_blueprint_length_at_far_zoom() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("effects.scd").is_file() {
            return;
        }
        let lib = crate::effects::load_effect_library(
            &game_dir,
            &[
                "UEL0201".into(),
                "URL0107".into(),
                "UAL0201".into(),
                "XSL0201".into(),
                "UEL0111".into(),
                "URL0103".into(),
            ],
        );
        // Verify our Phase 181 parser fixes resolved layered PolyTrails & BeamName on real FA units.
        assert!(
            lib.unit_weapon_fx("UEL0201").is_some_and(|w| w.poly_trails.len() >= 2),
            "UEL0201 (Striker) should load both Gauss poly-trails"
        );
        assert!(
            lib.unit_weapon_fx("URL0107").is_some_and(|w| w.poly_trails.len() >= 2),
            "URL0107 (Mantis) should load both heavy-laser poly-trails"
        );
        assert!(
            lib.unit_weapon_fx("XSL0201").is_some_and(|w| !w.poly_trails.is_empty()),
            "XSL0201 (Thaam) should resolve Class(import(...).SOhCannon) poly-trails"
        );
        assert!(
            lib.unit_weapon_fx("UEL0111").is_some_and(|w| w.proj_beam.is_some()),
            "UEL0111 (Flapjack) should load missile exhaust BeamName"
        );

        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        let mut p = crate::skirmish::Projectile {
            id: 1,
            army: 0,
            start: crate::sim::Vec2 { x: 20 * crate::sim::SCALE, y: 20 * crate::sim::SCALE },
            pos: crate::sim::Vec2 { x: 35 * crate::sim::SCALE, y: 20 * crate::sim::SCALE },
            target: crate::sim::Vec2 { x: 60 * crate::sim::SCALE, y: 20 * crate::sim::SCALE },
            speed: 3 * crate::sim::SCALE,
            damage: 100 * crate::sim::SCALE,
            splash_radius: 0,
            arc_height: 8 * crate::sim::SCALE,
            ticks_lived: 5,
            total_ticks: 13,
            is_overcharge: false,
            is_missile: false,
            is_nuke: false,
            target_air: false,
            direct: false,
            shooter: 0,
            z: 21 * crate::sim::SCALE,
            start_z: 21 * crate::sim::SCALE,
            target_z: 21 * crate::sim::SCALE,
            stun_ticks: 0,
            stun_radius: 0,
            emp_shield_break: false,
            wreck_mass: 0,
            kind: crate::skirmish::DamageKind::Normal,
            outer: (0, 0),
            shell: crate::skirmish::ShellExtra::default(),
            weapon_slot: crate::skirmish::NO_BP_SLOT,
            drop_alt: 0,
            is_torpedo: false,
        };
        for uid in ["UEL0201", "URL0107", "XSL0201"] {
            for poly in &lib.unit_weapon_fx(uid).unwrap().poly_trails {
                let (pts, count) = sample_trail_curve(
                    &p,
                    &scmap,
                    [35.0, 26.0, 20.0],
                    [1.0, 0.0, 0.0],
                    5.0 / 13.0,
                    45.0,
                    poly.bp.trail_length,
                    crate::sim::SCALE as f32,
                );
                let drawn = polyline_len(&pts[..usize::from(count)]);
                assert!(
                    drawn <= poly.bp.trail_length + 1e-3,
                    "{uid} trail {} drew {drawn:.3}m > blueprint {:.3}m",
                    poly.bp.id,
                    poly.bp.trail_length
                );
            }
        }
        p.direct = true;
        p.arc_height = 0;
        let (pts, count) = sample_trail_curve(
            &p,
            &scmap,
            [35.0, 21.0, 20.0],
            [1.0, 0.0, 0.0],
            0.35,
            40.0,
            4.5,
            crate::sim::SCALE as f32,
        );
        assert!((polyline_len(&pts[..usize::from(count)]) - 4.5).abs() < 1e-3);
    }

    /// Phase 184: content ground vehicles with one `wheel_*` bone per wheel (the Clanker's road
    /// wheels) spin them from speed on the tracked / wheeled motion model (Phase 212: as their
    /// `Display.IdleLife.Wheels` declares).
    #[test]
    fn phase184_content_wheel_bones_spin() {
        let content_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let m = crate::mods::Mod::load_dir(&content_dir).expect("content package loads");
        let catalog = crate::skirmish::Catalog::from_roots_with_mods(
            std::path::Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &[m],
        )
        .expect("synthetic catalog with content factions");
        let assets = content_unit_assets(&catalog, &BTreeMap::new());
        let (_, clanker) = assets.iter().find(|(id, _)| id == "RUSTBORN_CLANKER").expect("clanker assets");
        let rig = clanker.rig.as_ref().expect("clanker rig");
        assert_eq!(rig.controls.wheel_bones.len(), 8);
        assert_eq!(clanker.fx.motion_kind, MotionAnimKind::TrackedWheeled);
        // Units without `wheel_*` bones keep their clip-driven motion.
        let (_, thornback) = assets.iter().find(|(id, _)| id == "BLOOM_THORNBACK").expect("thornback assets");
        assert!(thornback.rig.as_ref().is_some_and(|r| r.controls.wheel_bones.is_empty()));
    }

    /// Phase 212: no content unit depends on its bone names. With the Phase 61 name rules on
    /// and off every bundled content unit draws the same procedural motion, so a new unit whose
    /// `rotor` / `wheel_*` / `door` bone is not declared in `Display.IdleLife` fails here (the
    /// Rustborn bulldozer's `blade` once spun like a propeller, Phase 201). Every turret of a
    /// multi-turret rig is aimed, and paired with the sim weapon that names it.
    #[test]
    fn phase212_content_units_declare_their_motion_and_aim_every_turret() {
        let content_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let m = crate::mods::Mod::load_dir(&content_dir).expect("content package loads");
        let catalog = crate::skirmish::Catalog::from_roots_with_mods(
            std::path::Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &[m],
        )
        .expect("synthetic catalog with content factions");
        let on = content_unit_assets_with(&catalog, &BTreeMap::new(), true);
        let off = content_unit_assets_with(&catalog, &BTreeMap::new(), false);
        let (on_lines, off_lines) = (motion_lines(&on), motion_lines(&off));
        assert!(on_lines.len() >= 190, "content units with render assets: {}", on_lines.len());
        let differ: Vec<String> = on_lines
            .iter()
            .zip(&off_lines)
            .filter(|(a, b)| a != b)
            .map(|(a, b)| format!("with name rules: {a}\nwithout:         {b}"))
            .collect();
        assert!(
            differ.is_empty() && on_lines.len() == off_lines.len(),
            "content units moving bones by name (declare them in Display.IdleLife):\n{}",
            differ.join("\n")
        );
        // Declared motion: the bulldozer rolls its 12 declared wheels and nothing moves its blade.
        let (_, dozer) = off.iter().find(|(id, _)| id == "RUSTBORN_BULLDOZER").expect("bulldozer assets");
        let rig = dozer.rig.as_ref().expect("bulldozer rig");
        assert_eq!(dozer.fx.motion_kind, MotionAnimKind::TrackedWheeled);
        assert_eq!(rig.controls.wheel_bones.len(), 12);
        let blade = rig.bones.iter().position(|b| b.name.eq_ignore_ascii_case("blade")).expect("blade bone");
        let c = &rig.controls;
        assert!(
            !c.spinner_bones.contains(&blade)
                && !c.wheel_bones.contains(&blade)
                && !c.door_bones.iter().any(|(b, _)| *b == blade)
                && !c.idle_bones.iter().any(|ib| ib.bone == blade),
            "the dozer blade must not move"
        );
        // Rotors spun by their clips: no rule spins them a second time.
        let (_, rotor) = off.iter().find(|(id, _)| id == "RUSTBORN_ROTOR").expect("rotor assets");
        assert!(rotor.rig.as_ref().is_some_and(|r| r.controls.spinner_bones.is_empty()));
        // Aim: every turret group of the Reef Titan slews, the cannon's on the sim cannon.
        let (_, titan) = off.iter().find(|(id, _)| id == "BLOOM_REEF_TITAN").expect("reef titan assets");
        let aim: Vec<(Option<&str>, Option<usize>)> =
            titan.fx.weapon_aim.iter().map(|w| (w.yaw_bone.as_deref(), w.sim_idx)).collect();
        assert_eq!(aim.iter().filter(|(y, _)| y.is_some()).count(), 3, "{aim:?}");
        let t = catalog.get("BLOOM_REEF_TITAN").expect("reef titan type");
        let cannon = t.weapons.iter().position(|w| w.label == "ReefCannon").expect("ReefCannon");
        assert!(aim.contains(&(Some("turret"), Some(cannon))), "{aim:?}");
        // No content weapon aims with its hull where the rig has a turret.
        for (id, a) in &off {
            let t = catalog.get(id).expect("asset type");
            if a.fx.weapon_aim.iter().any(|w| w.yaw_bone.is_some()) {
                for w in &t.weapons {
                    assert_ne!(w.turret_yaw_bone.as_deref(), Some("body"), "{id} {} aims with its hull", w.label);
                }
            }
        }
    }

    /// Phase 190: content land hover units (Lattice drones, Rustborn hopper) render with the
    /// hover model at their blueprint `Physics.Elevation` (they sat on the ground as land units).
    #[test]
    fn phase190_content_hover_units_render_as_hovers() {
        let content_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let m = crate::mods::Mod::load_dir(&content_dir).expect("content package loads");
        let catalog = crate::skirmish::Catalog::from_roots_with_mods(
            std::path::Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &[m],
        )
        .expect("synthetic catalog with content factions");
        let assets = content_unit_assets(&catalog, &BTreeMap::new());
        let mut hovers = 0;
        for (id, a) in &assets {
            let t = catalog.get(id).expect("asset type");
            if t.motion.motion_kind != crate::skirmish::MotionKind::Hover || t.role.is_structure() {
                continue;
            }
            hovers += 1;
            assert_eq!(a.fx.motion_kind, MotionAnimKind::HoverModel, "{id}");
            assert!((0.11..=0.5).contains(&a.hover_elevation), "{id} hover elevation {}", a.hover_elevation);
        }
        assert!(hovers >= 10, "content land hover units: {hovers}");
        let (_, hopper) = assets.iter().find(|(id, _)| id == "RUSTBORN_HOPPER").expect("hopper assets");
        assert_eq!(hopper.hover_elevation, 0.25);
    }

    /// Phase 188: the Clanker's `track_l` / `track_r` belts scroll; nothing else does.
    #[test]
    fn phase188_clanker_treads_scroll() {
        let content_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let m = crate::mods::Mod::load_dir(&content_dir).expect("content package loads");
        let catalog = crate::skirmish::Catalog::from_roots_with_mods(
            std::path::Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &[m],
        )
        .expect("synthetic catalog with content factions");
        let assets = content_unit_assets(&catalog, &BTreeMap::new());
        let (_, clanker) = assets.iter().find(|(id, _)| id == "RUSTBORN_CLANKER").expect("clanker assets");
        let rig = clanker.rig.as_ref().expect("clanker rig");
        let treads = &rig.controls.tread_bones;
        assert_eq!(treads.len(), 2, "one belt per side");
        assert_ne!(treads[0].side, treads[1].side);
        for t in treads {
            assert!(crate::content_look::is_tread_bone(&rig.bones[t.bone].name));
            // The belt's texel density along U (author script: 128 px per metre, whole periods).
            assert!((t.uv_per_unit - 0.25).abs() < 0.01, "uv per unit {}", t.uv_per_unit);
        }
        let pose = rig.bind_pose();
        let still = rig.palette_from_pose_ex(&pose, crate::sca::ProceduralPose::default());
        let rolled = rig
            .palette_from_pose_ex(&pose, crate::sca::ProceduralPose { tread_phase: [0.25, 0.5], ..Default::default() });
        for (i, (a, b)) in still.iter().zip(&rolled).enumerate() {
            assert_eq!(a[0][3], 0.0);
            let t = treads.iter().find(|t| t.bone == i);
            let want = t.map_or(0.0, |t| crate::content_look::tread_offset([0.25, 0.5][usize::from(t.side)]));
            assert_eq!(b[0][3], want, "bone {}", rig.bones[i].name);
        }
        // No other pilot carries tread bones.
        for (id, a) in &assets {
            if id != "RUSTBORN_CLANKER" {
                assert!(a.rig.as_ref().is_none_or(|r| r.controls.tread_bones.is_empty()), "{id}");
            }
        }
    }

    /// Phase 192: FA factories get no procedural door bones. FA plays a skeletal build/door
    /// motion only through blueprint clips (Cybran `AnimationBuild` work loops, the
    /// `AnimationFinishBuildLand` platform of URB0102 / UEB0102); every other FA factory is
    /// static while it produces (Phase 161). The Phase 61 name heuristic swung rings, pods,
    /// pads and the Cybran build arms (already clip-driven) by up to ~0.85 m on every
    /// production cycle — the pale, displaced sub-parts on producing Cybran / Aeon factories.
    /// Skipped without an FA install (CI), like the Phase 161 installed-data pin.
    #[test]
    fn phase192_fa_factories_have_no_procedural_doors() {
        let units_scd = crate::scd::gamedata_dir(&crate::scd::default_game_dir()).join("units.scd");
        if !units_scd.is_file() {
            eprintln!("skipping: no FA units.scd at {}", units_scd.display());
            return;
        }
        let game_dir = crate::scd::default_game_dir();
        let cat = crate::skirmish::Catalog::load(&game_dir).expect("catalog");
        let living = LivingBattlefield::load(Some(&game_dir), &cat);
        let mut factories = 0;
        for (id, utype) in &cat.types {
            if !utype.role.is_factory() || utype.ext.content_art.is_some() {
                continue;
            }
            factories += 1;
            let rig = living.asset(id).and_then(|a| a.rig.as_ref());
            if let Some(r) = rig {
                assert!(
                    r.controls.door_bones.is_empty(),
                    "{id}: FA factory must not get procedural door bones ({:?})",
                    r.controls.door_bones.iter().map(|(i, _)| r.bones[*i].name.as_str()).collect::<Vec<_>>()
                );
            }
        }
        assert!(factories >= 30, "expected the FA factory roster, got {factories}");
        // The clip-driven factories keep their FA clips (Cybran work loop, platform door).
        let urb0102 = living.asset("URB0102").and_then(|a| a.rig.as_ref()).expect("URB0102 rig");
        assert!(urb0102.work.is_some(), "URB0102 keeps its AnimationBuild work clip");
        assert!(urb0102.door.is_some(), "URB0102 keeps its AnimationFinishBuildLand platform clip");
        // Pose consequence: a fully "open door" changes nothing for a no-clip FA factory.
        for id in ["UAB0101", "UAB0201", "URB0101", "UEB0101", "XSB0101"] {
            let rig = living.asset(id).and_then(|a| a.rig.as_ref()).unwrap_or_else(|| panic!("{id} rig"));
            let pose = rig.bind_pose();
            let still = rig.palette_from_pose_ex(&pose, crate::sca::ProceduralPose::default());
            let open =
                rig.palette_from_pose_ex(&pose, crate::sca::ProceduralPose { door_open: 1.0, ..Default::default() });
            assert_eq!(still, open, "{id}: door_open must not deform an FA factory without a door clip");
        }
    }

    /// Phase 61 (SEB-25): every FA aircraft whose data carries a landing / take-off clip that
    /// binds to its skeleton resolves that clip in the rig. FA ships five (UEA0104, UEA0107,
    /// URA0104, URA0107, URA0401); XEA0306 names UEA0104's clip, which binds no bone of its
    /// own skeleton, so FA shows nothing there either.
    #[test]
    fn every_fa_aircraft_with_landing_data_resolves_its_gear_clip() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return;
        }
        let rep = compute_anim_coverage(&game_dir).unwrap();
        let mut expected: Vec<&str> =
            rep.units.iter().filter(|u| u.fa_gear_clip_expected).map(|u| u.id.as_str()).collect();
        let mut resolved: Vec<&str> =
            rep.units.iter().filter(|u| u.is_air && u.has_gear_clip).map(|u| u.id.as_str()).collect();
        expected.sort_unstable();
        resolved.sort_unstable();
        assert_eq!(expected, resolved, "an FA landing clip is not played by the rig");
        assert_eq!(expected.len(), 5, "FA ships five aircraft with landing clips: {expected:?}");
    }

    /// Clip time of the gear layer at the ends of the gear travel: landed = the gear-down end of
    /// the clip, airborne = the stowed end, for each clip layout FA uses.
    #[test]
    fn gear_clip_phase_at_landed_and_airborne_ends() {
        use crate::clip_moments::{GearClip, gear_clip};
        // `t` = fraction of the clip; land clip: 0 stowed .. 1 down; take-off clip (and the reversed
        // one UEA0104 names as its land clip): 0 down .. 1 stowed.
        let down = |c: Option<GearClip>, rev: Option<bool>| match c {
            Some(GearClip::Land(t)) if rev == Some(true) => 1.0 - t,
            Some(GearClip::Land(t)) => t,
            Some(GearClip::TakeOff(t)) => 1.0 - t,
            None => f32::NAN,
        };
        // (land_rev, has_takeoff): URA0104-like, land-only, UEA0104 (reversed take-off clip), take-off-only.
        for (rev, tk) in [(Some(false), true), (Some(false), false), (Some(true), true), (None, true)] {
            for rising in [false, true] {
                assert!((down(gear_clip(1.0, rising, rev, tk), rev) - 1.0).abs() < 1e-6, "{rev:?} {tk} landed");
                assert!(down(gear_clip(0.0, rising, rev, tk), rev).abs() < 1e-6, "{rev:?} {tk} airborne");
            }
            // Gear travel is monotonic: more deploy = more down.
            let a = down(gear_clip(0.3, false, rev, tk), rev);
            let b = down(gear_clip(0.7, false, rev, tk), rev);
            assert!(a < b, "{rev:?} {tk}: {a} < {b}");
        }
        // Descending plays the land clip, climbing the take-off clip when both exist.
        assert!(matches!(gear_clip(0.5, false, Some(false), true), Some(GearClip::Land(_))));
        assert!(matches!(gear_clip(0.5, true, Some(false), true), Some(GearClip::TakeOff(_))));
    }
}
