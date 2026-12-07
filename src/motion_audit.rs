//! Phase 151: motion & animation feel audit (`farust motion-audit`).
//!
//! Every mobile roster unit of each faction drives a scripted course in its own small world:
//! three queued legs (straight, 90° left, 90° left: a U) from rest to rest, then a fresh order
//! straight back (a 180° turn from rest). An enemy structure stands inside the U so armed units
//! fire while their hull turns. Real render frames are built with
//! [`crate::play::build_skirmish_render_frame`] at three frames per sim tick (30 fps) with the
//! camera on the unit, and four numbers are read off what is drawn:
//!
//! * **foot slide** (units with a walk clip): the lowest rendered vertex of one frame is a
//!   planted foot; how far that same vertex moves over the ground by the next frame, summed and
//!   divided by the distance the unit travelled (0 = feet planted, 1 = feet glide with the body);
//! * **heading jerk**: the largest frame-to-frame change of the drawn yaw rate, as a fraction of
//!   the blueprint turn rate (`<= 1`: the hull never gains or loses more than one blueprint turn
//!   rate within a frame; snaps read far above 1), plus the peak drawn yaw rate against it;
//! * **speed overshoot**: peak ground speed over `MaxSpeed`, and the peak per-tick deceleration
//!   against `MaxBrake` (a dead stop from cruise reads `10 x speed / brake`);
//! * **turret lag** (turreted units that fire): the angle between the drawn barrel and the sim
//!   turret on every frame a shot leaves, and whether a mobile turret is back at rest after it
//!   disengages.
//!
//! A per-faction group move (up to nine land units in a 3 x 3 block) adds collision jitter
//! (velocity reversals per unit) and formation shape error (RMS drift of each member's offset
//! from the group centre while the block travels).
//!
//! Render-side only: the sim is stepped as in play; nothing here changes it.

use std::collections::BTreeMap;
use std::path::Path;

use crate::camera::OrbitCamera;
use crate::flowfield::NavDomain;
use crate::play::{PlaySession, UnitMeshCache, sample_terrain_y};
use crate::scmap::{ScMap, WaterInfo};
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Catalog, Command, MapContext, MotionKind, Role, Skirmish, UnitId, UnitType};

/// Foot slide tolerance: the shipped walk rate slides the planted foot at most this fraction of
/// the body's travel more than the best constant stride for the clip (0.7x..1.4x) does (about
/// the change between neighbouring stride samples); what remains at the best stride is in the
/// authored clip itself.
pub const FOOT_SLIDE_MAX: f32 = 0.08;
/// Stride scales tried for the best-case foot slide.
const STRIDE_SCALES: [f32; 5] = [0.7, 0.85, 1.0, 1.2, 1.4];
/// Heading jerk tolerance: the yaw rate changes by at most a full reversal of the blueprint turn
/// rate within one frame (FA's `TurnRate` is a rate limit without angular acceleration, so a
/// turn-rate-limited hull can swing from full left to full right between ticks; a snap reads
/// far above), plus the sim's integer turn-rate rounding.
pub const HEADING_JERK_MAX: f32 = 2.05;
/// Drawn yaw rate at most this much above the blueprint turn rate.
pub const TURN_RATIO_MAX: f32 = 1.10;
/// Peak ground speed at most this fraction above `MaxSpeed`.
pub const SPEED_OVERSHOOT_MAX: f32 = 0.05;
/// Peak deceleration at most this much above `MaxBrake` (sim integer rounding).
pub const BRAKE_RATIO_MAX: f32 = 1.25;
/// Drawn barrel within this many degrees of the sim turret when a shot leaves.
pub const TURRET_LAG_MAX_DEG: f32 = 3.0;
/// Group move: velocity reversals per member at most this many.
pub const JITTER_MAX: f32 = 1.0;

/// A foot is on the ground while within this height of the lowest animated vertex.
const FOOT_CONTACT: f32 = 0.03;
/// Frames drawn per sim tick (30 fps at the 10 Hz sim).
const FRAMES_PER_TICK: usize = 3;
/// Edge of the audit maps (world units).
const MAP: u32 = 256;
const BASE_Y: f32 = 40.0;
/// Water surface of the sea map (the sea floor is 12 below it, the island at `BASE_Y`).
const SEA_LEVEL: f32 = 36.0;
const ISLAND_R: f32 = 8.0;
/// A turret counts as engaged this long after the unit's last shot (the FA-style hold before
/// a mobile turret returns to rest).
const REST_AFTER_TICKS: u64 = 40;
/// Longest scripted run (ticks).
const MAX_TICKS: u64 = 1_400;

/// One audited unit type.
#[derive(Debug, Clone, Default)]
pub struct MotionRow {
    pub id: String,
    pub faction: String,
    pub kind: &'static str,
    /// Blueprint top speed (world units / s).
    pub max_speed: f32,
    pub foot_slide: Option<f32>,
    /// Lowest foot slide over walk strides scaled 0.7x..1.4x: what the authored clip allows.
    pub foot_slide_best: Option<f32>,
    /// The walk clip's own slip (authored, played at its stride): the renderer is judged on
    /// what it adds to it.
    pub clip_slip: Option<f32>,
    pub heading_jerk: f32,
    pub turn_ratio: f32,
    pub speed_overshoot: f32,
    /// `None` for fixed-wing aircraft (they never stop).
    pub brake_ratio: Option<f32>,
    pub turret_lag_deg: Option<f32>,
    /// Mobile turret back at rest after disengaging (`None`: never engaged / structure).
    pub turret_rest: Option<bool>,
    /// The rig plays an idle clip at rest.
    pub idle_clip: bool,
    /// Ticks the course took (`MAX_TICKS` = did not finish).
    pub ticks: u64,
}

impl MotionRow {
    pub fn fails(&self) -> Vec<&'static str> {
        let mut f = Vec::new();
        if let (Some(v), Some(best)) = (self.foot_slide, self.foot_slide_best)
            && v - best > FOOT_SLIDE_MAX
        {
            f.push("foot-slide");
        }
        if self.heading_jerk > HEADING_JERK_MAX {
            f.push("heading-jerk");
        }
        if self.turn_ratio > TURN_RATIO_MAX {
            f.push("turn-rate");
        }
        if self.speed_overshoot > SPEED_OVERSHOOT_MAX {
            f.push("overshoot");
        }
        if self.brake_ratio.is_some_and(|v| v > BRAKE_RATIO_MAX) {
            f.push("brake");
        }
        if self.turret_lag_deg.is_some_and(|v| v > TURRET_LAG_MAX_DEG) {
            f.push("turret-lag");
        }
        if self.turret_rest == Some(false) {
            f.push("turret-rest");
        }
        f
    }
}

/// The per-faction group move.
#[derive(Debug, Clone, Default)]
pub struct GroupRow {
    pub faction: String,
    pub members: usize,
    /// Velocity reversals per member (collision jitter).
    pub jitter: f32,
    /// Peak member speed over its own `MaxSpeed` (pushes).
    pub overshoot: f32,
    /// RMS drift of the members' offsets from the group centre while travelling (world units).
    pub shape_rms: f32,
    /// Initial RMS distance of the members from the group centre (scale for `shape_rms`).
    pub spread: f32,
}

impl GroupRow {
    pub fn fails(&self) -> Vec<&'static str> {
        let mut f = Vec::new();
        if self.jitter > JITTER_MAX {
            f.push("jitter");
        }
        if self.overshoot > SPEED_OVERSHOOT_MAX {
            f.push("push-overshoot");
        }
        if self.shape_rms > 0.25 * self.spread.max(1.0) {
            f.push("shape");
        }
        f
    }
}

/// Synthetic audit map: flat land at `BASE_Y`, or (`sea`) open water with a central island.
pub fn audit_scmap(sea: bool) -> ScMap {
    let mut m = crate::ground_audit::synthetic_scmap(0.0);
    let n = MAP;
    let stride = n as usize + 1;
    let scale = 1.0 / 128.0;
    let land = (BASE_Y / scale).round() as u16;
    let floor = ((SEA_LEVEL - 12.0) / scale).round() as u16;
    let c = n as f32 * 0.5;
    let mut hm = vec![land; stride * stride];
    if sea {
        for z in 0..stride {
            for x in 0..stride {
                let d = (x as f32 - c).hypot(z as f32 - c);
                let corner = (x as f32 - (n as f32 - 12.0)).hypot(z as f32 - (n as f32 - 12.0));
                if d > ISLAND_R && corner > ISLAND_R {
                    hm[z * stride + x] = floor;
                }
            }
        }
    }
    m.map_width = n as f32;
    m.map_height = n as f32;
    m.heightmap_width = n;
    m.heightmap_height = n;
    m.height_scale = scale;
    m.heightmap = hm;
    m.water = if sea {
        WaterInfo { has_water: true, elevation: SEA_LEVEL, elevation_deep: SEA_LEVEL - 8.0, elevation_abyss: 0.0 }
    } else {
        WaterInfo { has_water: false, elevation: 0.0, elevation_deep: 0.0, elevation_abyss: 0.0 }
    };
    m
}

fn map_context(scmap: &ScMap) -> MapContext {
    let (grid, naval_grid, amphib_grid) =
        crate::flowfield::build_domain_grids(scmap, crate::skirmish::GRID_STEP, crate::skirmish::GRID_MAX_SLOPE_MILLI);
    let n = MAP as i64 * SCALE;
    MapContext {
        map_id: "motion-audit".into(),
        map_name: "motion-audit".into(),
        scmap: scmap.clone(),
        grid,
        naval_grid,
        amphib_grid,
        size: (n, n),
        starts: vec![("ARMY_1".into(), (8 * SCALE, 8 * SCALE)), ("ARMY_2".into(), (n - 8 * SCALE, n - 8 * SCALE))],
        mass_points: vec![],
        hydro_points: vec![],
        has_water: scmap.water.has_water,
        props: vec![],
        markers: BTreeMap::new(),
        areas: BTreeMap::new(),
        script_info: None,
    }
}

fn new_world(catalog: &Catalog, map: &MapContext, faction: usize) -> Option<Skirmish> {
    let other = (faction + 1) % catalog.factions.len().max(1);
    let mut w = Skirmish::new(
        catalog.clone(),
        map.grid.clone(),
        map.size,
        vec![],
        &[
            ArmySetup { name: "A".into(), faction, start: map.starts[0].1, team: 0 },
            ArmySetup { name: "B".into(), faction: other, start: map.starts[1].1, team: 1 },
        ],
        151,
    )
    .ok()?;
    w.attach_map(map);
    // Sandbox: the match never ends when a target falls (a won match freezes the sim).
    w.set_victory_condition(crate::skirmish::VictoryCondition::Sandbox);
    Some(w)
}

/// The kind label of a unit type as the renderer moves it.
fn kind_of(t: &UnitType, meshes: &UnitMeshCache, has_walk: bool) -> &'static str {
    match t.domain {
        NavDomain::Air if t.motion.winged => "air-wing",
        NavDomain::Air => "air-vtol",
        NavDomain::Naval => "naval",
        _ if t.motion.motion_kind == MotionKind::Hover || meshes.living.is_hover_model(&t.id) => "hover",
        _ if has_walk => "walker",
        NavDomain::Amphibious => "amphib",
        _ => "vehicle",
    }
}

/// An enemy structure without weapons (factory first) to fire at.
fn dummy_type(catalog: &Catalog, faction: usize, naval: bool) -> Option<String> {
    let roster = catalog.faction_roster(faction);
    let pick = |want: Role| {
        roster
            .iter()
            .filter(|t| t.role == want && t.weapons.is_empty() && t.domain != NavDomain::Naval)
            .max_by_key(|t| t.max_hp)
            .map(|t| t.id.clone())
    };
    let _ = naval;
    pick(Role::Factory).or_else(|| pick(Role::Generator)).or_else(|| {
        roster.iter().filter(|t| t.role.is_structure() && t.weapons.is_empty()).map(|t| t.id.clone()).next()
    })
}

fn wrap(a: f32) -> f32 {
    crate::sca::wrap_angle_pi(a)
}

/// Blueprint turn rate of `t` (rad / s).
fn turn_rate(t: &UnitType) -> f32 {
    t.motion.turn_rate_mrad.max(t.motion.combat_turn_mrad).max(1) as f32 * crate::sim::TICK_HZ as f32 / 1000.0
}

/// Per-tick speed quantities of `t` in world units / s and / s².
fn per_s(v_per_tick: i64) -> f32 {
    v_per_tick as f32 * crate::sim::TICK_HZ as f32 / SCALE as f32
}
fn per_s2(a_per_tick: i64) -> f32 {
    a_per_tick as f32 * (crate::sim::TICK_HZ * crate::sim::TICK_HZ) as f32 / SCALE as f32
}

/// `(template, world)` positions of the drawn mesh vertices of unit `uid` this frame (bone
/// palette applied like the vertex shader, then the instance); `None` when the frame has no
/// mesh record for it.
fn posed_vertices(
    batches: &crate::gpu_cull::UnitDrawList,
    sess: &PlaySession,
    meshes: &UnitMeshCache,
    uid: UnitId,
) -> Option<Vec<([f32; 3], [f32; 3])>> {
    let u = sess.world.unit(uid)?;
    let is_unit_key =
        |r: &&crate::gpu_cull::CullRecord| batches.keys.get(r.lod[0] as usize).is_some_and(|k| *k == u.type_id);
    let rec = batches.records.iter().find(is_unit_key)?;
    let inst = &rec.inst;
    let palette = meshes.living.palette_snapshot();
    let mesh = meshes.mesh_for(&u.type_id, u.role);
    let posed = inst.extra[0] >= 0.5;
    let base = (inst.extra[0] - 0.75).max(0.0) as usize;
    Some(
        mesh.positions
            .iter()
            .enumerate()
            .map(|(vi, &p)| {
                let lp = if posed {
                    let b = base + (meshes.living.vertex_bone(&u.type_id, vi).max(0.0) + 0.5) as usize;
                    palette.get(b).map_or(p, |m| crate::sca::skin_point(m, p))
                } else {
                    p
                };
                (
                    lp,
                    [
                        inst.row0[0] * lp[0] + inst.row0[1] * lp[1] + inst.row0[2] * lp[2] + inst.row0[3],
                        inst.row1[0] * lp[0] + inst.row1[1] * lp[1] + inst.row1[2] * lp[2] + inst.row1[3],
                        inst.row2[0] * lp[0] + inst.row2[1] * lp[1] + inst.row2[2] * lp[2] + inst.row2[3],
                    ],
                )
            })
            .collect(),
    )
}

/// Runs the scripted course of `t` and measures it.
fn run_unit(
    catalog: &Catalog,
    meshes: &UnitMeshCache,
    maps: &[MapContext; 2],
    faction: usize,
    t: &UnitType,
) -> Option<MotionRow> {
    let naval = t.domain == NavDomain::Naval;
    let map = &maps[usize::from(naval)];
    let mut w = new_world(catalog, map, faction)?;
    let other = (faction + 1) % catalog.factions.len().max(1);
    let max_v = per_s(t.speed_per_tick).max(0.1);
    let leg = (max_v * 12.0).clamp(20.0, 60.0);
    let side = (leg * 0.5).max(24.0);
    let c = MAP as f32 * 0.5;
    let start = (c - leg * 0.5, c - side * 0.5);
    let q = |v: f32| (v * SCALE as f32).round() as i64;
    let uid = w.spawn_unit(0, &t.id, (q(start.0), q(start.1)))?;
    if let Some(d) = dummy_type(catalog, other, naval) {
        let _ = w.spawn_unit(1, &d, (q(c), q(c)));
        // A second one out of reach (on the corner island at sea) keeps the match running
        // when the first falls.
        let _ = w.spawn_unit(1, &d, (q(MAP as f32 - 12.0), q(MAP as f32 - 12.0)));
    }
    let legs = [(start.0 + leg, start.1), (start.0 + leg, start.1 + side), (start.0, start.1 + side)];
    for (i, &(x, z)) in legs.iter().enumerate() {
        w.issue(0, Command::Move { units: vec![uid], x: q(x), y: q(z), queue: i > 0 });
    }
    let reverse = (start.0 + leg * 0.4, start.1 + side);

    let mut sess = PlaySession::new(w, 0, false, 1);
    sess.selected.clear();
    sess.fog_of_war = false;
    let scmap = &map.scmap;
    let mut cam = OrbitCamera::for_map(MAP as f32, MAP as f32, BASE_Y, 16.0 / 9.0);
    cam.distance = 60.0;
    cam.pitch = 0.9;

    let turn = turn_rate(t);
    let accel = per_s2(t.motion.accel_per_tick.max(1));
    let brake = per_s2(t.motion.brake_per_tick.max(1));
    let winged = t.domain == NavDomain::Air && t.motion.winged;
    let frame_dt = 1.0 / (crate::sim::TICK_HZ as f32 * FRAMES_PER_TICK as f32);

    let mut row = MotionRow {
        id: t.id.clone(),
        kind: "",
        max_speed: max_v,
        brake_ratio: (!winged).then_some(0.0),
        ..Default::default()
    };
    let mut phase = 0u8; // 0: U course, 1: settle, 2: reverse, 3: final settle
    let mut still = 0u32;
    let mut prev_yaw: Option<f32> = None;
    let mut prev_rate: Option<f32> = None;
    let mut prev_tick_pos: Option<(f32, f32)> = None;
    let mut prev_v: Option<(f32, (f32, f32))> = None;
    let (mut slip_sum, mut travel_sum) = (0.0f32, 0.0f32);
    #[allow(clippy::type_complexity)]
    let mut prev_feet: Option<(Vec<([f32; 3], [f32; 3])>, Option<usize>, [f32; 2])> = None;
    let mut has_walk = false;
    let mut lag_max: Option<f32> = None;
    let mut last_engaged_tick: Option<u64> = None;
    let mut rest_seen = false;
    let mut last_shot_seen: Option<u64> = None;
    let mut _accel_peak = 0.0f32;
    let trace = std::env::var_os("FARUST_MOTION_TRACE").is_some();
    let mut hold_from: Option<u64> = None;
    // Hold, then half a turn at the slowest turret speed, plus a second.
    let slowest = t.weapons.iter().map(|w| w.turret_yaw_speed).filter(|&s| s > 0).min().unwrap_or(1_000);
    let rest_wait = REST_AFTER_TICKS + (3_142 / slowest.max(1)) as u64 + 10;
    let feet = meshes.living.walk_foot_bones(&t.id).to_vec();
    for _ in 0..MAX_TICKS {
        sess.interp.borrow_mut().capture_before_step(&sess.world);
        sess.world.step();
        sess.interp.borrow_mut().sync_world(&sess.world);
        let tick = sess.world.tick();
        let Some(u) = sess.world.unit(uid) else { break };
        // Per-tick sim speed / acceleration (what the interpolated frames draw).
        let p = (u.pos.x as f32 / SCALE as f32, u.pos.y as f32 / SCALE as f32);
        if let Some(pp) = prev_tick_pos {
            let d = (p.0 - pp.0, p.1 - pp.1);
            let v = d.0.hypot(d.1) * crate::sim::TICK_HZ as f32;
            row.speed_overshoot = row.speed_overshoot.max(v / max_v - 1.0);
            if let Some((pv, pd)) = prev_v {
                // Braking along straight travel (a corner inside a tick shortens the chord, not
                // the speed); stopping from motion always counts.
                let straight = v < 1e-3
                    || pv < 1e-3
                    || (d.0 * pd.0 + d.1 * pd.1) / (d.0.hypot(d.1) * pd.0.hypot(pd.1)).max(1e-9) > 0.999;
                let a = (v - pv) * crate::sim::TICK_HZ as f32;
                if let Some(b) = row.brake_ratio.as_mut()
                    && a < 0.0
                    && straight
                {
                    *b = b.max(-a / brake);
                }
                _accel_peak = _accel_peak.max(a / accel);
            }
            prev_v = Some((v, d));
        }
        prev_tick_pos = Some(p);
        let fresh_shot = u.last_shot.is_some_and(|(_, st)| last_shot_seen.is_none_or(|s| st > s));
        if let Some((_, st)) = u.last_shot {
            last_shot_seen = Some(st);
        }

        for k in 1..=FRAMES_PER_TICK {
            sess.interp.borrow_mut().set_alpha(k as f32 / FRAMES_PER_TICK as f32);
            let Some(u) = sess.world.unit(uid) else { break };
            let vis = sess.interp.borrow().unit_visual(u);
            cam.target = [vis.xz[0], sample_terrain_y(scmap, vis.xz[0], vis.xz[1]), vis.xz[1]];
            let (batches, _) = crate::play::build_skirmish_render_frame(&sess, scmap, meshes, &cam);
            let Some(probe) = meshes.living.motion_probe(uid) else { continue };
            row.idle_clip |= probe.idle_clip;
            row.clip_slip = row.clip_slip.or(probe.clip_slip);
            // Heading: drawn yaw rate and its change per frame.
            let yaw = probe.hull_yaw;
            if trace {
                eprintln!(
                    "trace {tick}.{k} pos {:.2},{:.2} yaw {:.3} aim {:.3} tgt {:?} walk {} orders {} cur {}",
                    vis.xz[0],
                    vis.xz[1],
                    yaw,
                    probe.aim_yaw,
                    probe.aim_target,
                    probe.walking,
                    u.orders.len(),
                    u.cur_speed
                );
            }
            if let Some(py) = prev_yaw {
                let rate = wrap(yaw - py) / frame_dt;
                row.turn_ratio = row.turn_ratio.max(rate.abs() / turn);
                if let Some(pr) = prev_rate {
                    row.heading_jerk = row.heading_jerk.max((rate - pr).abs() / turn);
                }
                prev_rate = Some(rate);
            }
            prev_yaw = Some(yaw);
            // Turret: drawn barrel vs sim turret when a shot leaves; rest after disengaging.
            if probe.has_turret && u.weapons.iter().any(|ws| ws.turret_yaw_speed > 0) {
                if u.last_shot.is_some_and(|(_, st)| st + REST_AFTER_TICKS >= tick) {
                    last_engaged_tick = Some(tick);
                    if fresh_shot && k == FRAMES_PER_TICK {
                        let lag = wrap(probe.aim_yaw + yaw - vis.turret_yaw).abs().to_degrees();
                        lag_max = Some(lag_max.map_or(lag, |m: f32| m.max(lag)));
                    }
                }
                if last_engaged_tick.is_some() {
                    rest_seen = probe.aim_yaw.abs() < 2f32.to_radians();
                }
            }
            // Feet: the previous frame's lowest animated vertex (a planted foot) vs where it is
            // now, counted while it is still on the ground.
            if probe.walking {
                has_walk = true;
                if let Some(verts) = posed_vertices(&batches, &sess, meshes, uid) {
                    if let Some((pv, pi, pc)) = &prev_feet
                        && pv.len() == verts.len()
                    {
                        // Foot vertices: on the bones the walk clip moves across the body (a rigid
                        // vertex under the body is not a foot).
                        let moved = |i: usize| {
                            feet.is_empty() || feet.binary_search(&(meshes.living.vertex_bone(&t.id, i) as u32)).is_ok()
                        };
                        let floor =
                            (0..verts.len()).filter(|&i| moved(i)).map(|i| verts[i].1[1]).fold(f32::INFINITY, f32::min);
                        let travel = (vis.xz[0] - pc[0]).hypot(vis.xz[1] - pc[1]);
                        if trace {
                            let n_moved = (0..verts.len()).filter(|&i| moved(i)).count();
                            eprintln!(
                                "feet {tick}.{k} prev_lowest {pi:?} moved {n_moved}/{} floor {floor:.3} travel {travel:.4} walk_t {:.4} tmpl {:?} y {:?}",
                                verts.len(),
                                probe.walk_t,
                                pi.map(|i| (pv[i].0, verts[i].0)),
                                pi.map(|i| (verts[i].1[1], pv[i].1, verts[i].1))
                            );
                        }
                        if let Some(i) = *pi
                            && travel >= 0.25 * max_v * frame_dt
                            && verts[i].1[1] - floor <= FOOT_CONTACT
                        {
                            let (a, b) = (pv[i].1, verts[i].1);
                            slip_sum += (b[0] - a[0]).hypot(b[2] - a[2]);
                            travel_sum += travel;
                        }
                        let lowest = (0..verts.len())
                            .filter(|&i| moved(i))
                            .min_by(|&a, &b| verts[a].1[1].total_cmp(&verts[b].1[1]))
                            .or_else(|| (0..verts.len()).min_by(|&a, &b| verts[a].1[1].total_cmp(&verts[b].1[1])));
                        prev_feet = Some((verts, lowest, vis.xz));
                    } else {
                        let lowest = (0..verts.len())
                            .filter(|&i| {
                                feet.is_empty()
                                    || feet.binary_search(&(meshes.living.vertex_bone(&t.id, i) as u32)).is_ok()
                            })
                            .min_by(|&a, &b| verts[a].1[1].total_cmp(&verts[b].1[1]));
                        prev_feet = Some((verts, lowest, vis.xz));
                    }
                }
            } else {
                prev_feet = None;
            }
        }

        // Script: U course -> stop -> 180° reverse from rest -> stop.
        let Some(u) = sess.world.unit(uid) else { break };
        let idle = u.orders.is_empty() && u.cur_speed == 0;
        still = if idle { still + 1 } else { 0 };
        match phase {
            0 | 2 if u.orders.is_empty() => phase += 1,
            1 if still >= 10 || (winged && tick > 60) => {
                sess.world.issue(0, Command::Move { units: vec![uid], x: q(reverse.0), y: q(reverse.1), queue: false });
                phase = 2;
            }
            // Hold fire: the turret must come back to rest.
            3 if still >= 10 || winged => {
                sess.world
                    .issue(0, Command::SetFireState { units: vec![uid], state: crate::skirmish::FireState::HoldFire });
                hold_from = Some(tick);
                phase = 4;
            }
            4 if hold_from.is_some_and(|h| tick >= h + rest_wait) => {
                row.ticks = tick;
                break;
            }
            _ => {}
        }
        row.ticks = tick;
    }
    if travel_sum > 1.0 {
        row.foot_slide = Some(slip_sum / travel_sum);
    }
    row.turret_lag_deg = lag_max;
    // Held fire at the end: a turret that fired must be back at rest by the end of the wait.
    if last_engaged_tick.is_some() && hold_from.is_some() && !t.role.is_structure() {
        row.turret_rest = Some(rest_seen);
    }
    row.kind = kind_of(t, meshes, has_walk);
    Some(row)
}

/// The per-faction group move: up to nine land units in a 3 x 3 block, one move order.
fn run_group(catalog: &Catalog, meshes: &UnitMeshCache, map: &MapContext, faction: usize) -> Option<GroupRow> {
    let roster = catalog.faction_roster(faction);
    let mut members: Vec<&UnitType> = roster
        .iter()
        .copied()
        .filter(|t| {
            t.domain == NavDomain::Land
                && !t.role.is_structure()
                && t.speed_per_tick > 0
                && matches!(t.role, Role::Mobile | Role::AntiAir)
                && t.tier <= 2
        })
        .collect();
    members.sort_by_key(|t| (t.tier, t.id.clone()));
    members.truncate(9);
    if members.len() < 2 {
        return None;
    }
    let mut w = new_world(catalog, map, faction)?;
    let q = |v: f32| (v * SCALE as f32).round() as i64;
    let spacing = 6.0;
    let c = MAP as f32 * 0.5;
    let mut ids = Vec::new();
    for (i, t) in members.iter().enumerate() {
        let (r, col) = ((i / 3) as f32, (i % 3) as f32);
        let p = (40.0 - r * spacing, c + (col - 1.0) * spacing);
        if let Some(id) = w.spawn_unit(0, &t.id, (q(p.0), q(p.1))) {
            ids.push((id, per_s(t.speed_per_tick).max(0.1)));
        }
    }
    let goal = (c + 80.0, c);
    w.issue(0, Command::Move { units: ids.iter().map(|x| x.0).collect(), x: q(goal.0), y: q(goal.1), queue: false });
    let mut sess = PlaySession::new(w, 0, false, 1);
    let _ = meshes;
    let pos_of =
        |w: &Skirmish, id: UnitId| w.unit(id).map(|u| (u.pos.x as f32 / SCALE as f32, u.pos.y as f32 / SCALE as f32));
    let start: Vec<(f32, f32)> = ids.iter().filter_map(|&(id, _)| pos_of(&sess.world, id)).collect();
    let centre = |ps: &[(f32, f32)]| {
        let n = ps.len().max(1) as f32;
        (ps.iter().map(|p| p.0).sum::<f32>() / n, ps.iter().map(|p| p.1).sum::<f32>() / n)
    };
    let c0 = centre(&start);
    let travel = (goal.0 - c0.0).max(1.0);
    let mut prev: Vec<Option<(f32, f32)>> = start.iter().map(|&p| Some(p)).collect();
    let mut prev_v: Vec<Option<(f32, f32)>> = vec![None; ids.len()];
    let mut reversals = 0usize;
    let mut overshoot = 0.0f32;
    let mut reference: Option<Vec<(f32, f32)>> = None;
    let (mut drift_sq, mut drift_n) = (0.0f32, 0usize);
    let mut quiet = 0u32;
    for _ in 0..MAX_TICKS {
        sess.world.step();
        let now: Vec<Option<(f32, f32)>> = ids.iter().map(|&(id, _)| pos_of(&sess.world, id)).collect();
        for (i, &(_, vmax)) in ids.iter().enumerate() {
            let (Some(a), Some(b)) = (prev[i], now[i]) else { continue };
            let v = ((b.0 - a.0) * crate::sim::TICK_HZ as f32, (b.1 - a.1) * crate::sim::TICK_HZ as f32);
            let s = v.0.hypot(v.1);
            overshoot = overshoot.max(s / vmax - 1.0);
            if let Some(pv) = prev_v[i]
                && s > 0.05
                && pv.0.hypot(pv.1) > 0.05
                && v.0 * pv.0 + v.1 * pv.1 < 0.0
            {
                reversals += 1;
            }
            prev_v[i] = (s > 0.05).then_some(v);
        }
        let live: Vec<(f32, f32)> = now.iter().flatten().copied().collect();
        if live.len() == ids.len() {
            let cn = centre(&live);
            let done = (cn.0 - c0.0) / travel;
            let offs: Vec<(f32, f32)> = live.iter().map(|p| (p.0 - cn.0, p.1 - cn.1)).collect();
            if reference.is_none() && done >= 0.25 {
                reference = Some(offs.clone());
            } else if let Some(r) = &reference
                && done <= 0.85
            {
                if std::env::var_os("FARUST_MOTION_TRACE").is_some() {
                    let d: Vec<String> = offs
                        .iter()
                        .zip(r)
                        .zip(&ids)
                        .map(|((o, ro), (id, _))| {
                            let ty = sess.world.unit(*id).map_or("", |u| u.type_id.as_str());
                            format!("{ty}:{:.1}", (o.0 - ro.0).hypot(o.1 - ro.1))
                        })
                        .collect();
                    eprintln!("group {:.2} {}", done, d.join(" "));
                }
                for (o, ro) in offs.iter().zip(r) {
                    drift_sq += (o.0 - ro.0).powi(2) + (o.1 - ro.1).powi(2);
                    drift_n += 1;
                }
            }
        }
        let moving = sess.world.units().filter(|u| u.army == 0).any(|u| !u.orders.is_empty() || u.cur_speed > 0);
        quiet = if moving { 0 } else { quiet + 1 };
        prev = now;
        if quiet > 30 {
            break;
        }
    }
    let spread = {
        let n = start.len().max(1) as f32;
        (start.iter().map(|p| (p.0 - c0.0).powi(2) + (p.1 - c0.1).powi(2)).sum::<f32>() / n).sqrt()
    };
    Some(GroupRow {
        faction: catalog.factions[faction].key.clone(),
        members: ids.len(),
        jitter: reversals as f32 / ids.len().max(1) as f32,
        overshoot: overshoot.max(0.0),
        shape_rms: if drift_n > 0 { (drift_sq / drift_n as f32).sqrt() } else { 0.0 },
        spread,
    })
}

/// Audits every faction (or only `only`, a faction key prefix; `unit`, one id).
pub fn audit(
    game_dir: Option<&Path>,
    catalog: &Catalog,
    only: Option<&str>,
    unit: Option<&str>,
    groups_only: bool,
) -> (Vec<MotionRow>, Vec<GroupRow>) {
    let meshes = UnitMeshCache::load(game_dir, catalog);
    let maps = [map_context(&audit_scmap(false)), map_context(&audit_scmap(true))];
    let mut rows = Vec::new();
    let mut groups = Vec::new();
    for (fi, f) in catalog.factions.iter().enumerate() {
        if only.is_some_and(|o| !f.key.to_ascii_lowercase().starts_with(&o.to_ascii_lowercase())) {
            continue;
        }
        let types: Vec<&UnitType> = catalog
            .faction_roster(fi)
            .into_iter()
            .filter(|t| !t.role.is_structure() && t.speed_per_tick > 0)
            .filter(|t| unit.is_none_or(|u| t.id.eq_ignore_ascii_case(u)))
            .collect();
        if types.is_empty() {
            continue;
        }
        for t in types.into_iter().filter(|_| !groups_only) {
            if let Some(mut r) = run_unit(catalog, &meshes, &maps, fi, t) {
                r.faction = f.key.clone();
                // Judged only where the clip plants a foot (not hovering walkers).
                if r.foot_slide.is_some() && r.clip_slip.is_some() {
                    let mut best = r.foot_slide;
                    for s in STRIDE_SCALES {
                        crate::sca::WALK_STRIDE_SCALE.store(s.to_bits(), std::sync::atomic::Ordering::Relaxed);
                        let v = run_unit(catalog, &meshes, &maps, fi, t).and_then(|x| x.foot_slide);
                        best = match (best, v) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (a, b) => a.or(b),
                        };
                    }
                    crate::sca::WALK_STRIDE_SCALE.store(1.0f32.to_bits(), std::sync::atomic::Ordering::Relaxed);
                    r.foot_slide_best = best;
                }
                rows.push(r);
            }
        }
        if unit.is_none()
            && let Some(g) = run_group(catalog, &meshes, &maps[0], fi)
        {
            groups.push(g);
        }
    }
    (rows, groups)
}

/// Per-faction summary of [`MotionRow`]s.
#[derive(Debug, Clone, Default)]
pub struct FactionMotion {
    pub faction: String,
    pub units: usize,
    pub walkers: usize,
    pub foot_slide_max: f32,
    pub foot_slide_mean: f32,
    pub heading_jerk_max: f32,
    pub turn_ratio_max: f32,
    pub overshoot_max: f32,
    pub brake_max: f32,
    pub turret_units: usize,
    pub turret_lag_max: f32,
    pub turret_rest_fail: usize,
    pub idle_clips: usize,
    pub failures: usize,
}

pub fn summarize(rows: &[MotionRow]) -> Vec<FactionMotion> {
    let mut by: BTreeMap<&str, Vec<&MotionRow>> = BTreeMap::new();
    for r in rows {
        by.entry(r.faction.as_str()).or_default().push(r);
    }
    let order: Vec<&str> = rows.iter().map(|r| r.faction.as_str()).fold(Vec::new(), |mut v, f| {
        if !v.contains(&f) {
            v.push(f);
        }
        v
    });
    order
        .into_iter()
        .map(|f| {
            let rs = &by[f];
            let slides: Vec<f32> = rs.iter().filter_map(|r| r.foot_slide).collect();
            let lags: Vec<f32> = rs.iter().filter_map(|r| r.turret_lag_deg).collect();
            FactionMotion {
                faction: f.to_string(),
                units: rs.len(),
                walkers: slides.len(),
                foot_slide_max: slides.iter().copied().fold(0.0, f32::max),
                foot_slide_mean: if slides.is_empty() { 0.0 } else { slides.iter().sum::<f32>() / slides.len() as f32 },
                heading_jerk_max: rs.iter().map(|r| r.heading_jerk).fold(0.0, f32::max),
                turn_ratio_max: rs.iter().map(|r| r.turn_ratio).fold(0.0, f32::max),
                overshoot_max: rs.iter().map(|r| r.speed_overshoot).fold(0.0, f32::max),
                brake_max: rs.iter().filter_map(|r| r.brake_ratio).fold(0.0, f32::max),
                turret_units: lags.len(),
                turret_lag_max: lags.iter().copied().fold(0.0, f32::max),
                turret_rest_fail: rs.iter().filter(|r| r.turret_rest == Some(false)).count(),
                idle_clips: rs.iter().filter(|r| r.idle_clip).count(),
                failures: rs.iter().filter(|r| !r.fails().is_empty()).count(),
            }
        })
        .collect()
}

fn opt(v: Option<f32>, prec: usize) -> String {
    v.map_or_else(|| "-".into(), |v| format!("{v:.prec$}"))
}
fn jopt(v: Option<f32>) -> String {
    v.map_or_else(|| "null".into(), |v| format!("{v:.4}"))
}

/// `farust motion-audit [GAME_DIR] [--json] [--faction F] [--unit ID] [--groups] [--all]`.
pub fn cmd_motion_audit(args: &[String]) -> Result<(), String> {
    let mut game_dir = None;
    let mut json = false;
    let mut all = false;
    let mut only: Option<String> = None;
    let mut unit: Option<String> = None;
    let mut groups_only = false;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--groups" => groups_only = true,
            "--all" => all = true,
            "--faction" => {
                only = args.get(i + 1).cloned();
                i += 1;
            }
            "--unit" => {
                unit = args.get(i + 1).cloned();
                i += 1;
            }
            a if !a.starts_with("--") => game_dir = Some(std::path::PathBuf::from(a)),
            a => return Err(format!("motion-audit: unknown flag {a}")),
        }
        i += 1;
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return Err(format!("motion-audit needs the FA install (no units.scd under {})", game_dir.display()));
    }
    let catalog = Catalog::load(&game_dir)?;
    let started = std::time::Instant::now();
    let (rows, groups) = audit(Some(game_dir.as_path()), &catalog, only.as_deref(), unit.as_deref(), groups_only);
    let summary = summarize(&rows);
    let fails =
        rows.iter().filter(|r| !r.fails().is_empty()).count() + groups.iter().filter(|g| !g.fails().is_empty()).count();
    if json {
        let items: Vec<String> = rows
            .iter()
            .filter(|r| all || !r.fails().is_empty())
            .map(|r| {
                format!(
                    "{{\"id\":\"{}\",\"faction\":\"{}\",\"kind\":\"{}\",\"max_speed\":{:.3},\"foot_slide\":{},\"foot_slide_best\":{},\"clip_slip\":{},\"heading_jerk\":{:.4},\"turn_ratio\":{:.4},\"speed_overshoot\":{:.4},\"brake_ratio\":{},\"turret_lag_deg\":{},\"turret_rest\":{},\"idle_clip\":{},\"ticks\":{},\"fails\":[{}]}}",
                    r.id,
                    r.faction,
                    r.kind,
                    r.max_speed,
                    jopt(r.foot_slide),
                    jopt(r.foot_slide_best),
                    jopt(r.clip_slip),
                    r.heading_jerk,
                    r.turn_ratio,
                    r.speed_overshoot,
                    jopt(r.brake_ratio),
                    jopt(r.turret_lag_deg),
                    r.turret_rest.map_or("null".to_string(), |b| b.to_string()),
                    r.idle_clip,
                    r.ticks,
                    r.fails().iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(",")
                )
            })
            .collect();
        let sums: Vec<String> = summary
            .iter()
            .map(|s| {
                format!(
                    "{{\"faction\":\"{}\",\"units\":{},\"walkers\":{},\"foot_slide_max\":{:.4},\"foot_slide_mean\":{:.4},\"heading_jerk_max\":{:.4},\"turn_ratio_max\":{:.4},\"overshoot_max\":{:.4},\"brake_max\":{:.4},\"turret_units\":{},\"turret_lag_max_deg\":{:.3},\"turret_rest_fail\":{},\"idle_clips\":{},\"failures\":{}}}",
                    s.faction,
                    s.units,
                    s.walkers,
                    s.foot_slide_max,
                    s.foot_slide_mean,
                    s.heading_jerk_max,
                    s.turn_ratio_max,
                    s.overshoot_max,
                    s.brake_max,
                    s.turret_units,
                    s.turret_lag_max,
                    s.turret_rest_fail,
                    s.idle_clips,
                    s.failures
                )
            })
            .collect();
        let gs: Vec<String> = groups
            .iter()
            .map(|g| {
                format!(
                    "{{\"faction\":\"{}\",\"members\":{},\"jitter\":{:.3},\"overshoot\":{:.4},\"shape_rms\":{:.3},\"spread\":{:.3},\"fails\":[{}]}}",
                    g.faction,
                    g.members,
                    g.jitter,
                    g.overshoot,
                    g.shape_rms,
                    g.spread,
                    g.fails().iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(",")
                )
            })
            .collect();
        println!(
            "{{\"failures\":{fails},\"factions\":[{}],\"groups\":[{}],\"units\":[{}]}}",
            sums.join(","),
            gs.join(","),
            items.join(",")
        );
    } else {
        println!(
            "{:<12} {:<9} {:<8} {:>5} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>5}",
            "id", "faction", "kind", "speed", "feet", "best", "clip", "jerk", "turn", "over", "brake", "lag°", "rest"
        );
        for r in rows.iter().filter(|r| all || !r.fails().is_empty()) {
            println!(
                "{:<12} {:<9} {:<8} {:>5.2} {:>6} {:>6} {:>6} {:>6.2} {:>6.2} {:>6.3} {:>6} {:>6} {:>5}{}{}",
                r.id,
                r.faction,
                r.kind,
                r.max_speed,
                opt(r.foot_slide, 3),
                opt(r.foot_slide_best, 3),
                opt(r.clip_slip, 3),
                r.heading_jerk,
                r.turn_ratio,
                r.speed_overshoot,
                opt(r.brake_ratio, 2),
                opt(r.turret_lag_deg, 2),
                r.turret_rest.map_or("-", |b| if b { "yes" } else { "NO" }),
                if r.idle_clip { "  idle-clip" } else { "" },
                if r.fails().is_empty() { String::new() } else { format!("  FAIL {}", r.fails().join(",")) }
            );
        }
        println!();
        println!(
            "faction    units walkers  feet max/mean   jerk  turn  overshoot  brake | turret units lag°max rest-fail | idle-clips  failures"
        );
        for s in &summary {
            println!(
                "{:<9} {:>6} {:>7}  {:>6.3}/{:<6.3} {:>5.2} {:>5.2} {:>9.3} {:>6.2} | {:>12} {:>7.2} {:>9} | {:>10} {:>9}",
                s.faction,
                s.units,
                s.walkers,
                s.foot_slide_max,
                s.foot_slide_mean,
                s.heading_jerk_max,
                s.turn_ratio_max,
                s.overshoot_max,
                s.brake_max,
                s.turret_units,
                s.turret_lag_max,
                s.turret_rest_fail,
                s.idle_clips,
                s.failures
            );
        }
        println!();
        println!("group move   members  jitter/unit  push-overshoot  shape-rms  spread");
        for g in &groups {
            println!(
                "{:<12} {:>7} {:>12.2} {:>15.3} {:>10.2} {:>7.2}{}",
                g.faction,
                g.members,
                g.jitter,
                g.overshoot,
                g.shape_rms,
                g.spread,
                if g.fails().is_empty() { String::new() } else { format!("  FAIL {}", g.fails().join(",")) }
            );
        }
        println!(
            "tolerances: feet {FOOT_SLIDE_MAX}, jerk {HEADING_JERK_MAX}, turn {TURN_RATIO_MAX}, overshoot {SPEED_OVERSHOOT_MAX}, brake {BRAKE_RATIO_MAX}, turret lag {TURRET_LAG_MAX_DEG} deg, jitter {JITTER_MAX}/unit, shape 0.25 x spread"
        );
        println!("motion failures: {fails} ({:.0} s)", started.elapsed().as_secs_f32());
    }
    if fails > 0 { Err(format!("motion-audit: {fails} rows out of tolerance")) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sea_map_has_an_island_and_open_water() {
        let m = audit_scmap(true);
        let c = MAP as f32 * 0.5;
        assert!(crate::scene::sample_scmap_height(&m, c, c) > SEA_LEVEL);
        assert!(crate::scene::sample_scmap_height(&m, 40.0, 40.0) < SEA_LEVEL - 10.0);
        let ctx = map_context(&m);
        assert!(ctx.has_water);
        let land = audit_scmap(false);
        assert!(!land.water.has_water);
    }

    #[test]
    fn row_failures_follow_the_tolerances() {
        let ok = MotionRow {
            foot_slide: Some(0.4),
            foot_slide_best: Some(0.35),
            heading_jerk: 2.0,
            turn_ratio: 1.0,
            brake_ratio: Some(1.0),
            ..Default::default()
        };
        assert!(ok.fails().is_empty());
        let bad = MotionRow {
            foot_slide: Some(0.6),
            foot_slide_best: Some(0.3),
            heading_jerk: 3.0,
            brake_ratio: Some(9.0),
            turret_lag_deg: Some(12.0),
            turret_rest: Some(false),
            ..Default::default()
        };
        assert_eq!(bad.fails(), vec!["foot-slide", "heading-jerk", "brake", "turret-lag", "turret-rest"]);
        let g = GroupRow { jitter: 3.0, spread: 6.0, shape_rms: 0.5, ..Default::default() };
        assert_eq!(g.fails(), vec!["jitter"]);
    }
}
