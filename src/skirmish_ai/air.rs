//! Phase 80: air control (fighter screens, bomber runs, gunship raids) and transport drops.
//!
//! Runs only for profiles with `air_ctl` (1: on water maps, 2: everywhere) / `drops > 0`;
//! older profiles — and `air_ctl = 1` on land maps — keep the Phase 19 air cover and strikes.

use super::*;

/// Smallest bomber wing that flies a run / gunship group that raids.
const BOMB_WING: usize = 3;
const GUN_WING: usize = 3;
/// Ticks a bomber run may chase one target before it is re-picked.
const RUN_TICKS: u64 = 900;
/// Ticks a drop may wait for its passengers before it is called off.
const BOARD_TICKS: u64 = 600;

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
    /// Bomber runs and gunship raids started (statistics).
    pub runs: u32,
    pub raids: u32,
    /// Air control in effect this think (`air_ctl` resolved for the map).
    pub on: bool,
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
        let fighters = self.task_units(v, Task::AirDef);
        let my_aa: i64 = fighters.iter().map(|u| ai_threat::unit_power(u).aa as i64).sum();
        if self.enemy_air_seen > 0 && my_aa * 3 < self.enemy_air_seen as i64 * 4 {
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
        if fighters.len() < if v.p.micro { 4 } else { 3 } {
            return best(0, false).or_else(|| best(1, false));
        }
        let (bombers, gunships) = (count(Task::Bomber), count(Task::Gunship));
        if bombers + gunships < 12 {
            let fleet = self.fleet.enemy.is_some_and(|(.., t)| v.tick < t + 1_800);
            let gun = gunships < bombers && by.contains_key(&2);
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
        let fighters = self.task_units(v, Task::AirDef);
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
        let bombers = self.task_units(v, Task::Bomber);
        if bombers.len() < BOMB_WING {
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
                } else if k.structure {
                    k.eco as i64
                } else {
                    0
                };
                if val <= 0 {
                    continue;
                }
                let aa = tm.sum(&tm.anti_air, k.pos, 30 * U);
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
        let guns = self.task_units(v, Task::Gunship);
        if guns.len() < GUN_WING {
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
                    if out.push(Command::Unload {
                        transports: vec![d.transport],
                        x: d.target.0,
                        y: d.target.1,
                        queue: false,
                    }) {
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
                    if out.push(Command::Move { units: vec![d.transport], x: v.start.0, y: v.start.1, queue: false }) {
                        self.mark(&[d.transport], tick);
                    }
                } else {
                    if tr.orders.is_empty() && !self.recent(d.transport, tick, p.reorder) {
                        out.push(Command::Unload {
                            transports: vec![d.transport],
                            x: d.target.0,
                            y: d.target.1,
                            queue: false,
                        });
                        self.mark(&[d.transport], tick);
                    }
                    self.air.drop = Some(d);
                }
            }
        }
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
            let aa = tm.sum(&tm.anti_air, pt, 40 * U);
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
