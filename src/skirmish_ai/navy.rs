//! Phase 80: naval depth — sea-lane detection, naval factory scaling, fleet composition and
//! fleet command (naval battles, sub hunting, shore bombardment).
//!
//! Everything here runs only for profiles with `navy = 1`, and builds a navy only on maps
//! with a sea lane to the focus enemy ([`Sea::lane`]), so older profiles (and their golden
//! hashes) are unchanged.

use super::*;

/// Water (m²) a sea lane must offer before a navy is worth it: 12 000 of FA's 4 m path cells.
const SEA_MIN_AREA: i64 = 192_000;
/// The enemy's nearest reachable water must lie within this distance of its start.
const SHORE_REACH: i64 = 110 * U;
/// Our own water must lie within this distance of our start (the Phase 19 naval home).
const HOME_REACH: i64 = 90 * U;
/// Shore bombardment: ships go to reachable water within this distance of a target cell.
const BOMBARD_REACH: i64 = 34 * U;
/// Most ships a navy keeps.
const FLEET_CAP: usize = 30;
/// Ticks an enemy fleet sighting stays relevant.
const FLEET_MEMORY: u64 = 900;
/// Ticks between two fleet target re-evaluations.
const GOAL_EVERY: u64 = 60;

/// Sea lanes from this army's coast, computed once (pure function of the map and starts).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Sea {
    /// Coast cell near our start.
    pub home: Option<(i64, i64)>,
    /// Per enemy army: nearest water reachable from our coast and its distance to their start.
    pub lanes: Vec<(ArmyId, (i64, i64), i64)>,
    /// Cells of the connected water body and its area in m².
    pub cells: usize,
    pub area: i64,
    /// Per threat-map cell: reachable water within [`BOMBARD_REACH`] of its centre (shore
    /// bombardment spot), when the sea is big enough for fleets.
    pub shore: Vec<Option<(i64, i64)>>,
    /// SEB-37: a sea below [`SEA_MIN_AREA`]: its naval-grid cells (row-major indices,
    /// ascending), so enemy ships on our own water can be told from ships elsewhere.
    pub small: Vec<u32>,
}

impl Sea {
    pub(super) fn chart(w: &Skirmish, me: ArmyId, tm: &ThreatMap) -> Self {
        let mut s = Sea::default();
        let Some(start) = w.army(me).map(|a| a.start) else { return s };
        let ng = w.domain_grid(NavDomain::Naval);
        if ng.blocked_count() >= (ng.width as usize) * (ng.height as usize) {
            return s;
        }
        let Some(home) = nearest_open_cell(ng, start, HOME_REACH, None) else { return s };
        let water = Reach::flood(ng, home);
        s.cells = water.count;
        let cell_m = ng.cell_size_milli / U;
        s.area = water.count as i64 * cell_m * cell_m;
        s.home = Some(home);
        for a in w.armies() {
            if a.id == me || w.are_allies(me, a.id) {
                continue;
            }
            if let Some(p) = nearest_open_cell(ng, a.start, SHORE_REACH, Some(&water)) {
                s.lanes.push((a.id, p, dist(p, a.start)));
            }
        }
        if s.area >= SEA_MIN_AREA {
            s.shore = (0..tm.len()).map(|i| nearest_open_cell(ng, tm.center(i), BOMBARD_REACH, Some(&water))).collect();
        } else {
            for z in 0..ng.height {
                for x in 0..ng.width {
                    if water.get(x, z) {
                        s.small.push(z * ng.width + x);
                    }
                }
            }
        }
        s
    }

    /// SEB-37: `p` lies on our own small sea (or within one naval cell of it: ships hug the
    /// coast).
    pub(super) fn on_small_sea(&self, ng: &PathGrid, p: (i64, i64)) -> bool {
        if self.small.is_empty() {
            return false;
        }
        let (cx, cz) = ng.world_to_cell(p.0, p.1);
        (-1i64..=1).any(|dz| {
            (-1i64..=1).any(|dx| {
                let (x, z) = (cx as i64 + dx, cz as i64 + dz);
                x >= 0
                    && z >= 0
                    && x < ng.width as i64
                    && z < ng.height as i64
                    && self.small.binary_search(&((z as u32) * ng.width + x as u32)).is_ok()
            })
        })
    }

    /// The sea lane to `enemy`, if the water body is big enough for fleets.
    pub(super) fn lane(&self, enemy: ArmyId) -> Option<(i64, i64)> {
        if self.area < SEA_MIN_AREA {
            return None;
        }
        self.lanes.iter().find(|(a, ..)| *a == enemy).map(|l| l.1)
    }
}

/// Fleet command state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Fleet {
    /// Last enemy fleet sighting: centroid, naval power, tick.
    pub enemy: Option<((i64, i64), i64, u64)>,
    /// Enemy submarines last seen at this tick.
    pub subs_seen: u64,
    /// SEB-37: enemy ships last seen on our own small sea at this tick (0: never).
    pub small_seen: u64,
    pub sortie: bool,
    pub sortie_power: i64,
    pub regroup_until: u64,
    pub goal: Option<(i64, i64)>,
    pub goal_tick: u64,
    /// Sorties launched (statistics for `ai-tune eval`).
    pub sorties: u32,
}

/// A submarine: a `SUBMERSIBLE` naval unit (the blueprint category the sim's depth charges
/// and the renderer read), not a strategic missile carrier. SEB-37: by capability, not by
/// the unit's name (a renamed or translated sub was a surface ship to the AI before).
pub(super) fn is_sub(t: &UnitType) -> bool {
    t.domain == NavDomain::Naval && t.ext.categories.iter().any(|c| c == "SUBMERSIBLE") && t.missile_damage == 0
}

/// Anti-ship armament that reaches subs: torpedoes and depth charges (sub hunters,
/// destroyers, torpedo bombers). SEB-37: the weapon's `Anti Navy` / torpedo / depth-charge
/// flags from the blueprint (`naval_only`), not its label (FA's Aeon torpedo bomber's label
/// named neither, so it was built and flown as a plain bomber).
pub(super) fn has_torpedo(t: &UnitType) -> bool {
    t.weapons.iter().any(|w| w.anti_surface && w.naval_only)
}

impl Smart {
    /// Phase 80: the sea lane to the focus enemy (navy profiles only).
    pub(super) fn sea_lane(&self, v: &View) -> Option<(i64, i64)> {
        if !v.p.navy {
            return None;
        }
        let (fid, _) = v.focus?;
        self.sea.as_ref()?.lane(fid)
    }

    /// Phase 80 island map: a sea lane reaches the focus enemy and no land path does, not even
    /// within [`ISLAND_REACH`] of an enemy start (start markers often sit on blocked base cells;
    /// Phase 68). The land grid alone is not enough: slope-blocked dry maps split it too.
    pub(super) fn land_locked(&self, v: &View) -> bool {
        let lane = v.focus.is_some_and(|(fid, _)| self.sea.as_ref().is_some_and(|s| s.lane(fid).is_some()));
        lane && !v.enemy_starts.is_empty()
            && self.land.as_ref().is_some_and(|r| v.enemy_starts.iter().all(|(_, s)| !r.near_world(*s, ISLAND_REACH)))
    }

    /// SEB-37: enemy ships came onto our own small sea lately (a sea too small for a fleet of
    /// our own to pay, but not for theirs to shell our coast): the navy answers them.
    pub(super) fn small_sea_contested(&self, v: &View) -> bool {
        v.p.navy
            && self.naval_home.is_some()
            && self.fleet.small_seen > 0
            && v.tick < self.fleet.small_seen + 3 * FLEET_MEMORY
    }

    /// Phase 80 naval factory wants: only with a sea lane, scaled with income; on a small sea
    /// only while enemy ships are on it (SEB-37).
    pub(super) fn navy_wants(&self, v: &View, want: &mut Wants) {
        let (w, f, p) = (v.w, v.f, v.p);
        want.naval = 0;
        let small = self.small_sea_contested(v);
        if !p.naval || !has(w, &f.naval_factory) || (self.sea_lane(v).is_none() && !small) || v.count(Role::Factory) < 1
        {
            return;
        }
        let inc = v.inc_m_s();
        let threatened = small || self.fleet.enemy.is_some_and(|(.., t)| v.tick < t + 3 * FLEET_MEMORY);
        let mut n = if inc >= p.naval_income || threatened { 1 + (inc / p.naval_fac_income.max(1)) as u32 } else { 0 };
        if n > 0 && self.land_locked(v) {
            n += 1;
        }
        want.naval = n.min(p.max_naval_fac as u32);
    }

    /// Phase 80 naval production: the factory's whole roster (subs, sub hunters, AA boats),
    /// weighted against what the enemy fields.
    pub(super) fn fleet_choice(&mut self, v: &View, fac: &Unit) -> Option<String> {
        let navy = self.tasks.values().filter(|t| **t == Task::Naval).count();
        // Phase 250: with the need model the navy arm's share decides, not a cap.
        if self.needs.on {
            if !self.need_navy_short(v) {
                return None;
            }
        } else if navy >= FLEET_CAP {
            return None;
        }
        let subs = self.fleet.subs_seen > 0 && v.tick < self.fleet.subs_seen + 3 * FLEET_MEMORY;
        let air = self.enemy_air_seen > 0;
        let fleet_aa: i64 = self.task_units(v, Task::Naval).iter().map(|u| ai_threat::unit_power(u).aa as i64).sum();
        let aa_short = air && fleet_aa * 2 < self.enemy_air_seen as i64;
        let items: Vec<(String, u32)> = producible(v.w, v.f, fac, &v.f.naval_units)
            .into_iter()
            .filter(|t| {
                t.domain == NavDomain::Naval
                    && t.role == Role::Mobile
                    && t.tier <= fac.tier.min(3)
                    && !t.weapons.is_empty()
                    && !t.ext.mobile_factory
                    && t.cost_mass <= 9_500 * U
            })
            .map(|t| {
                let surf = t.weapons.iter().any(|w| w.anti_surface);
                let aa = t.weapons.iter().any(|w| w.anti_air);
                let mut wgt: u32 = match (surf, t.tier == fac.tier) {
                    (true, true) => 50,
                    (true, false) => 20,
                    (false, _) => 0,
                };
                // Attack subs (torpedoes only) wait for enemy subs; a submersible gun ship (the
                // Seraphim destroyer) is a line ship.
                if is_sub(t) && t.weapons.iter().filter(|w| w.anti_surface).all(|w| w.naval_only) && !subs {
                    wgt /= 2;
                }
                if aa && aa_short {
                    wgt += 40;
                }
                if has_torpedo(t) && subs {
                    wgt += 30;
                }
                (t.id.clone(), wgt)
            })
            .collect();
        self.weighted(&items)
    }

    /// Remembers enemy fleets and subs from this think's sightings.
    fn scan_navy(&mut self, v: &View) {
        let home = self.sea.as_ref().and_then(|s| s.home).unwrap_or(v.start);
        let naval: Vec<&Contact> = v.contacts.iter().filter(|k| k.naval).collect();
        if naval.iter().any(|k| k.sub) {
            self.fleet.subs_seen = v.tick;
        }
        if let Some(sea) = &self.sea
            && !sea.small.is_empty()
        {
            let ng = v.w.domain_grid(NavDomain::Naval);
            if naval.iter().any(|k| sea.on_small_sea(ng, k.pos)) {
                self.fleet.small_seen = v.tick;
            }
        }
        let Some(near) = naval.iter().min_by_key(|k| (d2(k.pos, home), k.id)) else { return };
        let group: Vec<&&Contact> = naval.iter().filter(|k| d2(k.pos, near.pos) <= sq(60 * U)).collect();
        let n = group.len() as i64;
        let c = group.iter().fold((0, 0), |(x, y), k| (x + k.pos.0, y + k.pos.1));
        let power: i64 = group.iter().map(|k| k.power.surface as i64).sum();
        self.fleet.enemy = Some(((c.0 / n, c.1 / n), power, v.tick));
    }

    /// Phase 80 fleet command: defend the coast, gather until the fleet is strong enough,
    /// then hunt enemy fleets (focus fire on subs with torpedo ships), bombard the shore,
    /// or sail the lane; retreat when outgunned or depleted.
    pub(super) fn plan_fleet(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        self.scan_navy(v);
        let navy = self.task_units(v, Task::Naval);
        if navy.is_empty() {
            self.fleet.sortie = false;
            self.fleet.goal = None;
            return;
        }
        let home = self.sea.as_ref().and_then(|s| s.home).or(self.naval_home).unwrap_or(v.start);
        let power: i64 = navy.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        let c = centroid(&navy).unwrap_or(home);
        let all: Vec<UnitId> = navy.iter().map(|u| u.id).collect();
        // Coast defence: enemy ships near our coast or base.
        let intruder = v
            .contacts
            .iter()
            .filter(|k| k.naval && (d2(k.pos, home) <= sq(DEFEND_RADIUS) || d2(k.pos, v.start) <= sq(DEFEND_RADIUS)))
            .min_by_key(|k| (d2(k.pos, home), k.id));
        if let Some(k) = intruder {
            let ids: Vec<UnitId> =
                navy.iter().filter(|u| self.needs(u, k.pos, 20 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, k.pos, 0, tick);
            return;
        }
        if self.fleet.sortie {
            let danger = self.tm().surface_threat(c, 40 * U);
            let outgunned = danger > 150 && danger * 100 > power * p.retreat_ratio.max(120);
            let depleted = power * 100 < self.fleet.sortie_power * 35;
            if outgunned || depleted {
                self.fleet.sortie = false;
                self.fleet.regroup_until = tick + 600;
                self.fleet.goal = None;
                self.push_group(out, all, home, 1, tick);
                return;
            }
        } else {
            let ready = tick >= self.fleet.regroup_until && (power >= p.fleet_power || navy.len() >= 12);
            if !ready {
                let ids: Vec<UnitId> = navy
                    .iter()
                    .filter(|u| {
                        u.orders.is_empty() && d2(pos(u), home) > sq(30 * U) && !self.recent(u.id, tick, p.reorder)
                    })
                    .map(|u| u.id)
                    .collect();
                self.push_group(out, ids, home, 1, tick);
                return;
            }
            self.fleet.sortie = true;
            self.fleet.sortie_power = power;
            self.fleet.sorties += 1;
            self.fleet.goal = None;
        }
        if self.fleet.goal.is_none() || tick >= self.fleet.goal_tick + GOAL_EVERY {
            self.fleet.goal = Some(self.fleet_goal(v, c, power, home));
            self.fleet.goal_tick = tick;
        }
        let goal = self.fleet.goal.unwrap_or(home);
        // Sub hunting: torpedo ships focus the nearest visible sub.
        let mut focused: BTreeSet<UnitId> = BTreeSet::new();
        if let Some(sub) =
            v.contacts.iter().filter(|k| k.sub && d2(k.pos, c) <= sq(60 * U)).min_by_key(|k| (d2(k.pos, c), k.id))
        {
            let cat = v.w.catalog();
            let ids: Vec<UnitId> = navy
                .iter()
                .filter(|u| {
                    cat.get(&u.type_id).is_some_and(has_torpedo)
                        && d2(pos(u), sub.pos) <= sq(70 * U)
                        && !matches!(u.orders.front(), Some(UnitOrder::Attack(x)) if *x == sub.id)
                        && !self.recent(u.id, tick, p.reorder)
                })
                .map(|u| u.id)
                .collect();
            if !ids.is_empty() && out.push(Command::Attack { units: ids.clone(), target: sub.id, queue: false }) {
                focused.extend(ids.iter().copied());
                self.mark(&ids, tick);
            }
        }
        // Stragglers at home sail in groups; the rest keep pushing.
        let (at_home, front): (Vec<&Unit>, Vec<&Unit>) = navy
            .iter()
            .copied()
            .filter(|u| !focused.contains(&u.id))
            .partition(|u| d2(pos(u), home) <= sq(40 * U) && d2(c, home) > sq(60 * U));
        let mut ids: Vec<UnitId> =
            front.iter().filter(|u| self.needs(u, goal, 25 * U, tick, p.reorder)).map(|u| u.id).collect();
        let idle_home: Vec<UnitId> =
            at_home.iter().filter(|u| self.needs(u, goal, 25 * U, tick, p.reorder)).map(|u| u.id).collect();
        if idle_home.len() >= 3 {
            ids.extend(idle_home);
        }
        self.push_group(out, ids, goal, 0, tick);
    }

    /// Where the fleet goes: a beatable enemy fleet, else the best shore target it can
    /// bombard, else the sea lane off the enemy base.
    fn fleet_goal(&self, v: &View, from: (i64, i64), power: i64, home: (i64, i64)) -> (i64, i64) {
        let p = v.p;
        if let Some((at, epow, t)) = self.fleet.enemy
            && v.tick < t + FLEET_MEMORY
            && epow * p.attack_ratio <= power * 100
        {
            return at;
        }
        let tm = self.tm();
        let mut best: Option<(i64, (i64, i64))> = None;
        if let Some(sea) = &self.sea {
            for (i, spot) in sea.shore.iter().enumerate() {
                let Some(spot) = *spot else { continue };
                let (e, d) = (tm.eco[i] as i64, tm.defense[i] as i64);
                if e <= 0 && d <= 0 {
                    continue;
                }
                let risk = tm.surface_threat(spot, 36 * U);
                if risk * p.attack_ratio > power * 100 {
                    continue;
                }
                let score = (e + d / 4 + 50) * 1_000 / (dist(from, spot) / U + 64);
                if best.is_none_or(|(bs, bp)| score > bs || (score == bs && spot < bp)) {
                    best = Some((score, spot));
                }
            }
        }
        best.map(|b| b.1).or_else(|| self.sea_lane(v)).unwrap_or(home)
    }
}

/// Phase 80 map probe (`farust ai-tune water`): one line per army describing its sea lanes.
pub fn sea_report(w: &Skirmish) -> Vec<String> {
    let tm = ThreatMap::new(w.size());
    w.armies()
        .iter()
        .map(|a| {
            let s = Sea::chart(w, a.id, &tm);
            let lanes: Vec<String> = s
                .lanes
                .iter()
                .map(|(e, _, d)| {
                    format!("army {e} at {} m{}", d / U, if s.lane(*e).is_some() { "" } else { " (small)" })
                })
                .collect();
            format!(
                "army {}: {} water cells{}, {} shore cells, lanes: {}",
                a.id,
                s.cells,
                if s.home.is_some() { "" } else { " (no coast)" },
                s.shore.iter().filter(|x| x.is_some()).count(),
                if lanes.is_empty() { "none".to_string() } else { lanes.join(", ") }
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::skirmish::ArmySetup;
    use crate::skirmish::tests::{test_catalog, test_world};

    /// 640 m square, 8 m cells: land west of x = 120 m and east of x = 520 m, open water between
    /// (no land path between the bases). Each faction gets a naval factory and a frigate.
    pub(super) fn sea_world(seed: u64) -> Skirmish {
        sea_world_band(seed, 0, 640)
    }

    /// [`sea_world`] with water only between `z0` and `z1` (m): a narrow band is a small sea
    /// (both bases on its coast, land round its ends).
    pub(super) fn sea_world_band(seed: u64, z0: i64, z1: i64) -> Skirmish {
        let mut cat = test_catalog();
        for (fi, (nf, ship)) in [("RNF", "RS"), ("BNF", "BS")].into_iter().enumerate() {
            let fac_id = cat.factions[fi].factory.clone();
            let tank_id = cat.factions[fi].land_units[0].clone();
            let mut f = cat.types[&fac_id].clone();
            f.id = nf.into();
            f.name = nf.into();
            f.role = Role::NavalFactory;
            f.upgrades_to = None;
            f.ext.water_only = true;
            let mut s = cat.types[&tank_id].clone();
            s.id = ship.into();
            s.name = "Frigate".into();
            s.domain = NavDomain::Naval;
            s.max_hp *= 3;
            s.ext.transport_class = 0;
            s.motion = crate::skirmish::MotionSpec::default_for(NavDomain::Naval, s.speed_per_tick, false);
            cat.types.insert(nf.into(), f);
            cat.types.insert(ship.into(), s);
            cat.factions[fi].naval_factory = nf.into();
            // Engineers build the shoreline factory from the beach: the synthetic grid's coarse
            // 8 m cells stop land units well short of a site in the water.
            let eng = cat.factions[fi].engineer.clone();
            cat.types.get_mut(&eng).unwrap().build_range = 60 * U;
            cat.factions[fi].naval_units = vec![ship.into()];
        }
        let n = 80u32;
        let cell = 8 * U;
        let (mut land, mut naval) = (PathGrid::new(n, n, cell), PathGrid::new(n, n, cell));
        for z in 0..n {
            for x in 0..n {
                let wx = x as i64 * cell + cell / 2;
                let wz = z as i64 * cell + cell / 2;
                let water = (120 * U..520 * U).contains(&wx) && (z0 * U..z1 * U).contains(&wz);
                land.set_blocked(x, z, water);
                naval.set_blocked(x, z, !water);
            }
        }
        let mass: Vec<(i64, i64)> =
            [30, 50, 70, 90].iter().flat_map(|&x| [(x * U, 280 * U), ((640 - x) * U, 280 * U)]).collect();
        let mut w = Skirmish::new(
            cat,
            land,
            (640 * U, 640 * U),
            mass,
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (60 * U, 320 * U), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (580 * U, 320 * U), team: 1 },
            ],
            seed,
        )
        .unwrap();
        w.set_domain_grids(naval, PathGrid::new(n, n, cell), Vec::new());
        w
    }

    pub(super) fn navy_profile() -> Profile {
        // Phase 250: the need model off — these tests pin Phase 80's navy code; the test
        // catalog's economy (about 2 mass/s for the navy) pays for no 50 mass/s naval yard under
        // the split. The need model's navy is checked on FA data (`ai-tune respond --check`).
        Profile {
            navy: true,
            air_ctl: 2,
            drops: 1,
            fleet_power: 1,
            naval_income: 2,
            need: 0,
            ..Profile::of(Difficulty::Hard)
        }
    }

    #[test]
    fn sea_lanes_are_charted_only_where_fleets_can_reach_the_enemy() {
        let w = sea_world(1);
        let tm = ThreatMap::new(w.size());
        for (me, enemy) in [(0u8, 1u8), (1, 0)] {
            let s = Sea::chart(&w, me, &tm);
            assert!(s.area >= SEA_MIN_AREA, "{s:?}");
            let lane = s.lane(enemy).expect("lane to the enemy coast");
            let enemy_start = w.army(enemy).unwrap().start;
            assert!(dist(lane, enemy_start) <= SHORE_REACH);
            assert!(s.shore.iter().any(Option::is_some), "bombardment spots");
        }
        // A land map has no sea; the report says so.
        let land = test_world(1);
        assert!(Sea::chart(&land, 0, &ThreatMap::new(land.size())).lane(1).is_none());
        assert!(sea_report(&land).iter().all(|l| l.contains("(small)")), "{:?}", sea_report(&land));
        assert!(sea_report(&w).iter().all(|l| l.contains("lanes: army")), "{:?}", sea_report(&w));
    }

    #[test]
    fn navy_profiles_build_fleets_that_fight_at_sea() {
        let run = |fleets: bool| {
            let mut w = sea_world(7);
            // Opening fleets so the battle does not wait for the economy.
            for i in 0..if fleets { 4 } else { 0 } {
                w.spawn_unit(0, "RS", (200 * U, (290 + 15 * i) * U)).unwrap();
                w.spawn_unit(1, "BS", (440 * U, (290 + 15 * i) * U)).unwrap();
            }
            let mut ais = [ScriptedAi::with_profile(0, navy_profile()), ScriptedAi::with_profile(1, navy_profile())];
            let mut nfac = [0usize; 2];
            let mut ships = 0usize;
            for _ in 0..6_000 {
                for (a, ai) in ais.iter_mut().enumerate() {
                    for c in ai.decide(&w) {
                        if a == 0 && matches!(&c, Command::Produce { unit_type, .. } if unit_type == "RS") {
                            ships += 1;
                        }
                        w.issue(a as u8, c);
                    }
                }
                w.step();
                for (a, n) in nfac.iter_mut().enumerate() {
                    let now =
                        w.units().filter(|u| u.army == a as u8 && u.role == Role::NavalFactory && u.alive).count();
                    *n = (*n).max(now);
                }
                if w.result().is_some() {
                    break;
                }
            }
            let ops = [ais[0].ops(), ais[1].ops()];
            (w, ops, (nfac, ships))
        };
        // From scratch: a naval factory and ship orders on the sea-lane map (the test
        // catalog's blue economy stalls on energy, so only red is required to get there).
        let (_, _, (nfac, ships)) = run(false);
        assert!(nfac[0] >= 1, "naval factory on a sea-lane map: {nfac:?}");
        assert!(ships >= 1, "ship production ordered: {ships}");
        // With fleets at sea they sortie and fight each other.
        let (w, ops, _) = run(true);
        let (ship_kills, naval_lost) = w.naval_stats();
        assert!(ship_kills >= 3, "a naval battle: {ship_kills} ship-vs-ship kills ({naval_lost} lost)");
        assert!(ops[0][0] >= 1 && ops[1][0] >= 1, "both fleets sortied: {ops:?}");
        let (w2, ops2, _) = run(true);
        assert_eq!((w.state_hash(), ops), (w2.state_hash(), ops2), "deterministic");
    }

    /// SEB-37: a sea too small for a fleet of our own to pay gets no navy while it is quiet,
    /// and one as soon as enemy ships come onto it (before: never, whatever sailed there).
    #[test]
    fn small_seas_get_a_navy_when_enemy_ships_come_onto_them() {
        let run = |raiders: bool| {
            let mut w = sea_world_band(5, 240, 400);
            let tm = ThreatMap::new(w.size());
            let sea = Sea::chart(&w, 0, &tm);
            assert!(sea.area < SEA_MIN_AREA && sea.lane(1).is_none() && !sea.small.is_empty(), "small sea");
            // A tower on the beach (the test catalog's base units see little of the water).
            let pd = w.catalog().factions[0].point_defense.clone();
            w.spawn_unit(0, &pd, (110 * U, 320 * U)).unwrap();
            let mut ai = ScriptedAi::with_profile(0, navy_profile());
            let (mut nfac, mut seen) = (0usize, 0u64);
            for t in 0..6_000 {
                // The enemy keeps sending a raider at our coast.
                if raiders && t % 600 == 0 {
                    let id = w.spawn_unit(1, "BS", (480 * U, 320 * U)).unwrap();
                    w.issue(1, Command::AttackMove { units: vec![id], x: 130 * U, y: 320 * U, queue: false });
                }
                for c in ai.decide(&w) {
                    w.issue(0, c);
                }
                w.step();
                nfac = nfac.max(w.units().filter(|u| u.army == 0 && u.role == Role::NavalFactory && u.alive).count());
                let Brain::Smart(s) = &ai.brain else { panic!() };
                seen = seen.max(s.fleet.small_seen);
                if w.result().is_some() {
                    break;
                }
            }
            (nfac, seen)
        };
        let (quiet, seen) = run(false);
        assert_eq!((quiet, seen), (0, 0), "a quiet small sea: no navy");
        let (raided, seen) = run(true);
        assert!(seen > 0, "the raiders were seen on our sea");
        assert!(raided >= 1, "a naval factory answers enemy ships on our small sea: {raided}");
    }

    /// SEB-37: subs and sub hunters by what the blueprint says they are, not by name.
    #[test]
    fn subs_and_torpedo_armament_are_known_by_capability() {
        let cat = test_catalog();
        let tank = cat.types[&cat.factions[0].land_units[0]].clone();
        let mut ship = tank.clone();
        ship.domain = NavDomain::Naval;
        // A sub under any name: the category decides.
        let mut sub = ship.clone();
        sub.name = "Tiefseejäger".into();
        sub.ext.categories = vec!["NAVAL".into(), "SUBMERSIBLE".into()];
        assert!(is_sub(&sub));
        let mut named = ship.clone();
        named.name = "Attack Submarine".into();
        assert!(!is_sub(&named), "a surface ship that is called a submarine");
        let mut boomer = sub.clone();
        boomer.missile_damage = 70_000 * SCALE;
        assert!(!is_sub(&boomer), "strategic missile subs are not hunted as attack subs");
        assert!(!is_sub(&tank));
        // Torpedoes: the weapon's anti-navy flag, whatever its label.
        let mut torp = ship.clone();
        assert!(!has_torpedo(&torp));
        torp.weapons[0].label = "Weapon1".into();
        torp.weapons[0].naval_only = true;
        assert!(has_torpedo(&torp));
        let mut labelled = ship;
        labelled.weapons[0].label = "Torpedo".into();
        assert!(!has_torpedo(&labelled), "a label alone is no torpedo");
    }

    /// SEB-37 on FA data (skips without an install): every faction's attack submarine is a
    /// sub, its anti-sub ships and FA's torpedo bombers carry torpedoes.
    #[test]
    fn fa_subs_and_torpedo_bombers_by_capability() {
        let gd = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&gd).join("units.scd").is_file() {
            eprintln!("skipped: no Forged Alliance install");
            return;
        }
        let cat = crate::skirmish::Catalog::load(&gd).expect("FA catalog");
        // Attack subs (UEF, Cybran, Aeon, Seraphim T1) and the T3 strategic sub (not a target).
        for id in ["UES0203", "URS0203", "UAS0203", "XSS0203"] {
            let t = cat.get(id).unwrap_or_else(|| panic!("{id}"));
            assert!(is_sub(t), "{id} {}", t.name);
            assert!(has_torpedo(t), "{id} fires torpedoes");
        }
        assert!(!is_sub(cat.get("UES0304").expect("UES0304")), "strategic sub");
        // Torpedo bombers (UEF, Aeon: the Aeon one's label never said torpedo).
        for id in ["UEA0204", "UAA0204"] {
            let t = cat.get(id).unwrap_or_else(|| panic!("{id}"));
            assert!(has_torpedo(t), "{id} {}", t.name);
        }
        // Surface ships are no subs.
        for id in ["UES0103", "UES0201"] {
            assert!(!is_sub(cat.get(id).expect(id)), "{id}");
        }
    }

    #[test]
    fn phase80_knobs_are_off_for_every_shipped_benchmark() {
        for d in [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard19, Difficulty::Hard52] {
            let p = Profile::of(d);
            assert!(!p.navy && p.air_ctl == 0 && p.drops == 0, "{d}");
        }
        // Without the knobs the AI builds no navy at all on the sea map's start (Phase 19
        // naval logic needs a 2nd land factory and income first) and charts nothing.
        let mut w = sea_world(3);
        let mut ai = ScriptedAi::with_difficulty(0, Difficulty::Hard52);
        for _ in 0..300 {
            ai.think(&mut w);
            w.step();
        }
        let Brain::Smart(s) = &ai.brain else { panic!() };
        assert!(s.sea.is_none());
    }
}
