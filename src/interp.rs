//! Render-side inter-tick interpolation for smooth unit, turret, projectile and overlay motion.
//!
//! The deterministic simulation advances at a fixed [`TICK_HZ`] (10 Hz). Rendering directly from
//! `world.units()` and `world.projectiles()` therefore steps everything at 10 positions per second
//! regardless of display refresh rate.
//!
//! [`RenderInterp`] keeps a render-only snapshot of the previous sim tick and precomputes one
//! contiguous per-unit / per-projectile motion segment once per sim tick. Every draw path reads
//! its visual transform through [`RenderInterp::unit_visual`] / [`RenderInterp::unit_visual_aligned`]
//! and [`RenderInterp::proj_visual`] / [`RenderInterp::proj_visual_aligned`] at the current sub-tick
//! blend factor `alpha` in `0.0..=1.0` (rendering one tick behind, interpolating `prev -> curr`).
//!
//! Nothing in this module feeds back into the simulation, alters tick state or affects hashes.

use crate::flowfield::NavDomain;
use crate::sca::wrap_angle_pi;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Projectile, Skirmish, Unit, UnitId};

/// Linear interpolation between `a` and `b` at `alpha` (`0.0..=1.0`).
#[inline]
pub fn lerp(a: f32, b: f32, alpha: f32) -> f32 {
    a + (b - a) * alpha
}

/// Shortest signed angular delta in `(-pi, pi]` from `from` to `to` (radians).
#[inline]
pub fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    wrap_angle_pi(to - from)
}

/// Shortest-arc angular interpolation from `from` to `to` at `alpha` (`0.0..=1.0`), wrapped to
/// `(-pi, pi]`.
#[inline]
pub fn lerp_angle(from: f32, to: f32, alpha: f32) -> f32 {
    wrap_angle_pi(from + shortest_angle_delta(from, to) * alpha)
}

// ---------------------------------------------------------------------------
// Sub-tick simulation frame clock
// ---------------------------------------------------------------------------

/// Result of advancing [`SimClock`] by one display frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockAdvance {
    /// Number of simulation steps executed during this frame.
    pub steps: u32,
    /// True if a step jumped across multiple ticks (rejoin catch-up or seek) or went backwards.
    pub discontinuity: bool,
}

/// Sub-tick frame clock driving fixed-timestep sim stepping and render interpolation.
///
/// Tracks progress in *tick fractions* (`0.0..=1.0`) rather than raw seconds so changing game
/// speed mid-tick never causes a position pop or burst of extra steps, pausing freezes visual
/// motion at the exact sub-tick instant, and lockstep stalls clamp smoothly at `1.0` without
/// rubber-banding backwards.
#[derive(Debug, Clone, Copy)]
pub struct SimClock {
    tick_frac: f64,
    max_steps_per_frame: u32,
    /// Issue #39: a batch started by [`Self::begin_steps`] has not landed yet; the world on
    /// screen is still the tick before it, so `alpha` holds at `1.0`.
    held: bool,
}

impl Default for SimClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SimClock {
    pub fn new() -> Self {
        Self { tick_frac: 0.0, max_steps_per_frame: 8, held: false }
    }

    /// Current sub-tick blend factor in `0.0..=1.0`.
    #[inline]
    pub fn alpha(&self) -> f32 {
        if self.held {
            return 1.0;
        }
        self.tick_frac.clamp(0.0, 1.0) as f32
    }

    /// Clears accumulated fractional progress (used on replay seek, save load, rejoin catch-up).
    pub fn reset(&mut self) {
        self.tick_frac = 0.0;
        self.held = false;
    }

    /// Advances the clock by `dt_secs` at `speed`x game speed.
    ///
    /// When `active` is `false` (paused or modal menu), `tick_frac` is frozen untouched so units
    /// neither snap backwards nor drift while paused.
    ///
    /// `step_once(tick_before, will_be_last)` executes one simulation step and returns the world's
    /// new tick. Returning the same tick signals a stall / synchronized pause / end-of-replay and
    /// clamps `alpha` to `1.0` cleanly.
    pub fn advance<F>(
        &mut self,
        dt_secs: f64,
        speed: u32,
        active: bool,
        mut cur_tick: u64,
        mut step_once: F,
    ) -> ClockAdvance
    where
        F: FnMut(u64, bool) -> u64,
    {
        if !active {
            return ClockAdvance { steps: 0, discontinuity: false };
        }
        let dt = if dt_secs.is_finite() { dt_secs.clamp(0.0, 0.25) } else { 0.0 };
        let spd = speed.max(1) as f64;
        self.tick_frac += dt * (TICK_HZ as f64) * spd;
        let mut steps = 0u32;
        let mut discontinuity = false;
        while self.tick_frac >= 1.0 && steps < self.max_steps_per_frame {
            let will_be_last = (self.tick_frac - 1.0) < 1.0 || steps + 1 >= self.max_steps_per_frame;
            let next_tick = step_once(cur_tick, will_be_last);
            if next_tick == cur_tick {
                // Lockstep stall, synchronized net pause or end of replay: hold cleanly at `curr`
                // (`alpha = 1.0`) rather than draining `tick_frac` backwards to `0.0`.
                self.tick_frac = 1.0;
                break;
            }
            if next_tick != cur_tick.saturating_add(1) {
                // Multi-tick jump (e.g. rejoin catch-up burst) or backward seek: reset cleanly.
                discontinuity = true;
                self.tick_frac = 0.0;
                steps += 1;
                break;
            }
            cur_tick = next_tick;
            self.tick_frac -= 1.0;
            steps += 1;
        }
        if steps >= self.max_steps_per_frame && self.tick_frac > 1.0 {
            // Cap debt after a long hitch so we never overshoot or spiral.
            self.tick_frac = 1.0;
        }
        ClockAdvance { steps, discontinuity }
    }

    // ----- Issue #39: steps that run on a worker thread (`crate::sim_async`) -----
    //
    // [`Self::advance`] runs the due steps inline. The window loop instead adds frame time
    // with [`Self::accrue`], takes the batch [`Self::begin_steps`] counts to the sim worker
    // and settles with [`Self::finish_steps`] once the worker is done; frames in between keep
    // drawing with `alpha` held at `1.0` (the last completed tick), as during a lockstep
    // stall. `begin_steps` does `advance`'s arithmetic in `advance`'s order (one `- 1.0` per
    // step, same per-frame cap, same debt rule), so when every batch lands on the next frame
    // the steps fall on exactly the frames and ticks `advance` would give them.

    /// Adds `dt_secs` of frame time at `speed`x (frozen while `active` is false).
    pub fn accrue(&mut self, dt_secs: f64, speed: u32, active: bool) {
        if !active {
            return;
        }
        let dt = if dt_secs.is_finite() { dt_secs.clamp(0.0, 0.25) } else { 0.0 };
        self.tick_frac += dt * (TICK_HZ as f64) * speed.max(1) as f64;
    }

    /// Takes the whole steps due now (at most `max` and `max_steps_per_frame`; 0 = none) for one batch
    /// and holds `alpha` at `1.0` until [`Self::finish_steps`]. A full batch never leaves more
    /// than one tick of debt, so a machine that cannot keep up slows the game down instead of
    /// queueing ticks.
    pub fn begin_steps(&mut self, max: u32) -> u32 {
        let cap = self.max_steps_per_frame.min(max.max(1));
        let mut k = 0u32;
        while self.tick_frac >= 1.0 && k < cap {
            self.tick_frac -= 1.0;
            k += 1;
        }
        if k >= self.max_steps_per_frame && self.tick_frac > 1.0 {
            self.tick_frac = 1.0;
        } else if self.tick_frac > f64::from(self.max_steps_per_frame) {
            // Smaller batches (lockstep: one tick each) keep at most a full batch of debt.
            self.tick_frac = f64::from(self.max_steps_per_frame);
        }
        self.held = k > 0;
        k
    }

    /// Settles a batch of `requested` steps of which `done` moved the world from `before` to
    /// `after`, with [`Self::advance`]'s stall and jump rules.
    pub fn finish_steps(&mut self, requested: u32, done: u32, before: u64, after: u64) -> ClockAdvance {
        self.held = false;
        if after != before.saturating_add(u64::from(done)) {
            self.tick_frac = 0.0;
            return ClockAdvance { steps: done.max(1), discontinuity: true };
        }
        if done < requested {
            // Stopped early (the match ended): hold cleanly at `curr`.
            self.tick_frac = 1.0;
        }
        ClockAdvance { steps: done, discontinuity: false }
    }
}

// ---------------------------------------------------------------------------
// Visual transform outputs (the single accessor return types)
// ---------------------------------------------------------------------------

/// Interpolated visual transform of a live unit for the current render frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitVisual {
    /// Interpolated world-space horizontal position `[x, z]` in meters.
    pub xz: [f32; 2],
    /// Interpolated sim altitude above terrain in meters (`u.altitude / SCALE`, before bob/takeoff).
    pub altitude: f32,
    /// Interpolated hull / flight heading in radians (`atan2(dx, dz)`, shortest-arc).
    pub heading: f32,
    /// Whether `heading` comes from sim motion / heading (false for stationary structures or
    /// brand-new units that have not moved yet).
    pub has_heading: bool,
    /// Interpolated sim bank / roll angle in radians (aircraft; 0 for non-air).
    pub bank: f32,
    /// Interpolated sim turret yaw in radians (shortest-arc).
    pub turret_yaw: f32,
    /// Horizontal velocity over the tick `(vx, vz)` in meters/sec (0 on discontinuity).
    pub vel_xz: [f32; 2],
    /// Hull yaw angular rate over the tick in rad/sec (0 on discontinuity).
    pub yaw_rate: f32,
    /// True on the tick of a discontinuity (spawn, teleport, transport load/unload, army handoff,
    /// replay seek / catch-up) so callers can reset trails / contrails.
    pub snapped: bool,
}

/// Interpolated visual transform of a live projectile for the current render frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjVisual {
    /// Interpolated world-space horizontal position `[x, z]` in meters.
    pub xz: [f32; 2],
    /// Phase 181: interpolated world-space altitude `y` in meters (used by 3D direct-fire shells).
    pub y: f32,
    /// Interpolated normalized flight progress `0.0..=1.0` along the trajectory arc.
    pub t_frac: f32,
    /// True when no previous tick was available (first frame / seek).
    pub snapped: bool,
}

// ---------------------------------------------------------------------------
// Per-tick snapshots and precomputed motion segments
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct UnitSnap {
    id: UnitId,
    xz: [f32; 2],
    altitude: f32,
    heading: f32,
    bank: f32,
    turret_yaw: f32,
    army: ArmyId,
    carried_by: Option<UnitId>,
    teleport_progress: u32,
    gate_charge: u32,
    max_step_m: f32,
    has_heading: bool,
    /// SEB-135: the drawn heading currently differs from the sim heading because the unit is
    /// (or just was) turned toward its work.
    work_facing: bool,
    /// The sim heading behind `heading`.
    sim_heading: f32,
    /// Direction (+1 / -1, 0 none) of the last turn before the work: a half turn toward the work
    /// goes the other way, so a builder never goes round in a full circle.
    turn_sign: f32,
    /// The work is over and the unit turned or walked again: ease back to the sim heading.
    releasing: bool,
}

#[derive(Debug, Clone, Copy)]
struct UnitMotion {
    prev_xz: [f32; 2],
    curr_xz: [f32; 2],
    prev_alt: f32,
    curr_alt: f32,
    prev_heading: f32,
    delta_heading: f32,
    prev_bank: f32,
    delta_bank: f32,
    prev_turret: f32,
    delta_turret: f32,
    vel_xz: [f32; 2],
    yaw_rate: f32,
    has_heading: bool,
    snapped: bool,
}

impl UnitMotion {
    #[inline]
    fn eval(&self, alpha: f32) -> UnitVisual {
        UnitVisual {
            xz: [lerp(self.prev_xz[0], self.curr_xz[0], alpha), lerp(self.prev_xz[1], self.curr_xz[1], alpha)],
            altitude: lerp(self.prev_alt, self.curr_alt, alpha),
            heading: wrap_angle_pi(self.prev_heading + self.delta_heading * alpha),
            has_heading: self.has_heading,
            bank: wrap_angle_pi(self.prev_bank + self.delta_bank * alpha),
            turret_yaw: wrap_angle_pi(self.prev_turret + self.delta_turret * alpha),
            vel_xz: self.vel_xz,
            yaw_rate: self.yaw_rate,
            snapped: self.snapped,
        }
    }

    fn snapped_from(cur: &UnitSnap, fallback_vel: [f32; 2]) -> Self {
        Self {
            prev_xz: cur.xz,
            curr_xz: cur.xz,
            prev_alt: cur.altitude,
            curr_alt: cur.altitude,
            prev_heading: cur.heading,
            delta_heading: 0.0,
            prev_bank: cur.bank,
            delta_bank: 0.0,
            prev_turret: cur.turret_yaw,
            delta_turret: 0.0,
            vel_xz: fallback_vel,
            yaw_rate: 0.0,
            has_heading: cur.has_heading,
            snapped: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ProjSnap {
    id: u32,
    xz: [f32; 2],
    y: f32,
    ticks_lived: u32,
}

#[derive(Debug, Clone, Copy)]
struct ProjMotion {
    prev_xz: [f32; 2],
    curr_xz: [f32; 2],
    prev_y: f32,
    curr_y: f32,
    prev_t_frac: f32,
    curr_t_frac: f32,
    snapped: bool,
}

impl ProjMotion {
    #[inline]
    fn eval(&self, alpha: f32) -> ProjVisual {
        ProjVisual {
            xz: [lerp(self.prev_xz[0], self.curr_xz[0], alpha), lerp(self.prev_xz[1], self.curr_xz[1], alpha)],
            y: lerp(self.prev_y, self.curr_y, alpha),
            t_frac: lerp(self.prev_t_frac, self.curr_t_frac, alpha).clamp(0.0, 1.0),
            snapped: self.snapped,
        }
    }
}

/// Active sim turret yaw in milliradians: prefers the per-tick slewing `WeaponState::yaw` over
/// the shot-only `Unit::turret_yaw_mrad` so turrets track targets smoothly even between shots.
/// Phase 151: the drawn turret is the first weapon with a turning turret (FA's primary
/// `TurretBoneYaw`); it no longer jumps to whichever weapon fired last.
fn sim_turret_yaw_mrad(u: &Unit) -> i64 {
    if let Some(w) = u.weapons.iter().find(|w| w.turret_yaw_speed > 0) {
        return w.yaw;
    }
    match u.weapons.as_slice() {
        [] => u.turret_yaw_mrad,
        [w] => w.yaw,
        ws => {
            if u.last_shot.is_some() {
                ws.iter()
                    .min_by_key(|w| crate::combat::wrap_mrad(w.yaw - u.turret_yaw_mrad).abs())
                    .map_or(u.turret_yaw_mrad, |w| w.yaw)
            } else {
                ws.iter().find(|w| w.yaw != 0).map_or(ws[0].yaw, |w| w.yaw)
            }
        }
    }
}

fn snapshot_unit(u: &Unit, prev: Option<&UnitSnap>) -> UnitSnap {
    let scale = SCALE as f32;
    let immobile = u.is_immobile_structure();
    let has_heading = !immobile
        && (prev.is_some_and(|p| p.has_heading)
            || u.heading_mrad != 0
            || u.moving
            || u.cur_speed > 0
            || u.vel != (0, 0));
    let heading = if has_heading { wrap_angle_pi(u.heading_mrad as f32 / 1000.0) } else { 0.0 };
    let bank = if u.domain == NavDomain::Air { wrap_angle_pi(u.bank_mrad as f32 / 1000.0) } else { 0.0 };
    UnitSnap {
        id: u.id,
        xz: [u.pos.x as f32 / scale, u.pos.y as f32 / scale],
        altitude: u.altitude as f32 / scale,
        heading,
        bank,
        turret_yaw: wrap_angle_pi(sim_turret_yaw_mrad(u) as f32 / 1000.0),
        army: u.army,
        carried_by: u.carried_by,
        teleport_progress: u.teleport_progress,
        gate_charge: u.lay.field.gate_charge,
        max_step_m: (u.speed as f32 / scale).max(0.0),
        has_heading,
        work_facing: false,
        sim_heading: heading,
        turn_sign: prev.map_or(0.0, |p| p.turn_sign),
        releasing: false,
    }
}

/// SEB-135: the point a stationary builder is working on (render-only: the sim does not turn
/// builders, and its hash must not change).
fn work_focus(u: &Unit, world: &Skirmish) -> Option<[f32; 2]> {
    use crate::skirmish::UnitOrder as O;
    if u.moving || u.cur_speed != 0 || u.is_immobile_structure() || u.domain == NavDomain::Air {
        return None;
    }
    let scale = SCALE as f32;
    let here = [u.pos.x as f32 / scale, u.pos.y as f32 / scale];
    // Only work that is really under way turns the builder (the same reach the build beams
    // use): a queued site it has yet to walk to must not, or the unit swings toward the far
    // site in every short halt on the way and back again when it walks on.
    let near = |p: [f32; 2], reach: f32| ((p[0] - here[0]).hypot(p[1] - here[1]) < reach).then_some(p);
    match u.orders.front()? {
        O::Build { .. } => u.build.as_ref().map(|job| [job.x as f32 / scale, job.y as f32 / scale]),
        O::Reclaim { x, y } => near([*x as f32 / scale, *y as f32 / scale], 18.0),
        O::Repair(t) | O::Assist(t) | O::Capture(t) => {
            world.unit(*t).and_then(|t| near([t.pos.x as f32 / scale, t.pos.y as f32 / scale], 28.0))
        }
        _ => None,
    }
}

/// SEB-135: eases the drawn heading of a working builder toward its work at the unit's turn
/// rate. The sim heading is untouched. When the work is over the builder keeps the way it stands
/// until the sim turns or moves it; it then turns straight toward where it walks. (Owner
/// playtest: turning back to the old sim heading after each job, and half turns that carried on
/// the turn before them, looked like a commander going round in circles.)
fn apply_work_facing(cur: &mut UnitSnap, prev: Option<&UnitSnap>, u: &Unit, world: &Skirmish) {
    let Some(p) = prev else { return };
    let focus = work_focus(u, world);
    let sim = cur.heading;
    let sim_turn = if p.has_heading { shortest_angle_delta(p.sim_heading, sim) } else { 0.0 };
    if focus.is_none() && !p.work_facing {
        if sim_turn.abs() > 1e-3 {
            cur.turn_sign = sim_turn.signum();
        }
        return;
    }
    let toward = |x: f32, z: f32| {
        let (dx, dz) = (x - cur.xz[0], z - cur.xz[1]);
        (dx * dx + dz * dz > 1e-2).then(|| wrap_angle_pi(dx.atan2(dz)))
    };
    let start = if p.has_heading { p.heading } else { sim };
    let mut turn = if u.motion.turn_rate_mrad > 0 { u.motion.turn_rate_mrad as f32 / 1000.0 } else { 0.1 };
    let want = match focus {
        Some(f) => toward(f[0], f[1]).unwrap_or(sim),
        None => {
            cur.releasing = p.releasing || u.moving || u.cur_speed != 0 || sim_turn.abs() > 1e-3;
            if !cur.releasing {
                start
            } else if u.cur_speed != 0 {
                // Under way the hull must catch up with a sim hull that may still be turning.
                turn *= 1.5;
                sim
            } else {
                // The sim hull turns on the spot first: go straight for the way out.
                let scale = SCALE as f32;
                u.next_waypoint().and_then(|(x, z)| toward(x as f32 / scale, z as f32 / scale)).unwrap_or(sim)
            }
        }
    };
    let mut d = shortest_angle_delta(start, want);
    // About a half turn: either way is as short, so undo the last turn instead of adding to it.
    if focus.is_some() && d.abs() > 2.6 && d * p.turn_sign > 0.0 {
        d -= std::f32::consts::TAU * d.signum();
    }
    cur.heading = wrap_angle_pi(start + d.clamp(-turn, turn));
    cur.has_heading = true;
    // A turret at rest sits on the hull in the sim (world yaw = sim heading); carry it along,
    // or a commander's torso and arms keep pointing where the sim hull looks while only the
    // legs turn. A turret that is off its rest (tracking a target) keeps the sim's aim.
    if shortest_angle_delta(sim, cur.turret_yaw).abs() < 0.02 {
        cur.turret_yaw = cur.heading;
    }
    cur.work_facing = focus.is_some() || shortest_angle_delta(cur.heading, sim).abs() > 1e-3;
}

fn fallback_unit_vel(u: &Unit) -> [f32; 2] {
    let scale = SCALE as f32;
    let hz = TICK_HZ as f32;
    [(u.vel.0 as f32 / scale) * hz, (u.vel.1 as f32 / scale) * hz]
}

/// True when a unit underwent a discontinuous jump between consecutive sim ticks that must snap
/// rather than smear (army handoff, transport load/unload, staging dock/undock, teleport,
/// phase-gate transit or script warp).
fn is_unit_discontinuity(prev: &UnitSnap, curr: &UnitSnap) -> bool {
    if prev.army != curr.army || prev.carried_by != curr.carried_by {
        return true;
    }
    if prev.teleport_progress > 0 && curr.teleport_progress == 0 {
        return true;
    }
    let dx = curr.xz[0] - prev.xz[0];
    let dz = curr.xz[1] - prev.xz[1];
    let d2 = dx * dx + dz * dz;
    // Phase 126: Phase Gate transit clears `gate_charge` and warps the unit to the exit gate.
    if prev.gate_charge > 0 && curr.gate_charge == 0 && d2 > 0.25 {
        return true;
    }
    if (curr.altitude - prev.altitude).abs() > 12.0 {
        return true;
    }
    // Normal max 1-tick step is `speed` + separation push (`<= 0.71 * speed + 0.15 m`).
    // Anything past `2.5 * speed + 2.5 m` is a teleport / phase-gate transit / script warp.
    let max_step = prev.max_step_m.max(curr.max_step_m) * 2.5 + 2.5;
    d2 > max_step * max_step
}

fn build_unit_motion(prev: Option<&UnitSnap>, cur: &UnitSnap, u: &Unit) -> UnitMotion {
    let Some(p) = prev else {
        return UnitMotion::snapped_from(cur, [0.0, 0.0]);
    };
    if is_unit_discontinuity(p, cur) {
        let _ = u;
        return UnitMotion::snapped_from(cur, [0.0, 0.0]);
    }
    let (prev_heading, delta_heading) =
        if !cur.has_heading { (0.0, 0.0) } else { (p.heading, shortest_angle_delta(p.heading, cur.heading)) };
    let delta_bank = shortest_angle_delta(p.bank, cur.bank);
    let delta_turret = shortest_angle_delta(p.turret_yaw, cur.turret_yaw);
    let hz = TICK_HZ as f32;
    UnitMotion {
        prev_xz: p.xz,
        curr_xz: cur.xz,
        prev_alt: p.altitude,
        curr_alt: cur.altitude,
        prev_heading,
        delta_heading,
        prev_bank: p.bank,
        delta_bank,
        prev_turret: p.turret_yaw,
        delta_turret,
        vel_xz: [(cur.xz[0] - p.xz[0]) * hz, (cur.xz[1] - p.xz[1]) * hz],
        yaw_rate: delta_heading * hz,
        has_heading: cur.has_heading,
        snapped: false,
    }
}

fn raw_unit_visual(u: &Unit) -> UnitVisual {
    let snap = snapshot_unit(u, None);
    UnitVisual {
        xz: snap.xz,
        altitude: snap.altitude,
        heading: snap.heading,
        has_heading: snap.has_heading,
        bank: snap.bank,
        turret_yaw: snap.turret_yaw,
        vel_xz: fallback_unit_vel(u),
        yaw_rate: 0.0,
        snapped: true,
    }
}

fn raw_proj_visual(p: &Projectile) -> ProjVisual {
    let scale = SCALE as f32;
    let t_frac = (p.ticks_lived as f32 / p.total_ticks.max(1) as f32).clamp(0.0, 1.0);
    ProjVisual { xz: [p.pos.x as f32 / scale, p.pos.y as f32 / scale], y: p.z as f32 / scale, t_frac, snapped: true }
}

// ---------------------------------------------------------------------------
// RenderInterp — single render-side visual transform source
// ---------------------------------------------------------------------------

/// Render-side inter-tick snapshot and visual transform accessor owned by [`crate::play::PlaySession`].
#[derive(Debug, Clone)]
pub struct RenderInterp {
    curr_tick: Option<u64>,
    has_prev: bool,
    alpha: f32,
    post_sim_secs: f32,
    curr_units: Vec<UnitSnap>,
    prev_units: Vec<UnitSnap>,
    unit_ids: Vec<UnitId>,
    unit_motions: Vec<UnitMotion>,
    curr_projs: Vec<ProjSnap>,
    prev_projs: Vec<ProjSnap>,
    proj_ids: Vec<u32>,
    proj_motions: Vec<ProjMotion>,
}

impl Default for RenderInterp {
    fn default() -> Self {
        Self {
            curr_tick: None,
            has_prev: false,
            alpha: 1.0,
            post_sim_secs: 0.0,
            curr_units: Vec::new(),
            prev_units: Vec::new(),
            unit_ids: Vec::new(),
            unit_motions: Vec::new(),
            curr_projs: Vec::new(),
            prev_projs: Vec::new(),
            proj_ids: Vec::new(),
            proj_motions: Vec::new(),
        }
    }
}

impl RenderInterp {
    /// Drops all tick history so the next frame renders cleanly at the current sim tick with no
    /// interpolation smear (replay seek, save load, rejoin catch-up).
    pub fn reset(&mut self) {
        self.curr_tick = None;
        self.has_prev = false;
        self.alpha = 1.0;
        self.post_sim_secs = 0.0;
        self.curr_units.clear();
        self.prev_units.clear();
        self.unit_ids.clear();
        self.unit_motions.clear();
        self.curr_projs.clear();
        self.prev_projs.clear();
        self.proj_ids.clear();
        self.proj_motions.clear();
    }

    /// Sets the sub-tick blend factor (`0.0` = previous sim tick, `1.0` = current sim tick).
    pub fn set_alpha(&mut self, alpha: f32) {
        self.alpha = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
    }

    /// Effective blend factor (`1.0` when no valid previous tick exists yet).
    #[inline]
    pub fn alpha(&self) -> f32 {
        if self.has_prev { self.alpha } else { 1.0 }
    }

    /// True if a valid consecutive previous tick (`curr_tick - 1`) is loaded.
    #[allow(dead_code)]
    #[inline]
    pub fn has_prev(&self) -> bool {
        self.has_prev
    }

    /// Advances post-match animation time (e.g. so the winning ACU explosion & death clips finish
    /// playing smoothly after `world.result().is_some()` stops sim stepping).
    pub fn advance_post_sim(&mut self, dt_secs: f32) {
        if dt_secs.is_finite() && dt_secs > 0.0 {
            self.post_sim_secs = (self.post_sim_secs + dt_secs).min(60.0);
        }
    }

    /// Continuous simulation-aligned render clock in seconds:
    /// - When interpolating between `tick - 1` and `tick` at `alpha`: `(tick - 1 + alpha) / TICK_HZ`
    /// - Otherwise (tick 0, first frame, or after a reset): `tick / TICK_HZ`
    ///
    /// Advances smoothly with frame time at every game speed, freezes cleanly when paused, and
    /// stays continuous across tick boundaries (`alpha = 1.0` on tick `T` equals `alpha = 0.0`
    /// on tick `T + 1`).
    #[inline]
    pub fn render_time(&self, tick: u64) -> f32 {
        let base = if self.has_prev && self.curr_tick == Some(tick) && tick > 0 {
            ((tick - 1) as f64 + f64::from(self.alpha)) / TICK_HZ as f64
        } else {
            tick as f64 / TICK_HZ as f64
        };
        base as f32 + self.post_sim_secs
    }

    /// Ensures the world's pre-step state is captured before stepping from `world.tick()` to
    /// `world.tick() + 1`.
    ///
    /// On normal single-step frames, `curr_tick` already matches `world.tick()` from the previous
    /// frame so this is a single integer comparison (O(1) no-op). On multi-step frames (high speed
    /// or frame hitch), calling this before the final step captures `tick N - 1` so `N - 1 -> N`
    /// still interpolates smoothly.
    pub fn capture_before_step(&mut self, world: &Skirmish) {
        let tick = world.tick();
        if self.curr_tick == Some(tick) {
            return;
        }
        let alive: Vec<&Unit> = world.units().collect();
        self.sync_fresh(world, &alive, tick);
    }

    /// Synchronises the interpolation snapshot with `world` for the current frame.
    ///
    /// - Same tick & same unit set (non-tick frames): O(1) no-op (~2 ns).
    /// - Consecutive tick (`tick == prev + 1`): O(1) buffer swap + one linear merge pass building
    ///   all unit and projectile motion segments (zero steady-state allocations).
    /// - First frame or non-consecutive tick jump (seek, load, catch-up): snaps cleanly (`has_prev = false`).
    #[allow(dead_code)]
    pub fn sync_world(&mut self, world: &Skirmish) {
        let alive: Vec<&Unit> = world.units().collect();
        self.sync_world_with_alive(world, &alive);
    }

    /// Same as [`Self::sync_world`], reusing an already-collected `alive = world.units().collect()`.
    pub fn sync_world_with_alive(&mut self, world: &Skirmish, alive: &[&Unit]) {
        self.sync_world_with_alive_pooled(world, alive, None);
    }

    /// [`Self::sync_world_with_alive`]; with `pool`, the per-unit pass of a consecutive tick
    /// runs in parallel chunks (same result: each unit's snapshot depends only on itself and
    /// its previous snapshot).
    pub fn sync_world_with_alive_pooled(
        &mut self,
        world: &Skirmish,
        alive: &[&Unit],
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        let tick = world.tick();
        if self.curr_tick == Some(tick)
            && self.unit_ids.len() == alive.len()
            && self.unit_ids.first() == alive.first().map(|u| &u.id)
            && self.unit_ids.last() == alive.last().map(|u| &u.id)
        {
            return;
        }

        if let Some(prev_tick) = self.curr_tick
            && tick == prev_tick.saturating_add(1)
        {
            self.sync_consecutive(world, alive, tick, pool);
        } else {
            self.sync_fresh(world, alive, tick);
        }
    }

    fn sync_fresh(&mut self, world: &Skirmish, alive: &[&Unit], tick: u64) {
        self.prev_units.clear();
        self.curr_units.clear();
        self.unit_ids.clear();
        self.unit_motions.clear();
        self.curr_units.reserve(alive.len());
        self.unit_ids.reserve(alive.len());
        self.unit_motions.reserve(alive.len());
        for &u in alive {
            let snap = snapshot_unit(u, None);
            let vel = fallback_unit_vel(u);
            self.unit_ids.push(u.id);
            self.unit_motions.push(UnitMotion::snapped_from(&snap, vel));
            self.curr_units.push(snap);
        }

        let scale = SCALE as f32;
        self.prev_projs.clear();
        self.curr_projs.clear();
        self.proj_ids.clear();
        self.proj_motions.clear();
        for p in world.projectiles() {
            let xz = [p.pos.x as f32 / scale, p.pos.y as f32 / scale];
            let y = p.z as f32 / scale;
            let tf = (p.ticks_lived as f32 / p.total_ticks.max(1) as f32).clamp(0.0, 1.0);
            self.curr_projs.push(ProjSnap { id: p.id, xz, y, ticks_lived: p.ticks_lived });
            self.proj_ids.push(p.id);
            self.proj_motions.push(ProjMotion {
                prev_xz: xz,
                curr_xz: xz,
                prev_y: y,
                curr_y: y,
                prev_t_frac: tf,
                curr_t_frac: tf,
                snapped: true,
            });
        }

        self.curr_tick = Some(tick);
        self.has_prev = false;
        self.post_sim_secs = 0.0;
    }

    fn sync_consecutive(
        &mut self,
        world: &Skirmish,
        alive: &[&Unit],
        tick: u64,
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        std::mem::swap(&mut self.prev_units, &mut self.curr_units);
        self.curr_units.clear();
        self.unit_ids.clear();
        self.unit_motions.clear();
        self.curr_units.reserve(alive.len());
        self.unit_ids.reserve(alive.len());
        self.unit_motions.reserve(alive.len());

        // One unit: its snapshot and motion from its previous snapshot (`prev` ascends by id;
        // `pi` is the merge cursor).
        let step = |u: &Unit, prev_units: &[UnitSnap], pi: &mut usize| -> (UnitSnap, UnitMotion) {
            while *pi < prev_units.len() && prev_units[*pi].id < u.id {
                *pi += 1;
            }
            let prev = prev_units.get(*pi).filter(|p| p.id == u.id);
            let mut cur = snapshot_unit(u, prev);
            apply_work_facing(&mut cur, prev, u, world);
            let motion = build_unit_motion(prev, &cur, u);
            (cur, motion)
        };
        const PAR_MIN: usize = 512;
        match pool.filter(|p| p.threads() > 1 && alive.len() >= 2 * PAR_MIN) {
            Some(pool) => {
                // Placeholder fill, overwritten chunk by chunk below.
                let n = alive.len();
                self.unit_ids.extend(alive.iter().map(|u| u.id));
                let blank = snapshot_unit(alive[0], None);
                self.curr_units.resize(n, blank);
                self.unit_motions.resize(n, UnitMotion::snapped_from(&blank, [0.0, 0.0]));
                let chunk = (n / (pool.threads() * 2)).max(PAR_MIN);
                type Slot<'a> = std::sync::Mutex<(usize, &'a mut [UnitSnap], &'a mut [UnitMotion])>;
                let work: Vec<Slot<'_>> = self
                    .curr_units
                    .chunks_mut(chunk)
                    .zip(self.unit_motions.chunks_mut(chunk))
                    .enumerate()
                    .map(|(ci, (c, m))| std::sync::Mutex::new((ci * chunk, c, m)))
                    .collect();
                let prev_units = &self.prev_units[..];
                pool.scoped_for_each(work.len(), &|ci| {
                    let mut g = work[ci].lock().unwrap_or_else(|e| e.into_inner());
                    let (start, ref mut cs, ref mut ms) = *g;
                    let mut pi = prev_units.partition_point(|p| p.id < alive[start].id);
                    for (k, (c, m)) in cs.iter_mut().zip(ms.iter_mut()).enumerate() {
                        (*c, *m) = step(alive[start + k], prev_units, &mut pi);
                    }
                });
            }
            None => {
                let mut pi = 0usize;
                for &u in alive {
                    let (cur, motion) = step(u, &self.prev_units, &mut pi);
                    self.unit_ids.push(u.id);
                    self.unit_motions.push(motion);
                    self.curr_units.push(cur);
                }
            }
        }

        std::mem::swap(&mut self.prev_projs, &mut self.curr_projs);
        self.curr_projs.clear();
        self.proj_ids.clear();
        self.proj_motions.clear();

        let scale = SCALE as f32;
        let mut ppi = 0usize;
        let prev_plen = self.prev_projs.len();
        for p in world.projectiles() {
            while ppi < prev_plen && self.prev_projs[ppi].id < p.id {
                ppi += 1;
            }
            let prev = (ppi < prev_plen && self.prev_projs[ppi].id == p.id).then(|| &self.prev_projs[ppi]);
            let curr_xz = [p.pos.x as f32 / scale, p.pos.y as f32 / scale];
            let curr_y = p.z as f32 / scale;
            let den = p.total_ticks.max(1) as f32;
            let curr_t = (p.ticks_lived as f32 / den).clamp(0.0, 1.0);
            let motion = if let Some(pp) = prev
                && p.ticks_lived >= pp.ticks_lived
            {
                ProjMotion {
                    prev_xz: pp.xz,
                    curr_xz,
                    prev_y: pp.y,
                    curr_y,
                    prev_t_frac: (pp.ticks_lived as f32 / den).clamp(0.0, 1.0),
                    curr_t_frac: curr_t,
                    snapped: false,
                }
            } else if p.ticks_lived == 1 {
                // `step_weapons` spawns a projectile and `step_projectiles` advances it 1 tick
                // within the same sim tick, so tick 0 was `p.start`!
                ProjMotion {
                    prev_xz: [p.start.x as f32 / scale, p.start.y as f32 / scale],
                    curr_xz,
                    prev_y: p.start_z as f32 / scale,
                    curr_y,
                    prev_t_frac: 0.0,
                    curr_t_frac: curr_t,
                    snapped: false,
                }
            } else {
                ProjMotion {
                    prev_xz: curr_xz,
                    curr_xz,
                    prev_y: curr_y,
                    curr_y,
                    prev_t_frac: curr_t,
                    curr_t_frac: curr_t,
                    snapped: true,
                }
            };
            self.curr_projs.push(ProjSnap { id: p.id, xz: curr_xz, y: curr_y, ticks_lived: p.ticks_lived });
            self.proj_ids.push(p.id);
            self.proj_motions.push(motion);
        }

        self.curr_tick = Some(tick);
        self.has_prev = true;
        self.post_sim_secs = 0.0;
    }

    /// O(1) visual transform lookup when `idx` is the unit's position in `world.units()`.
    #[inline]
    pub fn unit_visual_aligned(&self, idx: usize, u: &Unit) -> UnitVisual {
        if self.unit_ids.get(idx) == Some(&u.id) {
            return self.unit_motions[idx].eval(self.alpha());
        }
        self.unit_visual(u)
    }

    /// Visual transform of unit `u` at the current sub-tick `alpha` (O(log N) binary search).
    #[inline]
    pub fn unit_visual(&self, u: &Unit) -> UnitVisual {
        if let Ok(idx) = self.unit_ids.binary_search(&u.id) {
            self.unit_motions[idx].eval(self.alpha())
        } else {
            raw_unit_visual(u)
        }
    }

    /// Interpolated horizontal world position `(x, z)` in meters for unit `u`.
    #[inline]
    pub fn unit_visual_xz(&self, u: &Unit) -> (f32, f32) {
        let v = self.unit_visual(u);
        (v.xz[0], v.xz[1])
    }

    /// O(1) visual transform lookup when `idx` is the projectile's position in `world.projectiles()`.
    #[inline]
    pub fn proj_visual_aligned(&self, idx: usize, p: &Projectile) -> ProjVisual {
        if self.proj_ids.get(idx) == Some(&p.id) {
            return self.proj_motions[idx].eval(self.alpha());
        }
        self.proj_visual(p)
    }

    /// Visual transform of projectile `p` at the current sub-tick `alpha`.
    #[inline]
    pub fn proj_visual(&self, p: &Projectile) -> ProjVisual {
        if let Ok(idx) = self.proj_ids.binary_search(&p.id) {
            self.proj_motions[idx].eval(self.alpha())
        } else {
            raw_proj_visual(p)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::skirmish::{ArmySetup, Command, Skirmish};
    use std::f32::consts::PI;

    fn mini_world(seed: u64) -> Skirmish {
        Skirmish::new(
            crate::skirmish::tests::test_catalog(),
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (60 * SCALE, 60 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
            ],
            seed,
        )
        .unwrap()
    }

    #[test]
    fn shortest_arc_angle_blending_crosses_pi_seam_cleanly() {
        // +170 deg to -170 deg is a +20 deg turn across +pi/-pi, NOT a -340 deg spin through 0.
        let from = 170.0_f32.to_radians();
        let to = (-170.0_f32).to_radians();
        let mid = lerp_angle(from, to, 0.5);
        assert!((mid.abs() - PI).abs() < 1e-4, "expected +/-pi, got {mid}");

        let q1 = lerp_angle(from, to, 0.25);
        assert!((q1 - 175.0_f32.to_radians()).abs() < 1e-4, "expected 175 deg, got {}", q1.to_degrees());

        let q3 = lerp_angle(from, to, 0.75);
        assert!((q3 - (-175.0_f32).to_radians()).abs() < 1e-4, "expected -175 deg, got {}", q3.to_degrees());

        // Reverse direction: -170 deg to +170 deg goes through +/-pi as well.
        let mid_rev = lerp_angle(to, from, 0.5);
        assert!((mid_rev.abs() - PI).abs() < 1e-4, "expected +/-pi, got {mid_rev}");

        // Endpoints match exact inputs.
        assert!((shortest_angle_delta(lerp_angle(from, to, 0.0), from)).abs() < 1e-5);
        assert!((shortest_angle_delta(lerp_angle(from, to, 1.0), to)).abs() < 1e-5);
    }

    #[test]
    fn sim_clock_alpha_across_speeds_pause_multistep_and_stall() {
        let mut clock = SimClock::new();
        let mut tick = 0u64;

        // 60 fps at 1x speed (10 Hz sim): 6 frames per tick, uniform 1/6 increments.
        // Note: 12 * (1/60 * 10) can land at 1.9999999999999998 in IEEE 754 (tick=1, alpha=1.0),
        // which represents the exact same continuous sim time 2.0 as (tick=2, alpha=0.0).
        let mut continuous_ticks = Vec::new();
        for _ in 0..18 {
            clock.advance(1.0 / 60.0, 1, true, tick, |t, _| {
                tick = t + 1;
                tick
            });
            continuous_ticks.push(tick as f64 + f64::from(clock.alpha()));
        }
        assert!(tick >= 2);
        for (i, &ct) in continuous_ticks.iter().enumerate() {
            let expected = (i + 1) as f64 / 6.0;
            assert!((ct - expected).abs() < 1e-4, "frame {i}: got {ct}, expected {expected}");
        }

        // Pause freezes alpha at exact sub-tick position without snapping backwards.
        let frozen_alpha = clock.alpha();
        let adv_pause = clock.advance(0.05, 1, false, tick, |t, _| t + 1);
        assert_eq!(adv_pause.steps, 0);
        assert_eq!(clock.alpha(), frozen_alpha);

        // Changing game speed mid-tick (1x -> 4x) does not pop or jump alpha.
        let mut clock_spd = SimClock::new();
        clock_spd.advance(0.04, 1, true, tick, |t, _| t + 1); // alpha = 0.4
        assert!((clock_spd.alpha() - 0.4).abs() < 1e-5);
        let adv_4x = clock_spd.advance(0.01, 4, true, tick, |t, _| t + 1); // +0.4 ticks -> alpha = 0.8, 0 steps!
        assert_eq!(adv_4x.steps, 0);
        assert!((clock_spd.alpha() - 0.8).abs() < 1e-5);

        // Multi-step frame (2.5 ticks in one frame at 1x): steps twice, marks last step, leaves 0.5.
        let mut clock_multi = SimClock::new();
        let mut last_flags = Vec::new();
        let mut t_m = 10u64;
        let adv_m = clock_multi.advance(0.25, 1, true, t_m, |t, is_last| {
            last_flags.push(is_last);
            t_m = t + 1;
            t_m
        });
        assert_eq!(adv_m.steps, 2);
        assert_eq!(last_flags, vec![false, true]);
        assert!((clock_multi.alpha() - 0.5).abs() < 1e-5);

        // Cap at 8 steps per frame on huge dt (e.g. 8x speed + 0.25s hitch = 20 ticks).
        let mut clock_cap = SimClock::new();
        let mut t_c = 0u64;
        let adv_c = clock_cap.advance(0.25, 8, true, t_c, |t, _| {
            t_c = t + 1;
            t_c
        });
        assert_eq!(adv_c.steps, 8);
        assert_eq!(clock_cap.alpha(), 1.0);

        // Lockstep stall (step returns unchanged tick): holds at alpha = 1.0 cleanly, no wrap-back.
        let mut clock_stall = SimClock::new();
        let adv_s = clock_stall.advance(0.15, 1, true, 50, |t, _| t);
        assert_eq!(adv_s.steps, 0);
        assert_eq!(clock_stall.alpha(), 1.0);

        // Catch-up burst (tick jumps by > 1): signals discontinuity and resets alpha to 0.
        let mut clock_jump = SimClock::new();
        let adv_j = clock_jump.advance(0.15, 1, true, 50, |t, _| t + 20);
        assert!(adv_j.discontinuity);
        assert_eq!(clock_jump.alpha(), 0.0);
    }

    /// SEB-135: a stationary builder is drawn facing its build site, without the sim heading
    /// (and so the state hash) changing for it.
    #[test]
    fn pooled_sync_matches_the_serial_pass() {
        let mut w = mini_world(3);
        let mut ids = Vec::new();
        for i in 0..1_200i64 {
            let pos = ((20 + i % 40 * 5) * SCALE, (20 + i / 40 * 5) * SCALE);
            if let Some(id) = w.spawn_unit((i % 2) as ArmyId, "RA", pos) {
                ids.push(id);
            }
        }
        assert!(ids.len() > 1_024, "enough units for the parallel path");
        w.issue(0, crate::skirmish::Command::Move { units: ids.clone(), x: 128 * SCALE, y: 128 * SCALE, queue: false });
        let pool = crate::jobs::WorkerPool::new(4);
        let (mut serial, mut pooled) = (RenderInterp::default(), RenderInterp::default());
        for _ in 0..4 {
            w.step();
            let alive: Vec<&Unit> = w.units().collect();
            serial.sync_world_with_alive(&w, &alive);
            pooled.sync_world_with_alive_pooled(&w, &alive, Some(&pool));
            assert_eq!(serial.unit_ids, pooled.unit_ids);
            assert_eq!(format!("{:?}", serial.curr_units), format!("{:?}", pooled.curr_units));
            assert_eq!(format!("{:?}", serial.unit_motions), format!("{:?}", pooled.unit_motions));
        }
    }

    #[test]
    fn builder_is_drawn_facing_its_work_and_eases_back() {
        let mut w = mini_world(1);
        let acu = w.commander_of(0).unwrap().id;
        let (px, py) = (w.unit(acu).unwrap().pos.x, w.unit(acu).unwrap().pos.y);
        // A site to the side (+x, small +y) so facing it needs a visible turn.
        let (sx, sy) = (px + 6 * SCALE, py + SCALE);
        w.issue(0, Command::Build { builder: acu, unit_type: "RF".into(), x: sx, y: sy, queue: false });
        let mut interp = RenderInterp::default();
        interp.sync_world(&w);
        let mut faced = false;
        for _ in 0..400 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            let u = w.unit(acu).unwrap();
            if u.moving
                || u.cur_speed != 0
                || !matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Build { .. }))
            {
                continue;
            }
            interp.set_alpha(1.0);
            let h = interp.unit_visual(u).heading;
            let (dx, dz) = (sx as f32 - u.pos.x as f32, sy as f32 - u.pos.y as f32);
            let want = dx.atan2(dz);
            if shortest_angle_delta(h, want).abs() < 0.05 {
                // The resting turret (a commander's torso and arms) turns with the hull.
                let ty = interp.unit_visual(u).turret_yaw;
                assert!(shortest_angle_delta(ty, want).abs() < 0.05, "torso {ty} still off the site at {want}");
                faced = true;
                break;
            }
        }
        assert!(faced, "the building ACU never turned to face its site");
    }

    /// Owner playtest: a builder on its way to a queued site is drawn with the sim heading. It
    /// used to swing toward the far site in every short halt and back when it walked on.
    #[test]
    fn builder_walking_to_a_far_site_keeps_the_sim_heading() {
        let mut w = mini_world(1);
        let acu = w.commander_of(0).unwrap().id;
        let (px, py) = (w.unit(acu).unwrap().pos.x, w.unit(acu).unwrap().pos.y);
        w.issue(
            0,
            Command::Build {
                builder: acu,
                unit_type: "RP".into(),
                x: px + 60 * SCALE,
                y: py + 40 * SCALE,
                queue: false,
            },
        );
        let mut interp = RenderInterp::default();
        interp.sync_world(&w);
        let mut checked = 0;
        for _ in 0..120 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            let u = w.unit(acu).unwrap();
            if u.build.is_some() {
                break;
            }
            interp.set_alpha(1.0);
            let v = interp.unit_visual(u);
            let sim = wrap_angle_pi(u.heading_mrad as f32 / 1000.0);
            assert!(shortest_angle_delta(v.heading, sim).abs() < 1e-3, "drawn {} vs sim {sim}", v.heading);
            checked += 1;
        }
        assert!(checked > 20, "the ACU started building at once; the site is not far enough");
    }

    /// Owner playtest: a commander told to build where it stands walks off the site, turns to
    /// face it and stays that way. The turns must not add up to a circle.
    #[test]
    fn builder_leaving_its_own_site_does_not_go_round_in_a_circle() {
        let mut w = mini_world(1);
        let acu = w.commander_of(0).unwrap().id;
        let (px, py) = (w.unit(acu).unwrap().pos.x, w.unit(acu).unwrap().pos.y);
        w.issue(0, Command::Build { builder: acu, unit_type: "RF".into(), x: px, y: py, queue: false });
        let mut interp = RenderInterp::default();
        interp.sync_world(&w);
        interp.set_alpha(1.0);
        let mut last = interp.unit_visual(w.unit(acu).unwrap()).heading;
        let (mut sum, mut lo, mut hi) = (0.0f32, 0.0f32, 0.0f32);
        let (mut built, mut idle, mut after) = (false, 0, None);
        for _ in 0..20_000 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
            interp.set_alpha(1.0);
            let u = w.unit(acu).unwrap();
            let h = interp.unit_visual(u).heading;
            sum += shortest_angle_delta(last, h);
            (lo, hi, last) = (lo.min(sum), hi.max(sum), h);
            built |= u.build.is_some();
            if built && u.orders.is_empty() {
                let first = *after.get_or_insert(h);
                assert!(shortest_angle_delta(first, h).abs() < 1e-3, "turned back after the work");
                idle += 1;
                if idle > 60 {
                    break;
                }
            }
        }
        assert!(built && idle > 60, "the factory was not finished");
        assert!(hi - lo < 1.1 * std::f32::consts::PI, "turned through {} rad", hi - lo);
        // It walks off again and ends on the sim heading.
        w.issue(0, Command::Move { units: vec![acu], x: px + 30 * SCALE, y: py + 20 * SCALE, queue: false });
        for _ in 0..60 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
        }
        interp.set_alpha(1.0);
        let u = w.unit(acu).unwrap();
        let sim = wrap_angle_pi(u.heading_mrad as f32 / 1000.0);
        assert!(shortest_angle_delta(interp.unit_visual(u).heading, sim).abs() < 1e-3);
    }

    #[test]
    fn first_frame_and_consecutive_tick_interpolation_work_cleanly() {
        let mut w = mini_world(1);
        let tank = w.spawn_unit(0, "RT", (80 * SCALE, 80 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![tank], x: 160 * SCALE, y: 80 * SCALE, queue: false });

        let mut interp = RenderInterp::default();
        // First frame (no prev tick): renders directly at curr even when alpha = 0.0.
        interp.sync_world(&w);
        interp.set_alpha(0.0);
        assert!(!interp.has_prev());
        let v0 = interp.unit_visual(w.unit(tank).unwrap());
        assert!(v0.snapped);
        assert!((v0.xz[0] - 80.0).abs() < 1e-4 && (v0.xz[1] - 80.0).abs() < 1e-4);

        // Advance a few ticks until the tank is moving at steady speed.
        for _ in 0..5 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
        }
        assert!(interp.has_prev());
        let u = w.unit(tank).unwrap();
        interp.set_alpha(0.0);
        let va = interp.unit_visual(u);
        interp.set_alpha(0.5);
        let vm = interp.unit_visual(u);
        interp.set_alpha(1.0);
        let vb = interp.unit_visual(u);
        assert!(!vm.snapped);
        assert!(vb.xz[0] > va.xz[0] + 0.05, "tank must advance between ticks");
        let mid_x = 0.5 * (va.xz[0] + vb.xz[0]);
        assert!((vm.xz[0] - mid_x).abs() < 1e-4, "alpha=0.5 must be exact midpoint");
        assert!((vb.xz[0] - u.pos.x as f32 / SCALE as f32).abs() < 1e-4, "alpha=1.0 equals curr sim pos");
    }

    #[test]
    fn discontinuities_snap_without_smearing() {
        // 1. Teleport / phase-gate large jump snaps.
        let p = UnitSnap {
            id: 1,
            xz: [50.0, 50.0],
            altitude: 0.0,
            heading: 0.0,
            bank: 0.0,
            turret_yaw: 0.0,
            army: 0,
            carried_by: None,
            teleport_progress: 0,
            gate_charge: 0,
            max_step_m: 0.4,
            has_heading: true,
            work_facing: false,
            sim_heading: 0.0,
            turn_sign: 0.0,
            releasing: false,
        };
        let mut c = p;
        c.xz = [120.0, 50.0];
        assert!(is_unit_discontinuity(&p, &c), "large teleport jump must snap");

        // 2. Short FA teleport and Phase Gate transit detected via charge transition even within step budget.
        let mut p_tp = p;
        p_tp.teleport_progress = 10;
        let mut c_tp = p;
        c_tp.xz = [51.0, 50.0];
        c_tp.teleport_progress = 0;
        assert!(is_unit_discontinuity(&p_tp, &c_tp), "short teleport completion must snap");

        let mut p_gate = p;
        p_gate.gate_charge = 19;
        let mut c_gate = p;
        c_gate.xz = [51.0, 50.0];
        c_gate.gate_charge = 0;
        assert!(is_unit_discontinuity(&p_gate, &c_gate), "phase-gate transit must snap");

        // 3. Transport load & unload snap.
        let mut c_load = p;
        c_load.carried_by = Some(99);
        assert!(is_unit_discontinuity(&p, &c_load), "transport load must snap");
        assert!(is_unit_discontinuity(&c_load, &p), "transport unload must snap");

        // 4. Handed to another army (`GiveUnits`) snaps.
        let mut c_army = p;
        c_army.army = 1;
        assert!(is_unit_discontinuity(&p, &c_army), "army transfer must snap");

        // 5. Normal 1-tick step is continuous (does NOT snap).
        let mut c_norm = p;
        c_norm.xz = [50.35, 50.0];
        assert!(!is_unit_discontinuity(&p, &c_norm), "normal movement must interpolate");

        // 6. Non-consecutive tick jump (replay seek / fast-forward / rejoin catch-up) snaps.
        let mut w = mini_world(2);
        let tank = w.spawn_unit(0, "RT", (80 * SCALE, 80 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![tank], x: 180 * SCALE, y: 80 * SCALE, queue: false });
        let mut interp = RenderInterp::default();
        interp.sync_world(&w);
        w.run(10); // jump 10 ticks without stepping interp
        interp.sync_world(&w);
        assert!(!interp.has_prev(), "multi-tick jump must clear prev snapshot");
        interp.set_alpha(0.0);
        let u = w.unit(tank).unwrap();
        let v = interp.unit_visual(u);
        assert!(v.snapped);
        assert!((v.xz[0] - u.pos.x as f32 / SCALE as f32).abs() < 1e-4, "must snap to curr after seek jump");
    }

    #[test]
    fn render_time_is_continuous_across_tick_boundaries() {
        let mut w = mini_world(3);
        let mut interp = RenderInterp::default();
        interp.sync_world(&w);
        assert!((interp.render_time(0) - 0.0).abs() < 1e-6);

        interp.capture_before_step(&w);
        w.step();
        interp.sync_world(&w);
        interp.set_alpha(0.0);
        assert!((interp.render_time(1) - 0.0).abs() < 1e-6);
        interp.set_alpha(0.5);
        assert!((interp.render_time(1) - 0.05).abs() < 1e-6);
        interp.set_alpha(1.0);
        let t_end = interp.render_time(1);
        assert!((t_end - 0.1).abs() < 1e-6);

        interp.capture_before_step(&w);
        w.step();
        interp.sync_world(&w);
        interp.set_alpha(0.0);
        let t_next_start = interp.render_time(2);
        assert!((t_next_start - t_end).abs() < 1e-6, "render_time must be seamless across tick boundary");
    }

    #[test]
    fn give_units_triggers_discontinuity_in_live_world() {
        let setups = [
            ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 0, start: (70 * SCALE, 50 * SCALE), team: 0 },
            ArmySetup { name: "C".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
        ];
        let mut w = Skirmish::new(
            crate::skirmish::tests::test_catalog(),
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &setups,
            4,
        )
        .unwrap();
        let t1 = w.spawn_unit(0, "RT", (80 * SCALE, 80 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![t1], x: 160 * SCALE, y: 80 * SCALE, queue: false });
        let mut interp = RenderInterp::default();
        interp.sync_world(&w);
        for _ in 0..3 {
            interp.capture_before_step(&w);
            w.step();
            interp.sync_world(&w);
        }
        assert!(!interp.unit_visual(w.unit(t1).unwrap()).snapped);

        w.issue(0, Command::GiveUnits { units: vec![t1], to: 1 });
        interp.capture_before_step(&w);
        w.step();
        interp.sync_world(&w);
        let v = interp.unit_visual(w.unit(t1).unwrap());
        assert!(v.snapped, "unit handed to another army must snap");
    }
}
