//! Phase 104: scripted solution players of the built-in challenges.
//!
//! Each solution is a small deterministic controller ([`Solver`]): every tick it looks at the
//! world (read-only) and returns the human army's commands. It is not a recording — the replay
//! is produced from it at run time (`farust challenge solve ID` / `suite`), so it can never go
//! stale against the sim rules; the test `phase104_exit_every_solution_reaches_gold` plays all
//! of them and checks the recorded replays.
//!
//! The shared pieces: [`BuildPlan`] (a build order executed by idle builders: extractors on
//! the nearest free mass points, structures on the nearest free site to an anchor, factory
//! production, upgrades), [`Combat`] (focus fire by target priority, optional kiting by
//! weapon cooldown, retreat of damaged units) and a few unit queries.

use std::collections::{BTreeMap, BTreeSet};

use crate::challenge::Solver;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, Command, Role, Skirmish, Unit, UnitId};

const U: i64 = SCALE;

// ---------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------

pub(crate) fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dz) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dz * dz
}

pub(crate) fn pos(u: &Unit) -> (i64, i64) {
    (u.pos.x, u.pos.y)
}

pub(crate) fn mine<'a>(w: &'a Skirmish, me: ArmyId) -> impl Iterator<Item = &'a Unit> + 'a {
    w.units().filter(move |u| u.alive && u.army == me && u.carried_by.is_none())
}

pub(crate) fn hostile<'a>(w: &'a Skirmish, me: ArmyId) -> impl Iterator<Item = &'a Unit> + 'a {
    w.units().filter(move |u| u.alive && u.carried_by.is_none() && w.are_enemies(me, u.army) && u.targetable_by(me))
}

fn is_builder(u: &Unit) -> bool {
    matches!(u.role, Role::Commander | Role::Engineer)
}

fn idle_builder(u: &Unit) -> bool {
    is_builder(u) && u.orders.is_empty() && u.build.is_none()
}

/// Nearest free site for `ty` around `anchor` (rings of the structure's spacing).
pub(crate) fn find_site(w: &Skirmish, ty: &str, anchor: (i64, i64), reserved: &[(i64, i64)]) -> Option<(i64, i64)> {
    let t = w.catalog().get(ty)?;
    let (bw, bh) = t.box_size();
    let sx = bw.max(2 * U) + U;
    let sz = bh.max(2 * U) + U;
    let base = t.snap_pos(anchor.0, anchor.1);
    for ring in 0..=16i64 {
        let mut best: Option<((i64, i64), i128)> = None;
        for dz in -ring..=ring {
            for dx in -ring..=ring {
                if dx.abs() != ring && dz.abs() != ring {
                    continue;
                }
                let p = t.snap_pos(base.0 + dx * sx, base.1 + dz * sz);
                if reserved.iter().any(|r| (r.0 - p.0).abs() < sx && (r.1 - p.1).abs() < sz) {
                    continue;
                }
                if w.site_is_free(ty, p.0, p.1) {
                    let d = d2(p, anchor);
                    if best.is_none_or(|(_, bd)| d < bd) {
                        best = Some((p, d));
                    }
                }
            }
        }
        if let Some((p, _)) = best {
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Build orders
// ---------------------------------------------------------------------------

/// Where a build step goes.
#[derive(Debug, Clone)]
pub(crate) enum Site {
    /// The nearest free mass point to the builder (within `max` metres of `near`).
    Mass { near: (i64, i64), max: i64 },
    /// The nearest free hydrocarbon point to `near`.
    Hydro { near: (i64, i64) },
    /// The nearest free site to this anchor.
    Near((i64, i64)),
}

/// One step of a build order.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    /// A builder (`by`: `None` = any idle builder, `Some(type)` = only that type) builds `ty`.
    Build { ty: String, at: Site, by: Option<String> },
    /// Every factory of `factory` type (when it exists) queues `n` of `unit`.
    Produce { factory: String, unit: String, n: u32 },
    /// Upgrade one unit of type `from` to `to`.
    Upgrade { from: String, to: String },
}

pub(crate) fn build(ty: &str, at: Site) -> Step {
    Step::Build { ty: ty.into(), at, by: None }
}

pub(crate) fn build_by(by: &str, ty: &str, at: Site) -> Step {
    Step::Build { ty: ty.into(), at, by: Some(by.into()) }
}

/// A sequential build order: each step is handed to the next idle builder; production and
/// upgrade steps are issued once their unit exists; idle builders left over assist the
/// newest construction (or reclaim nothing and wait).
#[derive(Debug, Clone, Default)]
pub(crate) struct BuildPlan {
    pub steps: Vec<Step>,
    pub next: usize,
    /// Idle builders assist work in progress.
    pub assist: bool,
    reserved: Vec<(i64, i64)>,
    claimed_mass: BTreeSet<usize>,
}

impl BuildPlan {
    pub fn new(steps: Vec<Step>) -> Self {
        Self { steps, next: 0, assist: true, ..Default::default() }
    }

    pub fn think(&mut self, w: &Skirmish, me: ArmyId, out: &mut Vec<Command>) {
        // Reserved sites expire once a structure stands there.
        self.reserved.retain(|r| {
            !w.units().any(|u| u.alive && u.role.is_structure() && d2(pos(u), *r) < (2 * U as i128).pow(2))
        });
        let mut idle: Vec<&Unit> = mine(w, me).filter(|u| idle_builder(u)).collect();
        idle.sort_by_key(|u| u.id);
        let mut busy: BTreeSet<UnitId> = BTreeSet::new();
        while self.next < self.steps.len() {
            match self.steps[self.next].clone() {
                Step::Build { ty, at, by } => {
                    let Some(b) =
                        idle.iter().find(|u| !busy.contains(&u.id) && by.as_ref().is_none_or(|t| &u.type_id == t))
                    else {
                        break;
                    };
                    let target = match at {
                        Site::Mass { near, max } => {
                            let mut pts: Vec<(usize, (i64, i64))> = w
                                .mass_points()
                                .iter()
                                .copied()
                                .enumerate()
                                .filter(|(i, p)| {
                                    w.mass_claim(*i).is_none()
                                        && !self.claimed_mass.contains(i)
                                        && d2(*p, near) <= (max as i128).pow(2)
                                })
                                .collect();
                            pts.sort_by_key(|(i, p)| (d2(*p, pos(b)), *i));
                            pts.first().map(|(i, p)| {
                                self.claimed_mass.insert(*i);
                                *p
                            })
                        }
                        Site::Hydro { near } => w.nearest_free_hydro_point(near, 400 * U).map(|(_, p)| p),
                        Site::Near(anchor) => find_site(w, &ty, anchor, &self.reserved),
                    };
                    let Some((x, y)) = target else {
                        // Nothing left to place this on: skip the step.
                        self.next += 1;
                        continue;
                    };
                    self.reserved.push((x, y));
                    busy.insert(b.id);
                    out.push(Command::Build { builder: b.id, unit_type: ty, x, y, queue: false });
                    self.next += 1;
                }
                Step::Produce { factory, unit, n } => {
                    let facs: Vec<UnitId> = mine(w, me).filter(|u| u.type_id == factory).map(|u| u.id).collect();
                    if facs.is_empty() {
                        break;
                    }
                    for f in facs {
                        out.push(Command::Produce { factory: f, unit_type: unit.clone(), count: n });
                    }
                    self.next += 1;
                }
                Step::Upgrade { from, to } => {
                    let Some(u) = mine(w, me).find(|u| u.type_id == from && u.build.is_none()) else {
                        break;
                    };
                    out.push(Command::Upgrade { unit: u.id, target_type: to });
                    self.next += 1;
                }
            }
        }
        if self.assist {
            // Leftover idle builders assist the closest builder that is constructing.
            let working: Vec<&Unit> = mine(w, me).filter(|u| u.build.is_some()).collect();
            for b in idle.iter().filter(|u| !busy.contains(&u.id) && u.role == Role::Engineer) {
                if let Some(t) = working.iter().filter(|t| t.id != b.id).min_by_key(|t| (d2(pos(t), pos(b)), t.id)) {
                    out.push(Command::Assist { units: vec![b.id], target: t.id, queue: false });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Combat
// ---------------------------------------------------------------------------

/// Focus fire by priority, with optional kiting.
#[derive(Debug, Clone, Default)]
pub(crate) struct Combat {
    /// Target types first (in order); others by distance.
    pub priority: Vec<String>,
    /// Kite: when the closest threat is within its range + this margin and our weapon is
    /// reloading, step away.
    pub kite_margin: Option<i64>,
    /// Re-issue period in ticks.
    pub every: u64,
    /// With nothing to shoot at, attack-move here.
    pub advance: Option<(i64, i64)>,
    /// Among equal-priority targets prefer the most damaged one (focus fire).
    pub focus_weakest: bool,
    /// Only engage hostiles within this distance of the unit (None = anywhere).
    pub leash: Option<i64>,
    /// Walk to well inside weapon range before attacking.
    pub close_in: bool,
    /// Only engage hostiles within this radius of this point (a defended zone).
    pub guard: Option<((i64, i64), i64)>,
    /// Last order per unit: (target, tick).
    last: BTreeMap<UnitId, (UnitId, u64)>,
}

impl Combat {
    pub fn new(priority: &[&str]) -> Self {
        Self { priority: priority.iter().map(|s| s.to_string()).collect(), every: 5, ..Default::default() }
    }

    fn rank(&self, t: &Unit) -> usize {
        self.priority.iter().position(|p| *p == t.type_id).unwrap_or(self.priority.len())
    }

    /// Orders `units` (ids of our combat units) against visible hostiles.
    pub fn think(&mut self, w: &Skirmish, me: ArmyId, units: &[UnitId], out: &mut Vec<Command>) {
        let tick = w.tick();
        if !tick.is_multiple_of(self.every.max(1)) {
            return;
        }
        let foes: Vec<&Unit> = hostile(w, me).collect();
        for &id in units {
            let Some(u) = w.unit(id).filter(|u| u.alive) else {
                continue;
            };
            let in_leash = |f: &Unit| {
                self.leash.is_none_or(|r| d2(pos(f), pos(u)) <= (r as i128).pow(2))
                    && self.guard.is_none_or(|(g, r)| d2(pos(f), g) <= (r as i128).pow(2))
            };
            if !foes.iter().any(|f| in_leash(f)) {
                if let Some(p) = self.advance
                    && u.orders.is_empty()
                    && d2(pos(u), p) > (6 * U as i128).pow(2)
                {
                    out.push(Command::AttackMove { units: vec![id], x: p.0, y: p.1, queue: false });
                }
                continue;
            }
            if let Some(margin) = self.kite_margin
                && let Some(th) = foes
                    .iter()
                    .filter(|f| f.can_fire_surface && f.max_range > 0 && !f.role.is_structure())
                    .min_by_key(|f| (d2(pos(f), pos(u)), f.id))
            {
                // Hold the band between the threat's range (+ margin) and our own range:
                // inside it, step straight away — but only while reloading (SEB-5: a
                // re-issued Move cancels the Attack's turn, so a loaded weapon holds and
                // fires instead of spinning).
                let keep = th.max_range + margin;
                let reloading = u.weapons.iter().filter(|w| w.anti_surface).all(|w| w.cooldown > 0);
                if reloading && d2(pos(th), pos(u)) <= (keep as i128).pow(2) {
                    let (dx, dz) = (u.pos.x - th.pos.x, u.pos.y - th.pos.y);
                    let len = ((dx as f64).hypot(dz as f64)).max(1.0);
                    let step = 16.0 * U as f64;
                    let x = u.pos.x + (dx as f64 / len * step) as i64;
                    let z = u.pos.y + (dz as f64 / len * step) as i64;
                    let (sx, sz) = w.size();
                    out.push(Command::Move {
                        units: vec![id],
                        x: x.clamp(U, sx - U),
                        y: z.clamp(U, sz - U),
                        queue: false,
                    });
                    self.last.remove(&id);
                    continue;
                }
            }
            let weak = self.focus_weakest;
            let target = foes
                .iter()
                .filter(|f| in_leash(f))
                .filter(|f| (f.domain_is_air() && u.can_fire_aa) || (!f.domain_is_air() && u.can_fire_surface))
                .min_by_key(|f| {
                    let hp = if weak { f.hp * 1000 / f.max_hp.max(1) } else { 0 };
                    (self.rank(f), hp, d2(pos(f), pos(u)), f.id)
                });
            let Some(t) = target else {
                continue;
            };
            // Close in to well inside weapon range (an Attack order can stall at the edge).
            if self.close_in && !t.domain_is_air() && d2(pos(t), pos(u)) > ((u.max_range - 4 * U).max(U) as i128).pow(2)
            {
                out.push(Command::Move { units: vec![id], x: t.pos.x, y: t.pos.y, queue: false });
                self.last.remove(&id);
                continue;
            }
            if self.last.get(&id).is_some_and(|(lt, at)| *lt == t.id && tick - at < 30) && !u.orders.is_empty() {
                continue;
            }
            self.last.insert(id, (t.id, tick));
            out.push(Command::Attack { units: vec![id], target: t.id, queue: false });
        }
    }
}

trait AirCheck {
    fn domain_is_air(&self) -> bool;
}

impl AirCheck for Unit {
    fn domain_is_air(&self) -> bool {
        self.domain == crate::flowfield::NavDomain::Air
    }
}

// ---------------------------------------------------------------------------
// The solutions
// ---------------------------------------------------------------------------

/// The scripted solution of built-in challenge `id`.
pub fn solver(id: &str) -> Option<Box<dyn Solver>> {
    let s: Box<dyn Solver> = match id {
        "hit_and_run" => Box::new(HitAndRun::default()),
        "mass_rush" => Box::new(PlanSolver::new(mass_rush_plan())),
        "power_surge" => Box::new(PlanSolver::new(power_surge_plan())),
        "tech_up" => Box::new(PlanSolver::new(tech_up_plan())),
        "first_wave" => Box::new(PlanSolver::new(first_wave_plan())),
        "hold_the_ridge" => Box::new(HoldTheRidge::default()),
        "last_light" => Box::new(LastLight::default()),
        "priority_targets" => Box::new(PriorityTargets::default()),
        "overcharge" => Box::new(Overcharger::default()),
        "clear_skies" => Box::new(Fighters::new(&["URA0103"], Some(at(235, 330)), false)),
        "strike_package" => Box::new(StrikePackage::default()),
        "scrapyard" => Box::new(Scrapyard::default()),
        "broadside" => Box::new(Broadside::default()),
        "spider_walk" => Box::new(Fighters::new(&["UAB2301", "UAB2101"], Some(at(370, 385)), false)),
        "colossus" => Box::new(Colossus::default()),
        "bloom_roots" => Box::new(PlanSolver::new(bloom_roots_plan())),
        "rustborn_salvage" => Box::new(RustbornSalvage::default()),
        "lattice_network" => Box::new(PlanSolver::new(lattice_network_plan())),
        _ => return None,
    };
    Some(s)
}

/// Every mobile combat unit of the army.
fn army_ids(w: &Skirmish, me: ArmyId) -> Vec<UnitId> {
    mine(w, me).filter(|u| !u.role.is_structure() && !is_builder(u) && !u.weapons.is_empty()).map(|u| u.id).collect()
}

/// `hit_and_run`: stay in the 3 m band between the Pillars' reach (23 m) and the Auroras' (26 m).
///
/// Rules 52: a tank turns about 90° a second and the Aurora's gun is slaved to the hull (±10°),
/// so every retreat costs a turn about and so does every volley after it, while a Pillar
/// (2.7 m/s) closes the band in a second. The Auroras start facing the Pillars (the mission's
/// `move` goal), fire the moment a Pillar is in reach but not yet in theirs, and step straight
/// back (16 m: far enough to get up to speed after the turn about) as soon as one is within 2 m of its own reach; once they are on their way the
/// Pillars trail them at 0.4 m/s less. A Pillar that has stopped at its post is approached to
/// the middle of the band.
///
/// Rules 54 (SEB-139): a Pillar sees 20 m, so it fires at an Aurora only inside its sight; the
/// retreat starts 2 m outside the shorter of its reach and its sight, and runs at 45° off the
/// Pillar's line of advance, so the attack-moving Pillar walks past instead of following.
///
/// Rules 58 (issue #44): the five Auroras open four abreast instead of three, so the outer ones
/// have further to turn; the retreat starts 3 m outside.
#[derive(Default)]
struct HitAndRun {
    last: BTreeMap<UnitId, (UnitId, u64)>,
}

impl Solver for HitAndRun {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let tick = w.tick();
        let mut out = Vec::new();
        let foes: Vec<&Unit> = hostile(w, me).filter(|f| f.can_fire_surface && !f.role.is_structure()).collect();
        for id in army_ids(w, me) {
            let Some(u) = w.unit(id).filter(|u| u.alive) else { continue };
            let Some(th) = foes.iter().min_by_key(|f| (d2(pos(f), pos(u)), f.id)) else { continue };
            let d = d2(pos(th), pos(u));
            // Where the Pillar can fire and three metres (rules 58; two before): its reach, or (rules 54) its sight
            // when that is shorter (a weapon only acquires what its army sees).
            let danger = th.max_range.min(th.vision_radius + u.radius) + 3 * U;
            if d <= (danger as i128).pow(2) {
                // Inside it: back away from the threat and, rules 54, half to the side, off
                // the Pillar's line of advance (45°): an attack-moving Pillar only turns for
                // what it sees, so it walks on past instead of following.
                let (mut dx, mut dz) = (u.pos.x - th.pos.x, u.pos.y - th.pos.y);
                {
                    let (vx, vz) = (th.vel.0 as f64, th.vel.1 as f64);
                    let vl = vx.hypot(vz);
                    if vl > 0.0 {
                        let (px, pz) = (-vz / vl, vx / vl);
                        let sgn = if (dx as f64) * px + (dz as f64) * pz >= 0.0 { 1.0 } else { -1.0 };
                        let l = (dx as f64).hypot(dz as f64).max(1.0);
                        dx = ((dx as f64 / l + sgn * px) * 1000.0) as i64;
                        dz = ((dz as f64 / l + sgn * pz) * 1000.0) as i64;
                    }
                }
                let len = (dx as f64).hypot(dz as f64).max(1.0);
                let step = 16.0 * U as f64;
                let (sx, sz) = w.size();
                out.push(Command::Move {
                    units: vec![id],
                    x: (u.pos.x + (dx as f64 / len * step) as i64).clamp(U, sx - U),
                    y: (u.pos.y + (dz as f64 / len * step) as i64).clamp(U, sz - U),
                    queue: false,
                });
                self.last.remove(&id);
                continue;
            }
            // In our reach, outside theirs: focus the most damaged Pillar that is in reach.
            let reach = (u.max_range - U / 2).max(U);
            let Some(t) = foes
                .iter()
                .filter(|f| d2(pos(f), pos(u)) <= (reach as i128).pow(2))
                .min_by_key(|f| (f.hp, d2(pos(f), pos(u)), f.id))
            else {
                // Out of reach of all of them: with nothing else to do, walk to the middle of
                // the band (a Pillar that has stopped at its post stays where it is).
                if u.orders.is_empty() {
                    let mid = ((danger + reach) / 2) as f64;
                    let (dx, dz) = (u.pos.x - th.pos.x, u.pos.y - th.pos.y);
                    let len = (dx as f64).hypot(dz as f64).max(1.0);
                    out.push(Command::Move {
                        units: vec![id],
                        x: th.pos.x + (dx as f64 / len * mid) as i64,
                        y: th.pos.y + (dz as f64 / len * mid) as i64,
                        queue: false,
                    });
                    self.last.remove(&id);
                }
                continue;
            };
            if self.last.get(&id).is_some_and(|(lt, at)| *lt == t.id && tick - at < 30) && !u.orders.is_empty() {
                continue;
            }
            self.last.insert(id, (t.id, tick));
            out.push(Command::Attack { units: vec![id], target: t.id, queue: false });
        }
        out
    }
}

/// A pure build-order solution.
struct PlanSolver {
    plan: BuildPlan,
}

impl PlanSolver {
    fn new(steps: Vec<Step>) -> Self {
        Self { plan: BuildPlan::new(steps) }
    }
}

impl Solver for PlanSolver {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut out = Vec::new();
        self.plan.think(w, me, &mut out);
        out
    }
}

fn at(x: i64, z: i64) -> (i64, i64) {
    (x * U, z * U)
}

fn mex_near(x: i64, z: i64, r: i64) -> Site {
    Site::Mass { near: at(x, z), max: r * U }
}

/// `mass_rush` (Aeon, Open Palms ARMY_1): seven extractors, two generators.
fn mass_rush_plan() -> Vec<Step> {
    let mex = || build("UAB1103", mex_near(134, 124, 120));
    let pgen = || build("UAB1101", Site::Near(at(134, 112)));
    vec![mex(), mex(), mex(), pgen(), mex(), mex(), mex(), mex(), pgen()]
}

/// `power_surge` (Cybran, Winter Duel ARMY_1): the hydrocarbon, then generators.
fn power_surge_plan() -> Vec<Step> {
    let pgen = || build("URB1101", Site::Near(at(236, 125)));
    vec![
        build_by("URL0001", "URB1101", Site::Near(at(236, 125))),
        build_by("URL0105", "URB1102", Site::Hydro { near: at(211, 99) }),
        pgen(),
        pgen(),
        pgen(),
        pgen(),
        pgen(),
    ]
}

/// `tech_up` (UEF, Open Palms ARMY_3): extractors and power, a land factory, its upgrade.
fn tech_up_plan() -> Vec<Step> {
    let mex = || build("UEB1103", mex_near(330, 92, 70));
    let pgen = || build("UEB1101", Site::Near(at(340, 102)));
    vec![
        mex(),
        mex(),
        mex(),
        mex(),
        pgen(),
        build_by("UEL0001", "UEB0101", Site::Near(at(330, 110))),
        pgen(),
        pgen(),
        Step::Upgrade { from: "UEB0101".into(), to: "UEB0201".into() },
        mex(),
        pgen(),
    ]
}

/// `first_wave` (Cybran, Winter Duel ARMY_2): extractors, power, two factories of Mantis.
fn first_wave_plan() -> Vec<Step> {
    let mex = || build("URB1103", mex_near(24, 130, 60));
    let pgen = || build("URB1101", Site::Near(at(30, 124)));
    let fac = || build("URB0101", Site::Near(at(36, 130)));
    vec![
        mex(),
        mex(),
        pgen(),
        fac(),
        Step::Produce { factory: "URB0101".into(), unit: "URL0107".into(), n: 8 },
        mex(),
        mex(),
        pgen(),
        pgen(),
    ]
}

/// Focus-fire fighters: every combat unit engages by `priority`, advancing to `advance`.
struct Fighters {
    combat: Combat,
}

impl Fighters {
    fn new(priority: &[&str], advance: Option<(i64, i64)>, focus_weakest: bool) -> Self {
        let mut combat = Combat::new(priority);
        combat.advance = advance;
        combat.focus_weakest = focus_weakest;
        combat.close_in = true;
        Self { combat }
    }
}

impl Solver for Fighters {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut out = Vec::new();
        self.combat.think(w, me, &army_ids(w, me), &mut out);
        out
    }
}

/// `hold_the_ridge`: point defences west of the outpost, the Commander fights beside them.
struct HoldTheRidge {
    plan: BuildPlan,
    acu: Combat,
}

impl Default for HoldTheRidge {
    fn default() -> Self {
        let n = || build("UEB2101", Site::Near(at(212, 114)));
        let so = || build("UEB2101", Site::Near(at(212, 138)));
        let mex = || build("UEB1103", mex_near(231, 125, 40));
        let pgen = || build("UEB1101", Site::Near(at(242, 130)));
        let plan = BuildPlan::new(vec![n(), so(), mex(), mex(), n(), so(), pgen(), n(), so(), pgen(), n(), so()]);
        let mut acu = Combat::new(&["URL0103"]);
        acu.leash = Some(45 * U);
        // Phase 152 (rules 31): the Commander only engages raiders that reach the point
        // defences; chasing them west put it in reach of the Medusas' stun and killed it.
        acu.guard = Some((at(214, 126), 26 * U));
        acu.close_in = true;
        acu.advance = Some(at(222, 126));
        Self { plan, acu }
    }
}

impl Solver for HoldTheRidge {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut out = Vec::new();
        self.plan.think(w, me, &mut out);
        let acu: Vec<UnitId> = w.commander_of(me).map(|c| c.id).into_iter().collect();
        self.acu.think(w, me, &acu, &mut out);
        // Phase 152: idle engineers step back behind the line instead of standing at it.
        if w.tick().is_multiple_of(10) {
            for e in mine(w, me).filter(|u| u.role == Role::Engineer && u.orders.is_empty() && u.pos.x < 230 * U) {
                out.push(Command::Move {
                    units: vec![e.id],
                    x: 240 * U,
                    y: (126 + (e.id % 3) as i64 * 3) * U,
                    queue: false,
                });
            }
        }
        out
    }
}

/// `overcharge`: the Commander Overcharges the nearest Pillar whenever the capacitor holds a
/// charge, and fights with its gun in between.
#[derive(Default)]
struct Overcharger {
    combat: Option<Combat>,
}

impl Solver for Overcharger {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let Some(c) = w.commander_of(me) else {
            return Vec::new();
        };
        let energy = w.army(me).map_or(0, |a| a.energy);
        let reach = crate::skirmish::OVERCHARGE_RANGE - 2 * U;
        if energy >= crate::skirmish::OVERCHARGE_ENERGY_COST
            && let Some(e) = hostile(w, me)
                .filter(|u| !u.role.is_structure() && d2(pos(u), pos(c)) <= (reach as i128).pow(2))
                .max_by_key(|u| (u.hp, std::cmp::Reverse(u.id)))
        {
            return vec![Command::Overcharge { unit: c.id, target: e.id }];
        }
        let combat = self.combat.get_or_insert_with(|| {
            let mut k = Combat::new(&[]);
            k.leash = Some(40 * U);
            k.close_in = true;
            k.focus_weakest = true;
            k.advance = Some(at(225, 126));
            k
        });
        let mut out = Vec::new();
        combat.think(w, me, &[c.id], &mut out);
        out
    }
}

/// `strike_package`: swing wide around the anti-air belt, then two bombers per generator
/// from the south-east; each peels off south-east after its drop and regroups out of reach.
#[derive(Default)]
struct StrikePackage {
    staged: bool,
}

impl Solver for StrikePackage {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut ids: Vec<UnitId> = mine(w, me).map(|u| u.id).collect();
        ids.sort_unstable();
        if ids.is_empty() {
            return Vec::new();
        }
        if !self.staged {
            self.staged = true;
            return vec![
                Command::Move { units: ids.clone(), x: 120 * U, y: 490 * U, queue: false },
                Command::Move { units: ids.clone(), x: 470 * U, y: 490 * U, queue: true },
            ];
        }
        if !w.tick().is_multiple_of(10) {
            return Vec::new();
        }
        let mut gens: Vec<&Unit> = hostile(w, me).filter(|u| u.type_id == "UEB1101").collect();
        gens.sort_by_key(|u| u.id);
        if gens.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (k, id) in ids.iter().enumerate() {
            let Some(b) = w.unit(*id) else { continue };
            // Phase 259: bombs fall from overhead, so a bomber that has dropped peels off
            // south-east at once instead of flying on into the anti-air belt.
            let dropped = b.weapons.iter().any(|wp| wp.cooldown > 0);
            if dropped && matches!(b.orders.front(), Some(crate::skirmish::UnitOrder::Attack(_))) {
                out.push(Command::Move { units: vec![*id], x: 470 * U, y: 480 * U, queue: false });
                continue;
            }
            if !b.orders.is_empty() {
                continue;
            }
            let g = gens[(k / 2) % gens.len()];
            out.push(Command::Attack { units: vec![*id], target: g.id, queue: false });
        }
        out
    }
}

/// `scrapyard`: engineers reclaim the nearest rocks; the Commander raises the defences.
#[derive(Default)]
struct Scrapyard {
    plan: Option<BuildPlan>,
}

impl Solver for Scrapyard {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut out = Vec::new();
        let plan = self.plan.get_or_insert_with(|| {
            let pd = |x: i64, z: i64| build_by("URL0001", "URB2101", Site::Near(at(x, z)));
            let mut p = BuildPlan::new(vec![pd(120, 124), pd(136, 124), pd(120, 140), pd(136, 140)]);
            p.assist = false;
            p
        });
        plan.think(w, me, &mut out);
        if !w.tick().is_multiple_of(5) {
            return out;
        }
        let mut taken: Vec<(i64, i64)> = Vec::new();
        for e in mine(w, me).filter(|u| u.role == Role::Engineer) {
            if let Some(crate::skirmish::UnitOrder::Reclaim { x, y }) = e.orders.front() {
                taken.push((*x, *y));
            }
        }
        for e in mine(w, me).filter(|u| u.role == Role::Engineer && u.orders.is_empty() && u.build.is_none()) {
            let best = w
                .props()
                .filter(|p| p.mass > 0 && !taken.iter().any(|t| d2(*t, p.pos) < (2 * U as i128).pow(2)))
                .min_by_key(|p| (d2(p.pos, pos(e)) / (p.mass as i128).max(1), p.pos));
            if let Some(p) = best {
                taken.push(p.pos);
                out.push(Command::Reclaim { units: vec![e.id], x: p.pos.0, y: p.pos.1, queue: false });
            }
        }
        out
    }
}

/// `colossus`: the Colossus walks in killing the heavy defences first; engineers follow and
/// repair it.
struct Colossus {
    combat: Combat,
}

impl Default for Colossus {
    fn default() -> Self {
        let mut combat = Combat::new(&["UEB2301", "UEL0202", "UEB2101", "UEL0001"]);
        combat.advance = Some(at(55, 130));
        Self { combat }
    }
}

impl Solver for Colossus {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut out = Vec::new();
        let gc: Vec<UnitId> =
            mine(w, me).filter(|u| u.role == Role::Experimental || u.tier >= 4).map(|u| u.id).collect();
        self.combat.think(w, me, &gc, &mut out);
        let Some(g) = gc.first().and_then(|g| w.unit(*g)) else {
            return out;
        };
        if !w.tick().is_multiple_of(10) {
            return out;
        }
        for e in mine(w, me).filter(|u| u.role == Role::Engineer) {
            if g.hp < g.max_hp {
                if !matches!(e.orders.front(), Some(crate::skirmish::UnitOrder::Repair(_))) {
                    out.push(Command::Repair { units: vec![e.id], target: g.id, queue: false });
                }
            } else if e.orders.is_empty() && d2(pos(e), pos(g)) > (12 * U as i128).pow(2) {
                out.push(Command::Move { units: vec![e.id], x: g.pos.x + 8 * U, y: g.pos.y, queue: false });
            }
        }
        out
    }
}

/// `last_light`: tanks hold a zone in front of the base, artillery first; the Commander
/// fights at home.
struct LastLight {
    tanks: Combat,
    acu: Combat,
}

impl Default for LastLight {
    fn default() -> Self {
        let mut tanks = Combat::new(&["UAL0103", "UAL0201", "UAL0106"]);
        tanks.guard = Some((at(115, 287), 85 * U));
        tanks.advance = Some(at(130, 287));
        tanks.close_in = true;
        tanks.focus_weakest = true;
        let mut acu = Combat::new(&["UAL0103", "UAL0201", "UAL0106"]);
        acu.guard = Some((at(95, 290), 40 * U));
        acu.advance = Some(at(100, 288));
        acu.close_in = true;
        Self { tanks, acu }
    }
}

impl Solver for LastLight {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut out = Vec::new();
        let ids: Vec<UnitId> =
            army_ids(w, me).into_iter().filter(|i| w.unit(*i).is_some_and(|u| u.role != Role::Commander)).collect();
        self.tanks.think(w, me, &ids, &mut out);
        let acu: Vec<UnitId> = w.commander_of(me).map(|c| c.id).into_iter().collect();
        self.acu.think(w, me, &acu, &mut out);
        out
    }
}

/// `priority_targets`: both Striker groups swing wide around the Hunter screen and kill the
/// Medusas first; the Hunters are cleaned up afterwards.
#[derive(Default)]
struct PriorityTargets {
    flanked: bool,
    combat: Option<Combat>,
}

impl Solver for PriorityTargets {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let ids = army_ids(w, me);
        if !self.flanked {
            self.flanked = true;
            let (north, south): (Vec<UnitId>, Vec<UnitId>) =
                ids.iter().partition(|i| w.unit(**i).is_some_and(|u| u.pos.y < 226 * U));
            return vec![
                // Phase 151 (rules 28): the Strikers now turn from their spawn facing and brake
                // into corners; a wider swing keeps them clear of the Hunter screen.
                Command::Move { units: north.clone(), x: 370 * U, y: 172 * U, queue: false },
                Command::Move { units: north, x: 340 * U, y: 200 * U, queue: true },
                Command::Move { units: south.clone(), x: 370 * U, y: 280 * U, queue: false },
                Command::Move { units: south, x: 340 * U, y: 252 * U, queue: true },
            ];
        }
        let medusas_left = hostile(w, me).any(|u| u.type_id == "URL0103");
        let still_moving = ids.iter().any(|i| w.unit(*i).is_some_and(|u| !u.orders.is_empty()));
        let c = self.combat.get_or_insert_with(|| {
            let mut c = Combat::new(&["URL0103"]);
            c.close_in = true;
            c.focus_weakest = true;
            c
        });
        // Engage once the flanking moves are done (or a Medusa got close anyway).
        let near = hostile(w, me)
            .filter(|u| u.type_id == "URL0103")
            .any(|m| ids.iter().any(|i| w.unit(*i).is_some_and(|u| d2(pos(u), pos(m)) <= (40 * U as i128).pow(2))));
        if still_moving && medusas_left && !near && w.tick() < 300 {
            return Vec::new();
        }
        let mut out = Vec::new();
        c.think(w, me, &ids, &mut out);
        out
    }
}

/// `broadside`: the frigates sink the frigates and keep out of the Cybran destroyer's 80 m
/// guns; the UEF destroyer (more armour, more damage) takes the destroyer one-on-one.
#[derive(Default)]
struct Broadside {
    frigates: Option<Combat>,
    destroyer: Option<Combat>,
}

impl Solver for Broadside {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let fr = self.frigates.get_or_insert_with(|| {
            let mut c = Combat::new(&["URS0103"]);
            c.focus_weakest = true;
            c.close_in = true;
            c
        });
        let mut out = Vec::new();
        let ids = army_ids(w, me);
        let threat = hostile(w, me).find(|u| u.type_id == "URS0201").map(|u| (pos(u), u.max_range));
        let mut frigates = Vec::new();
        for id in ids.iter().filter(|i| w.unit(**i).is_some_and(|u| u.type_id == "UES0103")) {
            let u = w.unit(*id).expect("alive");
            if let Some((tp, range)) = threat {
                let keep = range + 12 * U;
                if d2(pos(u), tp) <= (keep as i128).pow(2) {
                    if w.tick().is_multiple_of(5) {
                        let (dx, dz) = (u.pos.x - tp.0, u.pos.y - tp.1);
                        let len = ((dx as f64).hypot(dz as f64)).max(1.0);
                        let x = u.pos.x + (dx as f64 / len * 20.0 * U as f64) as i64;
                        let z = u.pos.y + (dz as f64 / len * 20.0 * U as f64) as i64;
                        let (sx, sz) = w.size();
                        out.push(Command::Move {
                            units: vec![*id],
                            x: x.clamp(U, sx - U),
                            y: z.clamp(U, sz - U),
                            queue: false,
                        });
                    }
                    continue;
                }
            }
            frigates.push(*id);
        }
        fr.think(w, me, &frigates, &mut out);
        let ds: Vec<UnitId> =
            ids.iter().copied().filter(|i| w.unit(*i).is_some_and(|u| u.type_id == "UES0201")).collect();
        let de = self.destroyer.get_or_insert_with(|| {
            let mut c = Combat::new(&["URS0201"]);
            c.close_in = true;
            c
        });
        de.think(w, me, &ds, &mut out);
        out
    }
}

/// `bloom_roots` (Verdant Bloom tutorial, Open Palms ARMY_1 at 134,124):
/// plant 3 Root Nodes, 3 Tap Roots, a Sun Spire, and a Land Nursery inside the root network,
/// then grow 6 Thornbacks.
fn bloom_roots_plan() -> Vec<Step> {
    let tap = || build("BLOOM_TAP_ROOT", mex_near(134, 124, 60));
    let sun = || build("BLOOM_SUN_SPIRE", Site::Near(at(134, 120)));
    vec![
        tap(),
        tap(),
        build("BLOOM_ROOT_NODE", Site::Near(at(134, 118))),
        build("BLOOM_LAND_NURSERY", Site::Near(at(134, 124))),
        sun(),
        tap(),
        Step::Produce { factory: "BLOOM_LAND_NURSERY".into(), unit: "BLOOM_SEEDLING".into(), n: 1 },
        Step::Produce { factory: "BLOOM_LAND_NURSERY".into(), unit: "BLOOM_THORNBACK".into(), n: 6 },
        build("BLOOM_ROOT_NODE", Site::Near(at(142, 124))),
        build("BLOOM_ROOT_NODE", Site::Near(at(126, 124))),
        sun(),
    ]
}

/// `rustborn_salvage` (Rustborn Salvage Fleets tutorial, Blasted Rock plateau at 128,128):
/// Pickers reclaim the nearby rock fields into salvage holds, Foreman builds Tappers, Generators,
/// and a Field Depot, while the anchored Land Crawler T1 produces Haulers, Clankers, and Tripods.
#[derive(Default)]
struct RustbornSalvage {
    plan: Option<BuildPlan>,
    queued: bool,
}

impl Solver for RustbornSalvage {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        let mut out = Vec::new();
        let plan = self.plan.get_or_insert_with(|| {
            let tap = || build_by("RUSTBORN_FOREMAN", "RUSTBORN_TAPPER", mex_near(128, 128, 50));
            let pgen = || build_by("RUSTBORN_FOREMAN", "RUSTBORN_GENERATOR", Site::Near(at(124, 124)));
            let mut p = BuildPlan::new(vec![
                tap(),
                tap(),
                pgen(),
                build_by("RUSTBORN_FOREMAN", "RUSTBORN_FIELD_DEPOT", Site::Near(at(128, 122))),
                pgen(),
                tap(),
            ]);
            p.assist = false;
            p
        });
        plan.think(w, me, &mut out);
        if !self.queued
            && let Some(crawler) = mine(w, me).find(|u| u.type_id == "RUSTBORN_LAND_CRAWLER_T1")
        {
            self.queued = true;
            out.push(Command::Produce { factory: crawler.id, unit_type: "RUSTBORN_HAULER".into(), count: 2 });
            out.push(Command::Produce { factory: crawler.id, unit_type: "RUSTBORN_CLANKER".into(), count: 4 });
            out.push(Command::Produce { factory: crawler.id, unit_type: "RUSTBORN_TRIPOD".into(), count: 2 });
        }
        if !w.tick().is_multiple_of(5) {
            return out;
        }
        let drop_pos = mine(w, me)
            .find(|u| {
                matches!(u.type_id.as_str(), "RUSTBORN_FIELD_DEPOT" | "RUSTBORN_LAND_CRAWLER_T1" | "RUSTBORN_FOREMAN")
            })
            .map(pos)
            .unwrap_or_else(|| at(128, 128));
        let mut taken: Vec<(i64, i64)> = Vec::new();
        for e in mine(w, me).filter(|u| u.role == Role::Engineer) {
            if let Some(crate::skirmish::UnitOrder::Reclaim { x, y }) = e.orders.front() {
                taken.push((*x, *y));
            }
        }
        for e in mine(w, me).filter(|u| u.role == Role::Engineer && u.orders.is_empty() && u.build.is_none()) {
            let cap = w.unit_hold_cap(e);
            if cap > 0 && e.salv.hold >= cap * 8 / 10 && d2(pos(e), drop_pos) > (6 * U as i128).pow(2) {
                out.push(Command::Move { units: vec![e.id], x: drop_pos.0, y: drop_pos.1, queue: false });
                continue;
            }
            let best = w
                .props()
                .filter(|p| p.mass > 0 && !taken.iter().any(|t| d2(*t, p.pos) < (2 * U as i128).pow(2)))
                .min_by_key(|p| (d2(p.pos, pos(e)) / (p.mass as i128).max(1), p.pos));
            if let Some(p) = best {
                taken.push(p.pos);
                out.push(Command::Reclaim { units: vec![e.id], x: p.pos.0, y: p.pos.1, queue: false });
            }
        }
        out
    }
}

/// `lattice_network` (The Lattice tutorial, Winter Duel ARMY_2 at 24,130):
/// build Siphons, Cores, 3 Node Pylons, and a Land Matrix inside the control field,
/// then produce 1 Walker Node and 6 Prism Drones.
fn lattice_network_plan() -> Vec<Step> {
    let siphon = || build("LATTICE_SIPHON", mex_near(24, 130, 60));
    let core = || build("LATTICE_CORE", Site::Near(at(28, 124)));
    vec![
        siphon(),
        siphon(),
        core(),
        core(),
        build("LATTICE_NODE_PYLON", Site::Near(at(32, 130))),
        build("LATTICE_LAND_MATRIX", Site::Near(at(30, 128))),
        Step::Produce { factory: "LATTICE_LAND_MATRIX".into(), unit: "LATTICE_SEED".into(), n: 1 },
        Step::Produce { factory: "LATTICE_LAND_MATRIX".into(), unit: "LATTICE_WALKER_NODE".into(), n: 1 },
        Step::Produce { factory: "LATTICE_LAND_MATRIX".into(), unit: "LATTICE_PRISM_DRONE".into(), n: 6 },
        siphon(),
        core(),
        core(),
        build("LATTICE_NODE_PYLON", Site::Near(at(38, 124))),
        build("LATTICE_NODE_PYLON", Site::Near(at(38, 136))),
    ]
}
