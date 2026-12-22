//! Phase 80: air control (fighter screens, bomber runs, gunship raids) and transport drops.
//!
//! Runs only for profiles with `air_ctl` (1: on water maps, 2: everywhere) / `drops > 0`;
//! older profiles — and `air_ctl = 1` on land maps — keep the Phase 19 air cover and strikes.
//!
//! Phase 205 (`air_war`, a share of the army's mobile mass): the air control on every map,
//! opened only once the land army can hold the first wave, air factories by income, an air
//! scout, interceptors only while the enemy flies, strike aircraft within the share and
//! bomber targets chosen by the anti-air that covers them.

use super::*;

/// Smallest bomber wing that flies a run / gunship group that raids.
const BOMB_WING: usize = 3;
const GUN_WING: usize = 3;
/// Phase 205: from this air share on the air war opens at two thirds of attack strength and
/// the first air factory goes before further expansion; below it (normal, a light air war)
/// at full attack strength, in the build order's own place (keeps normal below hard).
pub(super) const AIR_WAR_FULL: i64 = 15;
/// Phase 205: under the air war two planes make a wing (FA's early bomber pairs).
const WAR_WING: usize = 2;
/// Ticks a bomber run may chase one target before it is re-picked.
const RUN_TICKS: u64 = 900;
/// Ticks a drop may wait for its passengers before it is called off.
const BOARD_TICKS: u64 = 600;
/// SEB-37: anti-air within this distance of a point counts against a transport flying over
/// it (the radius the drop zone's own anti-air check uses).
const DROP_FLAK_REACH: i64 = 40 * U;
/// Phase 205: the air war opens at the latest here (12 min) even if the land army never
/// reached attack strength.
const AIR_OPEN_TICK: u64 = 7_200;
/// Phase 205: mass income (per second) of the air share one air factory spends.
const AIR_FAC_MASS: i64 = 8;
/// Phase 205: most air factories the share asks for.
const AIR_FAC_MAX: i64 = 4;
/// Phase 205: ticks before a lost air scout is replaced.
const AIR_SCOUT_WAIT: u64 = 1_800;
/// Phase 205: most bombers + gunships kept.
const STRIKE_MAX: usize = 16;

/// Phase 80 air and drop state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct AirOps {
    /// Current bomber run target and the tick it was picked.
    pub bomb: Option<(UnitId, u64)>,
    /// Current gunship raid target.
    pub gun: Option<(i64, i64)>,
    pub drop: Option<DropOp>,
    /// Units already landed by a drop, raiding on their own.
    pub landed: Vec<UnitId>,
    pub landed_target: Option<(i64, i64)>,
    pub drops_flown: u32,
    /// SEB-37: drops whose transport was shot down with cargo aboard (statistics).
    pub drops_lost: u32,
    /// Bomber runs and gunship raids started (statistics).
    pub runs: u32,
    pub raids: u32,
    /// Air control in effect this think (`air_ctl` resolved for the map).
    pub on: bool,
    /// Phase 205: the air war is open (the land army reached attack strength once, the
    /// enemy flew, or [`AIR_OPEN_TICK`] passed) and the tick it opened.
    pub open: Option<u64>,
    /// Phase 205: the air scout, when it was lost, and its route.
    pub scout: Option<UnitId>,
    pub scout_lost: u64,
    pub route: Vec<(i64, i64)>,
    pub route_idx: usize,
    /// Phase 205: remembered-eco cell the bomber wing raids when no target is in sight.
    pub bomb_cell: Option<(i64, i64)>,
}

/// Phase 251: a strike wing as the expected-return model sees it: whole mass, power (surface,
/// or all for gunships), damage per pass (milli-hp), speed (slowest plane, per tick) and
/// where it flies from.
#[derive(Debug, Clone, Copy)]
struct Wing {
    mass: i64,
    power: i64,
    dmg: i64,
    speed: i64,
    from: (i64, i64),
}

/// One transport drop: board → fly → unload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DropOp {
    transport: UnitId,
    cargo: Vec<UnitId>,
    target: (i64, i64),
    /// 0 boarding, 1 flying.
    stage: u8,
    since: u64,
}

/// Air unit class used by Phase 80 tasking and production.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AirClass {
    Fighter,
    Bomber,
    Gunship,
    Transport,
    Other,
}

pub(super) fn air_class(t: &UnitType) -> AirClass {
    let surf = t.weapons.iter().any(|w| w.anti_surface);
    let aa = t.weapons.iter().any(|w| w.anti_air);
    if t.ext.transport.is_some() {
        AirClass::Transport
    } else if surf && t.motion.bomber {
        AirClass::Bomber
    } else if surf {
        AirClass::Gunship
    } else if aa {
        AirClass::Fighter
    } else {
        AirClass::Other
    }
}

impl Smart {
    /// Phase 80: a water map — a sea lane reaches the focus enemy.
    pub(super) fn wet(&self, v: &View) -> bool {
        v.focus.is_some_and(|(fid, _)| self.sea.as_ref().is_some_and(|s| s.lane(fid).is_some()))
    }

    /// Phase 80 task of an air unit (`None`: not a combat task, e.g. transports).
    pub(super) fn air_task(&self, v: &View, u: &Unit) -> Option<Task> {
        let t = v.w.catalog().get(&u.type_id)?;
        match air_class(t) {
            AirClass::Transport => None,
            AirClass::Bomber => Some(Task::Bomber),
            AirClass::Gunship => Some(Task::Gunship),
            AirClass::Fighter | AirClass::Other => Some(Task::AirDef),
        }
    }

    /// Own air transports.
    fn transports<'a>(&self, v: &View<'a>) -> Vec<&'a Unit> {
        let cat = v.w.catalog();
        v.w.units()
            .filter(|u| {
                u.army == self.army
                    && u.alive
                    && u.domain == NavDomain::Air
                    && cat.get(&u.type_id).is_some_and(|t| t.ext.transport.is_some())
            })
            .collect()
    }

    /// Phase 80 air production: fighters until the screen matches enemy air, transports for
    /// drops, then a strike wing of bombers and gunships (torpedo bombers against fleets).
    pub(super) fn air_ctl_choice(&mut self, v: &View, fac: &Unit) -> Option<String> {
        let cat = v.w.catalog();
        let mut by: BTreeMap<u8, Vec<&UnitType>> = BTreeMap::new();
        for t in producible(v.w, v.f, fac, &v.f.air_units) {
            if t.domain == NavDomain::Air && t.role == Role::Mobile && t.tier <= fac.tier.min(3) {
                let k = match air_class(t) {
                    AirClass::Fighter => 0,
                    AirClass::Bomber => 1,
                    AirClass::Gunship => 2,
                    AirClass::Transport => 3,
                    AirClass::Other => continue,
                };
                by.entry(k).or_default().push(t);
            }
        }
        // Best = highest tier (cheapest for transports), then id.
        let best = |k: u8, torp: bool| -> Option<String> {
            let l = by.get(&k)?;
            let pick = |l: &mut dyn Iterator<Item = &&UnitType>| {
                if k == 3 {
                    l.min_by_key(|t| (t.tier, t.id.clone())).map(|t| t.id.clone())
                } else {
                    l.max_by_key(|t| (t.tier, std::cmp::Reverse(t.id.clone()))).map(|t| t.id.clone())
                }
            };
            if torp {
                pick(&mut l.iter().filter(|t| navy::has_torpedo(t))).or_else(|| pick(&mut l.iter()))
            } else {
                pick(&mut l.iter().filter(|t| !navy::has_torpedo(t) && t.weapons.iter().all(|w| w.range < 80 * U)))
                    .or_else(|| pick(&mut l.iter()))
            }
        };
        let count = |t: Task| self.tasks.values().filter(|x| **x == t).count();
        let war = v.p.air_war > 0;
        // Phase 205: one air scout as soon as an air factory stands, replaced after a while.
        if war && let Some(s) = self.air_scout_pick(v, fac) {
            return Some(s);
        }
        let fighters = self.task_units(v, Task::AirDef);
        let my_aa: i64 = fighters.iter().map(|u| ai_threat::unit_power(u).aa as i64).sum();
        let need = self.needs.on;
        // Phase 250 scripted anti-air: no interceptors at level 0, a standing screen by level.
        let script_aa = (self.script == Some(Script::Aa)).then(|| self.script_level.unwrap_or(2) as usize);
        if let Some(l) = script_aa
            && l > 0
            && fighters.len() < 2 * l
            && let Some(f) = best(0, false)
        {
            return Some(f);
        }
        if !need && script_aa != Some(0) && self.enemy_air_seen > 0 && my_aa * 3 < self.enemy_air_seen as i64 * 4 {
            return best(0, false).or_else(|| best(2, false));
        }
        if v.p.drops > 0
            && v.tick + 600 >= v.p.raid_start
            && self.land_locked(v)
            && self.transports(v).len() < v.p.drops
        {
            let queued = v
                .factories
                .iter()
                .filter(|f| {
                    f.build.as_ref().is_some_and(|b| cat.get(&b.unit_type).is_some_and(|t| t.ext.transport.is_some()))
                })
                .count();
            if queued == 0
                && let Some(t) = best(3, false)
            {
                return Some(t);
            }
        }
        // Phase 205: no standing fighter screen while the enemy does not fly.
        if !war && fighters.len() < if v.p.micro { 4 } else { 3 } {
            return best(0, false).or_else(|| best(1, false));
        }
        let (bombers, gunships) = (count(Task::Bomber), count(Task::Gunship));
        // Phase 250: the need model picks fighters (the anti-air arm) or strike aircraft (the
        // air arm), whichever is further below its share; neither while both are full and
        // the mass does not float. No cap on the count.
        if need {
            let mut arms = Vec::new();
            if by.contains_key(&0) {
                arms.push(needs::AA);
            }
            if by.contains_key(&1) || by.contains_key(&2) {
                arms.push(needs::AIR);
            }
            let mut short = self.need_arms_short(v, &arms);
            if short.is_empty() {
                if !v.mass_float() {
                    return None;
                }
                short = arms.iter().map(|&a| (a, self.needs.share[a].max(1))).collect();
            }
            match self.needs.pick(&short) {
                Some(needs::AA) => return best(0, false),
                Some(_) => {}
                None => return None,
            }
            // Phase 251: a strike class is bought only while a wing of it would find a target
            // that pays (expected return, with the flak seen and the class's own exchange);
            // otherwise the air budget buys fighters while the anti-air arm is short, or waits.
            if self.strike_by_return() {
                // The class's best type as it would be built.
                let top = |k: u8| {
                    by.get(&k).and_then(|l| l.iter().copied().max_by_key(|t| (t.tier, std::cmp::Reverse(t.id.clone()))))
                };
                // Where land reaches the enemy, the class must also have paid back lately (its
                // measured exchange at break-even or better); without a land route air is the
                // only arm that reaches it, so the target model alone decides.
                let paid = |c: usize| !self.needs.land_reach || self.class_return(c) >= 1_000;
                let bomb_ok = paid(needs::BOMBER) && top(1).is_some_and(|t| self.strike_pays(v, t, false));
                let gun_ok = paid(needs::GUNSHIP) && top(2).is_some_and(|t| self.strike_pays(v, t, true));
                if !bomb_ok && !gun_ok {
                    let aa_short = by.contains_key(&0) && self.needs.deficit(needs::AA, v.inc_m_s()) > 0;
                    return if aa_short { best(0, false) } else { None };
                }
                let items: Vec<(usize, i64)> = [(1usize, bomb_ok, needs::BOMBER), (2, gun_ok, needs::GUNSHIP)]
                    .into_iter()
                    .filter(|x| x.1)
                    .map(|x| (x.0, self.class_return(x.2)))
                    .collect();
                // A full bomber wing first (as before), then by return.
                let pick = if bomb_ok && bombers < WAR_WING { Some(1) } else { self.needs.pick(&items) };
                let fleet = self.fleet.enemy.is_some_and(|(.., t)| v.tick < t + 1_800);
                return match pick {
                    Some(2) => best(2, false),
                    _ => best(1, fleet),
                };
            }
        } else if war && (bombers + gunships >= STRIKE_MAX || !self.air_share_left(v, bombers + gunships)) {
            return None;
        }
        if war || need || bombers + gunships < 12 {
            let fleet = self.fleet.enemy.is_some_and(|(.., t)| v.tick < t + 1_800);
            // Phase 205: a full bomber wing first (alternating from the first plane split a
            // few early planes into two classes that never reached a wing).
            // Phase 251: with the need model bombers or gunships by their own recent returns
            // (close calls by weighted chance); a full bomber wing first as before.
            let gun = gunships < bombers && by.contains_key(&2) && (!war || bombers >= WAR_WING);
            return if gun { best(2, false) } else { best(1, fleet) }.or_else(|| best(1, false));
        }
        None
    }

    /// Phase 80 air control: fighters intercept near the base, screen the army / fleet when
    /// enemy air is about, else patrol; bombers fly runs on single high-value targets;
    /// gunships raid outlying eco.
    pub(super) fn plan_air_ctl(&mut self, v: &View, bt: &BaseThreat, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        // --- fighter screen ---
        let fighters = self.flying(v, Task::AirDef);
        if !fighters.is_empty() {
            let mut assets: Vec<(i64, i64)> = Vec::new();
            if self.phase == Phase::Attack {
                let army = self.task_units(v, Task::Army);
                let front: Vec<&Unit> = army.iter().copied().filter(|u| d2(pos(u), v.gather) > sq(50 * U)).collect();
                assets.extend(centroid(&front));
            }
            if self.fleet.sortie {
                assets.extend(centroid(&self.task_units(v, Task::Naval)));
            }
            let raider = v
                .contacts
                .iter()
                .filter(|k| k.air && assets.iter().any(|a| d2(k.pos, *a) <= sq(60 * U)))
                .min_by_key(|k| (assets.iter().map(|a| d2(k.pos, *a)).min(), k.id));
            let goal = bt.air_pos.or(raider.map(|k| k.pos));
            if let Some(g) = goal {
                let ids: Vec<UnitId> =
                    fighters.iter().filter(|u| self.needs(u, g, 20 * U, tick, p.reorder)).map(|u| u.id).collect();
                self.push_group(out, ids, g, 0, tick);
            } else {
                let screen = assets.first().copied().filter(|_| self.enemy_air_seen > 0);
                let spot = screen.unwrap_or_else(|| {
                    let (dx, dy) = match v.focus {
                        Some((_, fs)) => (fs.0 - v.start.0, fs.1 - v.start.1),
                        None => (U, 0),
                    };
                    let len = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128)).max(1);
                    clamp_map(v.w, (v.start.0 - dy * 30 * U / len, v.start.1 + dx * 30 * U / len))
                });
                let ids: Vec<UnitId> = fighters
                    .iter()
                    .filter(|u| {
                        !self.recent(u.id, tick, p.reorder)
                            && match u.orders.front() {
                                None => true,
                                Some(UnitOrder::Patrol { x, y }) => screen.is_some() && d2((*x, *y), spot) > sq(30 * U),
                                _ => false,
                            }
                    })
                    .map(|u| u.id)
                    .collect();
                self.push_group(out, ids, spot, 2, tick);
            }
        }
        self.plan_bombers(v, out);
        self.plan_gunships(v, out);
    }

    fn plan_bombers(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let bombers = self.flying(v, Task::Bomber);
        let wing = if p.air_war > 0 { WAR_WING } else { BOMB_WING };
        if bombers.len() < wing {
            self.air.bomb = None;
            let ids: Vec<UnitId> = bombers
                .iter()
                .filter(|u| {
                    u.orders.is_empty() && d2(pos(u), v.start) > sq(30 * U) && !self.recent(u.id, tick, p.reorder)
                })
                .map(|u| u.id)
                .collect();
            self.push_group(out, ids, v.start, 1, tick);
            return;
        }
        let power: i64 = bombers.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        let war = p.air_war > 0;
        let alive = |id: UnitId| v.w.unit(id).is_some_and(|u| u.alive && !v.w.are_allies(self.army, u.army));
        if self.air.bomb.is_some_and(|(id, t)| !alive(id) || tick > t + RUN_TICKS) {
            self.air.bomb = None;
        }
        if self.air.bomb.is_none() {
            let tm = self.tm();
            let fleet = self.fleet.enemy.is_some_and(|(.., t)| tick < t + 1_800);
            let mut best: Option<(i64, UnitId)> = None;
            for k in &v.contacts {
                if k.air {
                    continue;
                }
                let val = if k.role == Role::Commander {
                    if bombers.len() >= 6 { 2_000 } else { 0 }
                } else if k.naval && fleet {
                    k.power.surface as i64 / 2
                } else if war && k.role == Role::Engineer {
                    // Phase 205: engineers are the softest eco target.
                    k.eco as i64 * 3
                } else if k.structure {
                    let mut val = k.eco as i64;
                    if war {
                        if k.role == Role::Extractor {
                            val *= 2;
                        }
                        // Isolated: at most one other known enemy structure within 25 m.
                        let near = v
                            .contacts
                            .iter()
                            .filter(|o| o.structure && o.id != k.id && d2(o.pos, k.pos) <= sq(25 * U))
                            .count();
                        if near <= 1 {
                            val += val / 2;
                        }
                    }
                    val
                } else {
                    0
                };
                if val <= 0 {
                    continue;
                }
                let mut aa = tm.sum(&tm.anti_air, k.pos, 30 * U);
                // Phase 205: flak on the way counts too (a third and two thirds of the route).
                if war {
                    for f in [1, 2] {
                        let pt = (v.start.0 + (k.pos.0 - v.start.0) * f / 3, v.start.1 + (k.pos.1 - v.start.1) * f / 3);
                        aa += tm.sum(&tm.anti_air, pt, 25 * U);
                    }
                }
                if aa * 100 > power * 50 {
                    continue;
                }
                let score = val * 1_000 / (dist(v.start, k.pos) / U + 64) - aa;
                if best.is_none_or(|(bs, bid)| score > bs || (score == bs && k.id < bid)) {
                    best = Some((score, k.id));
                }
            }
            self.air.bomb = best.map(|b| (b.1, tick));
            self.air.runs += u32::from(self.air.bomb.is_some());
            if self.air.bomb.is_some() {
                self.air.bomb_cell = None;
            }
        }
        match self.air.bomb {
            Some((target, _)) => {
                let ids: Vec<UnitId> = bombers
                    .iter()
                    .filter(|u| {
                        !matches!(u.orders.front(), Some(UnitOrder::Attack(x)) if *x == target)
                            && !self.recent(u.id, tick, p.reorder)
                    })
                    .map(|u| u.id)
                    .collect();
                if !ids.is_empty() && out.push(Command::Attack { units: ids.clone(), target, queue: false }) {
                    self.mark(&ids, tick);
                }
            }
            None if p.air_war > 0 => {
                // Phase 205: nothing in sight — raid remembered eco without flak (the wing
                // finds its targets there), else fly home.
                let c = centroid(&bombers).unwrap_or(v.start);
                if self.air.bomb_cell.is_some_and(|t| d2(c, t) <= sq(18 * U)) {
                    self.air.bomb_cell = None;
                }
                if self.air.bomb_cell.is_none() {
                    self.air.bomb_cell = self.raid_cell(v, power, c);
                    self.air.runs += u32::from(self.air.bomb_cell.is_some());
                }
                let (goal, mode) = match self.air.bomb_cell {
                    Some(t) => (t, 0),
                    None => (v.start, 1),
                };
                let ids: Vec<UnitId> =
                    bombers.iter().filter(|u| self.needs(u, goal, 20 * U, tick, p.reorder)).map(|u| u.id).collect();
                self.push_group(out, ids, goal, mode, tick);
            }
            None => {
                let ids: Vec<UnitId> = bombers
                    .iter()
                    .filter(|u| self.needs(u, v.start, 30 * U, tick, p.reorder) && u.orders.is_empty())
                    .map(|u| u.id)
                    .collect();
                self.push_group(out, ids, v.start, 1, tick);
            }
        }
    }

    fn plan_gunships(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let guns = self.flying(v, Task::Gunship);
        let wing = if p.air_war > 0 { WAR_WING } else { GUN_WING };
        if guns.len() < wing {
            self.air.gun = None;
            let ids: Vec<UnitId> = guns
                .iter()
                .filter(|u| {
                    u.orders.is_empty() && d2(pos(u), v.start) > sq(30 * U) && !self.recent(u.id, tick, p.reorder)
                })
                .map(|u| u.id)
                .collect();
            self.push_group(out, ids, v.start, 1, tick);
            return;
        }
        let power: i64 = guns.iter().map(|u| ai_threat::unit_power(u).total() as i64).sum();
        let c = centroid(&guns).unwrap_or(v.start);
        let hot = {
            let tm = self.tm();
            tm.sum(&tm.anti_air, c, 30 * U) * 100 > power * 80
        };
        if hot {
            self.air.gun = None;
            let ids: Vec<UnitId> =
                guns.iter().filter(|u| self.needs(u, v.start, 25 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, v.start, 1, tick);
            return;
        }
        if let Some(t) = self.air.gun {
            let arrived = d2(c, t) <= sq(18 * U);
            let left = v.contacts.iter().any(|k| !k.air && k.eco > 0 && d2(k.pos, t) <= sq(30 * U));
            if arrived && !left {
                self.air.gun = None;
            }
        }
        if self.air.gun.is_none() {
            let tm = self.tm();
            let enemy = v.focus.map(|f| f.1);
            let mut best: Option<(i64, (i64, i64))> = None;
            for i in 0..tm.len() {
                let eco = tm.eco[i] as i64;
                if eco <= 0 {
                    continue;
                }
                let pt = tm.center(i);
                let aa = tm.sum(&tm.anti_air, pt, 30 * U);
                if aa * 100 > power * 50 || tm.defense[i] as i64 * 100 > power * 60 {
                    continue;
                }
                // Outlying eco first: far from the enemy base, close to us.
                let score = eco * 1_000 / (dist(c, pt) / U + 64) + enemy.map(|e| dist(pt, e) / U).unwrap_or(0) - aa;
                if best.is_none_or(|(bs, bp)| score > bs || (score == bs && pt < bp)) {
                    best = Some((score, pt));
                }
            }
            self.air.gun = best.map(|b| b.1);
            self.air.raids += u32::from(self.air.gun.is_some());
        }
        let goal = self.air.gun.unwrap_or(v.start);
        let mode = if self.air.gun.is_some() { 0 } else { 1 };
        let ids: Vec<UnitId> =
            guns.iter().filter(|u| self.needs(u, goal, 20 * U, tick, p.reorder)).map(|u| u.id).collect();
        self.push_group(out, ids, goal, mode, tick);
    }

    /// Phase 251: strike targets are chosen by expected return (need model on, not a
    /// `pre251:` / `pre255:` contestant).
    pub(super) fn strike_by_return(&self) -> bool {
        self.needs.on && !self.pre251 && !self.pre255
    }

    /// Phase 251: mass a wing of `power` (and `mass`) is expected to lose to `threat` (the
    /// anti-air, for gunships also the defences, at the target and on the way): the share a
    /// square-law fight gives the threat, `(threat / power)²`, all of the wing at parity;
    /// divided by the class's measured exchange (`ret`, permille: enemy mass killed per own
    /// mass lost lately), so a class that has been losing more than it killed expects more
    /// loss from the same flak, and one that has been winning less.
    fn strike_loss(threat: i64, power: i64, mass: i64, ret: i64) -> i64 {
        let (t, p) = (threat.max(0) as i128, power.max(1) as i128);
        let raw = if t >= p { mass as i128 } else { mass as i128 * t * t / (p * p) };
        (raw * 1_000 / ret.max(1) as i128).min(i64::MAX as i128) as i64
    }

    /// Phase 251: anti-air over a target at `at` and on the way from `from` (a third and two
    /// thirds of the route), and the enemy fighters seen (they can meet any raid).
    fn flak_on_run(&self, from: (i64, i64), at: (i64, i64)) -> i64 {
        let tm = self.tm();
        let mut aa = tm.sum(&tm.anti_air, at, 30 * U) + self.needs.fighter_aa;
        // The enemy force around the target carries anti-air in the share seen of the enemy's
        // army (flak not yet seen there).
        {
            let seen = &self.needs.seen_mass;
            let army: i64 = needs::ARMY.iter().map(|&a| seen[a]).sum::<i64>().max(1);
            let force = tm.surface_threat(at, 30 * U) + tm.sum(&tm.defense, at, 30 * U);
            aa += force * seen[needs::AA] / army;
        }
        for f in [1, 2] {
            let pt = (from.0 + (at.0 - from.0) * f / 3, from.1 + (at.1 - from.1) * f / 3);
            aa += tm.sum(&tm.anti_air, pt, 25 * U);
        }
        aa
    }

    /// Phase 251: a wing of `n` new planes of type `t` at home (the build decision).
    fn wing_of_type(v: &View, t: &UnitType, n: i64, gunships: bool) -> Wing {
        let (mut s, mut a, mut dmg) = (0i64, 0i64, 0i64);
        for w in &t.weapons {
            let d = ai_threat::weapon_dps(w.damage * w.burst.shots(), w.reset);
            if w.anti_surface {
                s += d;
                dmg += w.damage * w.burst.shots();
            }
            if w.anti_air {
                a += d;
            }
        }
        let p = ai_threat::power_of(s, t.max_hp) as i64
            + if gunships { ai_threat::power_of(a, t.max_hp) as i64 } else { 0 };
        Wing {
            mass: n * t.cost_mass / SCALE,
            power: n * p,
            dmg: n * dmg,
            speed: t.speed_per_tick.max(1),
            from: v.start,
        }
    }

    /// Phase 251: whether a wing of the class's best type (`by` holds it) would find a
    /// target that pays now (a contact in sight or a remembered eco cell).
    fn strike_pays(&self, v: &View, t: &UnitType, gunships: bool) -> bool {
        // Nothing of the enemy known yet: the first wing finds out.
        let tm = self.tm();
        if v.contacts.iter().all(|k| k.air) && (0..tm.len()).all(|i| tm.eco[i] <= 0) {
            return true;
        }
        let wing = Self::wing_of_type(v, t, WAR_WING as i64, gunships);
        if gunships {
            self.cell_by_return(v, &wing, true).is_some()
        } else {
            self.bomb_by_return(v, &wing).is_some() || self.cell_by_return(v, &wing, false).is_some()
        }
    }

    /// Phase 251: the best target a bomber wing could fly now, by expected return per second
    /// of flight (`None`: nothing pays; used by the build decision). A
    /// target in sight is worth its mass, plus what a producer makes over `strike_deny_s`
    /// (the commander: the enemy mass seen, which falls with it); a pass takes the part of
    /// its hit points the wing's bombs carry, at `strike_hit_moving` of the chance while it
    /// moves; the expected loss to the flak there and on the way is taken off
    /// ([`Self::strike_loss`]).
    fn bomb_by_return(&self, v: &View, wing: &Wing) -> Option<UnitId> {
        let (w, cat) = (v.w, v.w.catalog());
        let wt = self.needs.w;
        let Wing { mass, power, dmg, speed, from } = *wing;
        let enemy_seen: i64 = needs::ARMY.iter().map(|&a| self.needs.seen_mass[a]).sum();
        let ret = self.class_return(needs::BOMBER);
        let mut best: Option<(i64, std::cmp::Reverse<UnitId>)> = None;
        for k in &v.contacts {
            if k.air || k.sub {
                continue;
            }
            let Some(u) = w.unit(k.id) else { continue };
            let Some(t) = cat.get(&u.type_id) else { continue };
            let made = (t.mass_per_tick - t.ext.maint_mass_per_tick).max(0) * TICK_HZ as i64 / SCALE;
            // The commander ends the game only if the pass kills it; short of that the damage
            // is repaired and worth nothing.
            let value = match k.role {
                Role::Commander if dmg >= u.hp => enemy_seen,
                Role::Commander => continue,
                _ => t.cost_mass / SCALE + made * wt.strike_deny_s,
            };
            let part = (dmg * 1_000 / u.hp.max(1)).min(1_000);
            let hit = if u.moving { wt.strike_hit_moving } else { 1_000 };
            let gain = value * part / 1_000 * hit / 1_000;
            let loss = Self::strike_loss(self.flak_on_run(from, k.pos), power, mass, ret);
            if gain <= loss {
                continue;
            }
            let ticks = dist(from, k.pos) / speed + 60 * U / speed;
            let score = (gain - loss) * 1_000 / ticks.max(1);
            let key = (score, std::cmp::Reverse(k.id));
            if best.is_none_or(|b| key > b) {
                best = Some(key);
            }
        }
        best.map(|b| b.1.0)
    }

    /// Phase 251: the remembered enemy eco cell a wing raids by expected return: the cell's
    /// eco value against the loss to the anti-air (and, for gunships, which fight there, the
    /// defences) at it and on the way, per tick of flight.
    fn cell_by_return(&self, v: &View, wing: &Wing, gunships: bool) -> Option<(i64, i64)> {
        let _ = v;
        let tm = self.tm();
        let Wing { mass, power, speed, from, .. } = *wing;
        let ret = self.class_return(if gunships { needs::GUNSHIP } else { needs::BOMBER });
        let mut best: Option<(i64, (i64, i64))> = None;
        for i in 0..tm.len() {
            let eco = tm.eco[i] as i64;
            if eco <= 0 {
                continue;
            }
            let pt = tm.center(i);
            let mut threat = self.flak_on_run(from, pt);
            if gunships {
                threat += tm.defense[i] as i64;
            }
            let loss = Self::strike_loss(threat, power, mass, ret);
            if eco <= loss {
                continue;
            }
            let ticks = dist(from, pt) / speed + 60 * U / speed;
            let score = (eco - loss) * 1_000 / ticks.max(1);
            if best.is_none_or(|(bs, bp)| score > bs || (score == bs && pt < bp)) {
                best = Some((score, pt));
            }
        }
        best.map(|b| b.1)
    }

    /// Phase 205: the remembered enemy eco cell a strike wing of `power` at `from` raids
    /// when nothing is in sight: no anti-air at it or on the way above half the wing's
    /// power, no defences above 60 %; outlying eco first.
    fn raid_cell(&self, v: &View, power: i64, from: (i64, i64)) -> Option<(i64, i64)> {
        let tm = self.tm();
        let enemy = v.focus.map(|f| f.1);
        let mut best: Option<(i64, (i64, i64))> = None;
        for i in 0..tm.len() {
            let eco = tm.eco[i] as i64;
            if eco <= 0 {
                continue;
            }
            let pt = tm.center(i);
            let mut aa = tm.sum(&tm.anti_air, pt, 30 * U);
            for f in [1, 2] {
                let mid = (from.0 + (pt.0 - from.0) * f / 3, from.1 + (pt.1 - from.1) * f / 3);
                aa += tm.sum(&tm.anti_air, mid, 25 * U);
            }
            if aa * 100 > power * 50 || tm.defense[i] as i64 * 100 > power * 60 {
                continue;
            }
            let score = eco * 1_000 / (dist(from, pt) / U + 64) + enemy.map(|e| dist(pt, e) / U).unwrap_or(0) - aa;
            if best.is_none_or(|(bs, bp)| score > bs || (score == bs && pt < bp)) {
                best = Some((score, pt));
            }
        }
        best.map(|b| b.1)
    }

    /// Phase 205: opens the air war once the land army first reached two thirds of attack
    /// strength (`min_attack_power`, all of it for a light air war: its first wave can be
    /// held), launched a push, the enemy flew, or [`AIR_OPEN_TICK`] passed. Latched.
    pub(super) fn air_war_gate(&mut self, v: &View) {
        if self.air.open.is_some() || self.needs.on {
            return;
        }
        let land: i64 = v
            .combat
            .iter()
            .filter(|u| matches!(self.tasks.get(&u.id), Some(Task::Army | Task::Guard)))
            .map(|u| ai_threat::unit_power(u).surface as i64)
            .sum();
        if self.behaviour.attacks > 0
            || land * 3 >= v.p.min_attack_power * if v.p.air_war >= AIR_WAR_FULL { 2 } else { 3 }
            || self.enemy_air_seen > 0
            || v.tick >= AIR_OPEN_TICK
        {
            self.air.open = Some(v.tick);
        }
    }

    /// Phase 205: air factories the share asks for (0 while the air war is closed).
    pub(super) fn air_war_factories(&self, inc: i64, p: &Profile) -> u32 {
        if self.air.open.is_none() {
            return 0;
        }
        (1 + inc * p.air_war / 100 / AIR_FAC_MASS).clamp(1, AIR_FAC_MAX) as u32
    }

    /// Phase 205: whether combat aircraft stay inside the profile's share of the army's
    /// mobile mass (the first wing is always allowed).
    fn air_share_left(&self, v: &View, strike: usize) -> bool {
        if strike < BOMB_WING {
            return true;
        }
        let cat = v.w.catalog();
        let (mut air, mut land) = (0i64, 0i64);
        for u in &v.combat {
            let m = cat.get(&u.type_id).map(|t| t.cost_mass).unwrap_or(0);
            if u.domain == NavDomain::Air {
                if u.role != Role::Experimental {
                    air += m;
                }
            } else {
                land += m;
            }
        }
        air * 100 < v.p.air_war * (air + land)
    }

    /// Own unarmed aircraft that are not transports (air scouts).
    /// Phase 205: the aircraft of task `t` the air planner may order. Under the air war an
    /// aircraft docked in air staging (carried) is left alone until it takes off again: the
    /// sim rejects every order for a carried unit, and the planner used to re-send "go home"
    /// to docked bombers every few seconds. Without the air war the rules-41 list is kept.
    fn flying<'a>(&self, v: &View<'a>, t: Task) -> Vec<&'a Unit> {
        let mut units = self.task_units(v, t);
        if v.p.air_war > 0 {
            units.retain(|u| u.carried_by.is_none());
        }
        units
    }

    pub(super) fn air_scouts<'a>(&self, v: &View<'a>) -> Vec<&'a Unit> {
        let cat = v.w.catalog();
        v.w.units()
            .filter(|u| {
                u.army == self.army
                    && u.alive
                    && u.domain == NavDomain::Air
                    && u.role == Role::Mobile
                    && u.weapons.is_empty()
                    && u.drone_of.is_none()
                    && cat.get(&u.type_id).is_some_and(|t| t.ext.transport.is_none())
            })
            .collect()
    }

    /// Phase 205: the air scout type to build now, if one is due.
    fn air_scout_pick(&self, v: &View, fac: &Unit) -> Option<String> {
        // Phase 206: more air scouts by intel level, replaced sooner.
        let lvl = v.p.intel;
        let (want, wait) = if lvl > 0 {
            let late = v.tick >= 12_000 || v.factories.iter().any(|f| f.tier >= 3);
            (intel::air_scouts_wanted(lvl, late), intel::replace_wait(lvl, true))
        } else {
            (1, AIR_SCOUT_WAIT)
        };
        let lost = if lvl > 0 { self.intel.air_lost } else { self.air.scout_lost };
        if self.air_scouts(v).len() >= want
            || (lost > 0 && v.tick < lost + wait)
            || (lvl > 0 && self.intel.built_air.len() >= intel::scout_budget(lvl, true))
        {
            return None;
        }
        let queued = v.factories.iter().any(|f| {
            f.build.as_ref().is_some_and(|b| {
                v.w.catalog().get(&b.unit_type).is_some_and(|t| t.domain == NavDomain::Air && t.weapons.is_empty())
            })
        });
        if queued {
            return None;
        }
        producible(v.w, v.f, fac, &v.f.air_units)
            .into_iter()
            .filter(|t| {
                t.domain == NavDomain::Air
                    && t.role == Role::Mobile
                    && t.weapons.is_empty()
                    && t.ext.transport.is_none()
                    && t.tier <= fac.tier.min(3)
            })
            .max_by_key(|t| (t.tier, std::cmp::Reverse(t.id.clone())))
            .map(|t| t.id.clone())
    }

    /// Phase 205: the air scout flies the enemy bases first, then the enemy's likely
    /// expansions (mass points far from our start, nearest the enemy first), around again
    /// with a fresh route when it is done.
    pub(super) fn plan_air_scout(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        if let Some(id) = self.air.scout
            && !v.w.unit(id).is_some_and(|u| u.alive && u.army == self.army)
        {
            self.air.scout = None;
            self.air.scout_lost = tick.max(1);
            self.air.route.clear();
            self.air.route_idx = 0;
        }
        let scouts = self.air_scouts(v);
        let Some(s) = scouts.iter().filter(|u| u.carried_by.is_none()).min_by_key(|u| u.id) else { return };
        // Phase 206: the first air scout keeps the route over the enemy's start and
        // expansions (what the air war's bomber targets come from); the extra ones work the
        // interest list.
        if v.p.intel > 0 {
            let rest: Vec<&Unit> = scouts.iter().copied().filter(|u| u.carried_by.is_none() && u.id != s.id).collect();
            self.plan_intel_air_scouts(v, &rest, out);
        }
        self.air.scout = Some(s.id);
        if self.air.route_idx >= self.air.route.len() {
            let mut route: Vec<(i64, i64)> = Vec::new();
            if let Some((_, fs)) = v.focus {
                route.push(fs);
            }
            for &(_, es) in &v.enemy_starts {
                if !route.contains(&es) {
                    route.push(es);
                }
            }
            let anchor = v.focus.map(|f| f.1).unwrap_or(v.start);
            let mut pts: Vec<(i64, i64)> =
                v.w.mass_points().iter().copied().filter(|&m| d2(m, v.start) > sq(120 * U)).collect();
            pts.sort_by_key(|&m| (d2(m, anchor), m));
            route.extend(pts.into_iter().step_by(2).take(10));
            if route.is_empty() {
                route.push(v.start);
            }
            self.air.route = route;
            self.air.route_idx = 0;
        }
        if !out.room() || self.recent(s.id, tick, 30) {
            return;
        }
        let wp = self.air.route[self.air.route_idx];
        let arrived = d2(pos(s), wp) <= sq(20 * U);
        if arrived {
            self.air.route_idx += 1;
        }
        if arrived || s.orders.is_empty() {
            let wp = self.air.route.get(self.air.route_idx).copied().unwrap_or(v.start);
            self.push_group(out, vec![s.id], wp, 1, tick);
        }
    }

    /// Phase 80 transport drops (island maps, [`Smart::land_locked`]): an idle
    /// transport picks up `drop_size` army units at the gather point and drops them on poorly
    /// defended enemy eco; landed units raid on their own.
    pub(super) fn plan_drops(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        if p.drops == 0 {
            return;
        }
        self.plan_landed(v, out);
        let alive = |id: UnitId| v.w.unit(id).is_some_and(|u| u.alive && u.army == self.army);
        let Some(mut d) = self.air.drop.take() else {
            self.start_drop(v, out);
            return;
        };
        d.cargo.retain(|id| alive(*id));
        let release = |s: &mut Self, cargo: &[UnitId]| {
            for id in cargo {
                if v.w.unit(*id).is_some_and(|u| u.carried_by.is_none()) {
                    s.tasks.insert(*id, Task::Army);
                }
            }
        };
        if !alive(d.transport) || d.cargo.is_empty() {
            if d.stage == 1 && !alive(d.transport) {
                self.air.drops_lost += 1;
            }
            release(self, &d.cargo);
            return;
        }
        let tr = v.w.unit(d.transport).expect("alive");
        let aboard =
            d.cargo.iter().filter(|id| v.w.unit(**id).is_some_and(|u| u.carried_by == Some(d.transport))).count();
        match d.stage {
            0 => {
                if aboard == d.cargo.len() || (aboard > 0 && tick > d.since + BOARD_TICKS) {
                    let loose: Vec<UnitId> = d
                        .cargo
                        .iter()
                        .copied()
                        .filter(|id| v.w.unit(*id).is_some_and(|u| u.carried_by != Some(d.transport)))
                        .collect();
                    release(self, &loose);
                    d.cargo.retain(|id| !loose.contains(id));
                    if self.fly_drop(out, d.transport, pos(tr), d.target) {
                        self.mark(&[d.transport], tick);
                        d.stage = 1;
                        d.since = tick;
                    }
                } else if tick > d.since + BOARD_TICKS {
                    release(self, &d.cargo);
                    return;
                }
                self.air.drop = Some(d);
            }
            _ => {
                if tr.cargo.is_empty() && aboard == 0 {
                    // Landed: the cargo raids, the transport flies home.
                    self.air.drops_flown += 1;
                    self.air.landed.extend(d.cargo.iter().copied());
                    self.air.landed_target = Some(d.target);
                    if out.push(Command::AttackMove {
                        units: d.cargo.clone(),
                        x: d.target.0,
                        y: d.target.1,
                        queue: false,
                    }) {
                        self.mark(&d.cargo, tick);
                    }
                    if self.fly_route(out, d.transport, pos(tr), v.start, None) {
                        self.mark(&[d.transport], tick);
                    }
                } else {
                    if tr.orders.is_empty() && !self.recent(d.transport, tick, p.reorder) {
                        self.fly_drop(out, d.transport, pos(tr), d.target);
                        self.mark(&[d.transport], tick);
                    }
                    self.air.drop = Some(d);
                }
            }
        }
    }

    /// SEB-37: the transport flies to the drop zone round the anti-air the army knows of
    /// (the threat map's [`ThreatMap::flight_route`]) and unloads there.
    fn fly_drop(&self, out: &mut Out, tr: UnitId, from: (i64, i64), target: (i64, i64)) -> bool {
        self.fly_route(out, tr, from, target, Some(target))
    }

    /// SEB-37: `Move` legs along the flak-avoiding route to `to`, then (with `unload`) the
    /// `Unload` there. With no anti-air known on the straight line this is the single order
    /// the Phase 80 drop gave. All or nothing: the orders go out only if the budget holds them.
    fn fly_route(
        &self,
        out: &mut Out,
        tr: UnitId,
        from: (i64, i64),
        to: (i64, i64),
        unload: Option<(i64, i64)>,
    ) -> bool {
        let route = self.tm().flight_route(from, to, DROP_FLAK_REACH);
        let legs = route.len() - usize::from(unload.is_some());
        if out.cmds.len() + route.len() > out.budget {
            return false;
        }
        for (k, &(x, y)) in route.iter().take(legs).enumerate() {
            out.push(Command::Move { units: vec![tr], x, y, queue: k > 0 });
        }
        if let Some((x, y)) = unload {
            out.push(Command::Unload { transports: vec![tr], x, y, queue: legs > 0 });
        }
        true
    }

    fn start_drop(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        // Harassment drops on land maps cost more than they raid (measured): drops only carry
        // the fight across water when the land army cannot reach the enemy.
        if tick < p.raid_start || self.phase == Phase::Defend || !out.room() || !self.land_locked(v) {
            return;
        }
        let cat = v.w.catalog();
        let Some(tr) = self
            .transports(v)
            .into_iter()
            .filter(|t| t.cargo.is_empty() && t.orders.is_empty() && d2(pos(t), v.start) <= sq(80 * U))
            .min_by_key(|t| t.id)
        else {
            return;
        };
        let cap = cat.get(&tr.type_id).and_then(|t| t.ext.transport.as_ref()).map(|s| s.small as usize).unwrap_or(0);
        let want = p.drop_size.min(cap);
        if want < 2 {
            return;
        }
        let mut cands: Vec<&Unit> = self
            .task_units(v, Task::Army)
            .into_iter()
            .filter(|u| {
                cat.get(&u.type_id).is_some_and(|t| t.ext.transport_class == 1)
                    && d2(pos(u), v.gather) <= sq(40 * U)
                    && u.carried_by.is_none()
                    && !matches!(u.orders.front(), Some(UnitOrder::Attack(_)))
            })
            .collect();
        if cands.len() < want {
            return;
        }
        cands.sort_by_key(|u| (std::cmp::Reverse(ai_threat::unit_power(u).surface), u.id));
        cands.truncate(want);
        let power: i64 = cands.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        let Some(target) = self.drop_target(v, power) else { return };
        let ids: Vec<UnitId> = cands.iter().map(|u| u.id).collect();
        if out.push(Command::Load { units: ids.clone(), transport: tr.id, queue: false }) {
            for id in &ids {
                self.tasks.insert(*id, Task::Drop);
            }
            self.mark(&ids, tick);
            self.mark(&[tr.id], tick);
            self.air.drop = Some(DropOp { transport: tr.id, cargo: ids, target, stage: 0, since: tick });
        }
    }

    /// Poorly defended enemy eco on walkable ground, preferring spots far from the enemy
    /// base (or, when the land army cannot reach the enemy at all, anything beatable).
    fn drop_target(&self, v: &View, power: i64) -> Option<(i64, i64)> {
        let tm = self.tm();
        let enemy = v.focus.map(|f| f.1)?;
        let land = v.w.domain_grid(NavDomain::Land);
        let locked = self.land_locked(v);
        let mut best: Option<(i64, (i64, i64))> = None;
        for i in 0..tm.len() {
            let eco = tm.eco[i] as i64;
            if eco <= 0 {
                continue;
            }
            let pt = tm.center(i);
            if !locked && d2(pt, enemy) <= sq(70 * U) {
                continue;
            }
            let aa = tm.sum(&tm.anti_air, pt, DROP_FLAK_REACH);
            if tm.surface_threat(pt, 30 * U) * 100 > power * 60 || aa > 40 {
                continue;
            }
            let score = eco + dist(pt, enemy) / U / 2 - aa * 4;
            if best.is_none_or(|(bs, bp)| score > bs || (score == bs && pt < bp)) {
                best = Some((score, pt));
            }
        }
        let (_, pt) = best?;
        nearest_open_cell(land, pt, 24 * U, None)
    }

    /// Dropped units: raid the next eco target near them, else the enemy base.
    fn plan_landed(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        self.air.landed.retain(|id| v.w.unit(*id).is_some_and(|u| u.alive && u.army == self.army));
        if self.air.landed.is_empty() {
            self.air.landed_target = None;
            return;
        }
        let units: Vec<&Unit> = self.air.landed.iter().filter_map(|id| v.w.unit(*id)).collect();
        let c = centroid(&units).unwrap_or(v.start);
        let t = self.air.landed_target.unwrap_or(c);
        let arrived = d2(c, t) <= sq(18 * U);
        let left = v.contacts.iter().any(|k| !k.air && d2(k.pos, t) <= sq(30 * U));
        if arrived && !left {
            let tm = self.tm();
            let next = (0..tm.len())
                .filter(|&i| tm.eco[i] > 0 && d2(tm.center(i), c) <= sq(150 * U))
                .max_by_key(|&i| (tm.eco[i] as i64 * 1_000 / (dist(c, tm.center(i)) / U + 64), std::cmp::Reverse(i)))
                .map(|i| tm.center(i));
            self.air.landed_target = next.or(v.focus.map(|f| f.1));
        }
        let Some(t) = self.air.landed_target else { return };
        let ids: Vec<UnitId> = units
            .iter()
            .filter(|u| u.orders.is_empty() && self.needs(u, t, 15 * U, tick, p.reorder))
            .map(|u| u.id)
            .collect();
        self.push_group(out, ids, t, 0, tick);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SEB-37: a drop flies round the anti-air the army knows of instead of straight over it,
    /// and with no anti-air known it is the single `Unload` the Phase 80 drop gave.
    #[test]
    fn drops_fly_round_known_anti_air() {
        let mut ai = ScriptedAi::with_profile(0, Profile::of(Difficulty::Hard));
        let Brain::Smart(s) = &mut ai.brain else { panic!() };
        s.threat = Some(ThreatMap::new((640 * U, 640 * U)));
        let (tr, from, to) = (7, (60 * U, 320 * U), (580 * U, 320 * U));
        let orders = |s: &Smart| {
            let mut out = Out { cmds: Vec::new(), budget: 40 };
            assert!(s.fly_drop(&mut out, tr, from, to));
            out.cmds
        };
        assert_eq!(
            orders(s),
            vec![Command::Unload { transports: vec![tr], x: to.0, y: to.1, queue: false }],
            "nothing known: straight"
        );
        // Anti-air across the straight line, open to the south.
        let tm = s.threat.as_mut().unwrap();
        tm.begin(1);
        for z in (150..=500).step_by(16) {
            tm.add_enemy((320 * U, z * U), Power { surface: 0, aa: 150 }, false, true, 0);
        }
        let cmds = orders(s);
        let n = cmds.len();
        assert!(n >= 2, "{cmds:?}");
        assert_eq!(cmds[n - 1], Command::Unload { transports: vec![tr], x: to.0, y: to.1, queue: true });
        let mut legs = Vec::new();
        for (k, c) in cmds[..n - 1].iter().enumerate() {
            let Command::Move { units, x, y, queue } = c else { panic!("{c:?}") };
            assert_eq!((units.as_slice(), *queue), (&[tr][..], k > 0));
            legs.push((*x, *y));
        }
        assert!(legs.iter().any(|p| p.1 < 150 * U || p.1 > 500 * U), "round the belt: {legs:?}");
        // No budget for the whole route: no order at all (the drop waits for the next think).
        let mut out = Out { cmds: Vec::new(), budget: 1 };
        assert!(!s.fly_drop(&mut out, tr, from, to) && out.cmds.is_empty());
    }
}
