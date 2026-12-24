//! Phase 206: scouting, an interest list, intel structures and reactions to what was seen.
//!
//! Modelled on the structure of Forged Alliance's skirmish AI (described in our own words,
//! nothing copied): the brain keeps an *interest list* of places worth seeing — the enemy
//! starts (high priority), structures its units have spotted (high), the mass points of the
//! map (low) and radar contacts nobody has identified (must-see) — each with the tick it was
//! last in sight. Scouts take the most overdue place nobody else has claimed, weighted by
//! priority and distance; air scouts avoid remembered flak unless the place is long overdue,
//! land scouts avoid remembered defences. Scouts are replaced as they die, intel structures
//! cover the base (radar, upgraded to omni as the economy carries it), and what was seen
//! drives defences: the first sighting of each threat class (aircraft, navy, artillery,
//! tactical launchers, strategic launchers, T3, experimentals) is remembered with where it
//! was, and the defence planners read those memories (`Smart::seen`).
//!
//! Everything here reads only what the army's own (and allied) units see: the threat map's
//! sight / radar cells and the `View::contacts` of this think. The enemy start positions
//! are public map knowledge (every player sees them in the lobby), as in FA's fixed-spawn
//! scouting.
//!
//! Scaled by the profile knob `intel` (0 = off, the rules-42 scouting; 1 `normal`,
//! 2 the tuned hard and Nemesis, 3 Fortress).

use super::*;

/// Most places on the interest list.
const POI_MAX: usize = 56;
/// Places closer than this merge (world units).
const POI_MERGE: i64 = 28 * U;
/// A scout counts as arrived this close to its place.
const ARRIVE: i64 = 14 * U;
/// A place is not sent a scout again within this many ticks of being seen.
const RESEEN: u64 = 600;
/// An unidentified radar contact becomes a must-see place after this long out of sight.
const BLIP_STALE: u64 = 300;
/// Places near where a scout died wait this long (unless long overdue).
const DEATH_MEMORY: u64 = 3_000;
/// The production budget counts scouts that appeared within this window (5 minutes).
const BUDGET_WINDOW: u64 = 3_000;

/// Threat classes remembered (index into [`Intel::first`]).
pub(super) const SEEN_AIR: usize = 0;
pub(super) const SEEN_NAVY: usize = 1;
pub(super) const SEEN_ARTY: usize = 2;
pub(super) const SEEN_TML: usize = 3;
pub(super) const SEEN_NUKE: usize = 4;
pub(super) const SEEN_T3: usize = 5;
pub(super) const SEEN_EXP: usize = 6;
pub const SEEN_NAMES: [&str; 7] =
    ["aircraft", "navy", "artillery", "tactical launcher", "strategic launcher", "T3", "experimental"];

fn has_cat(t: &UnitType, c: &str) -> bool {
    t.ext.categories.iter().any(|x| x == c)
}

/// Scout kind of a unit type: `Some(false)` a land (or naval) scout, `Some(true)` an air
/// scout; `None` for anything else. A scout is a mobile unit with the `SCOUT` category, or
/// an unarmed aircraft that is no transport.
pub fn scout_kind(t: &UnitType) -> Option<bool> {
    if t.role != Role::Mobile {
        return None;
    }
    let air = t.domain == NavDomain::Air;
    if has_cat(t, "SCOUT") || (air && t.weapons.is_empty() && t.ext.transport.is_none()) {
        return Some(air);
    }
    None
}

/// Threat classes of a seen (or finished) enemy unit type, as bits over [`SEEN_NAMES`].
pub fn threat_bits(t: &UnitType) -> u8 {
    let mut b = 0u8;
    if t.domain == NavDomain::Air
        && matches!(t.role, Role::Mobile | Role::Experimental)
        && !t.weapons.is_empty()
        && t.ext.transport.is_none()
    {
        b |= 1 << SEEN_AIR;
    }
    if t.domain == NavDomain::Naval && matches!(t.role, Role::Mobile | Role::Experimental) {
        b |= 1 << SEEN_NAVY;
    }
    if t.role.is_structure() && t.speed_per_tick == 0 && has_cat(t, "ARTILLERY") && t.tier >= 2 {
        b |= 1 << SEEN_ARTY;
    }
    if t.role == Role::MissileSilo && t.tier < 3 {
        b |= 1 << SEEN_TML;
    }
    if t.role == Role::MissileSilo && t.tier >= 3 {
        b |= 1 << SEEN_NUKE;
    }
    if t.tier >= 3 {
        b |= 1 << SEEN_T3;
    }
    if t.role == Role::Experimental || t.tier >= 4 {
        b |= 1 << SEEN_EXP;
    }
    b
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PoiKind {
    /// An enemy start (public knowledge): high priority.
    Start,
    /// Where an enemy structure was seen: high priority.
    Structure,
    /// A mass point: low priority (expansions).
    Expansion,
    /// An unidentified radar contact: see it once.
    Blip,
}

impl PoiKind {
    fn weight(self) -> i64 {
        match self {
            PoiKind::Start => 3,
            PoiKind::Structure => 3,
            PoiKind::Expansion => 1,
            PoiKind::Blip => 4,
        }
    }
}

/// One place on the interest list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Poi {
    pub pos: (i64, i64),
    pub kind: PoiKind,
    /// Tick the place was last in sight (0 = never).
    pub last: u64,
    /// Tick it was added.
    pub added: u64,
    /// Scout on its way there.
    pub claim: Option<UnitId>,
    /// Closer to an enemy start than to ours.
    pub enemy_side: bool,
}

/// Phase 206 scouting / intel state of one army.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Intel {
    pub init: bool,
    pub pois: Vec<Poi>,
    /// First / last tick each threat class was seen (0 = never) and where it was last seen.
    pub first: [u64; 7],
    pub last: [u64; 7],
    pub at: [(i64, i64); 7],
    /// Radar contacts of this think (positions only: they are unidentified).
    pub blips: Vec<(i64, i64)>,
    /// Tick the last land scout was lost, and the land scouts alive at the last think.
    pub land_lost: u64,
    pub land_ids: Vec<(UnitId, (i64, i64))>,
    /// Air scouts alive at the last think (and where), the tick the last was lost.
    pub air_ids: Vec<(UnitId, (i64, i64))>,
    pub air_lost: u64,
    /// Ticks new land / air scouts appeared (the production budget's window).
    pub built_land: Vec<u64>,
    pub built_air: Vec<u64>,
    /// Where scouts died lately `(pos, tick, air)`: places near them wait.
    pub deaths: Vec<((i64, i64), u64, bool)>,
    /// Statistics (write-only): scouts lost, places visited.
    pub scouts_lost: u32,
    pub visits: u32,
    /// Timeline for reports (write-only): `(tick, what)`.
    pub notes: Vec<(u64, String)>,
    /// Whether the faction has a real land scout (`None` until a land factory stands).
    pub land_scout: Option<bool>,
    /// Last tick each threat-map cell was in sight (0 = never): idle scouts explore the
    /// stalest reachable cells when the interest list has nothing due.
    pub cell_seen: Vec<u64>,
    /// SEB-143: the land scout riding with the push as its eyes (see [`Smart::plan_spotter`]),
    /// and whether the push wanted one at the last think (one more scout is kept then).
    pub spotter: Option<UnitId>,
    pub spotter_wanted: bool,
    /// SEB-143: a push that out-ranges its own sight and has no spotter, `(target, the
    /// longest such weapon range)`: a radar is wanted that covers the target.
    pub blind_push: Option<((i64, i64), i64)>,
}

impl Intel {
    pub(super) fn note(&mut self, tick: u64, s: String) {
        if self.notes.len() < 300 {
            self.notes.push((tick, s));
        }
    }

    /// Ticks since class `k` was last seen (`u64::MAX` = never).
    pub(super) fn since(&self, k: usize, tick: u64) -> u64 {
        if self.last[k] == 0 { u64::MAX } else { tick.saturating_sub(self.last[k]) }
    }

    pub(super) fn seen(&self, k: usize) -> bool {
        self.first[k] > 0
    }
}

/// Within this distance of the nearest enemy start (a small map, SCMP_013's 200 m) the
/// army's own sight covers much of the map: one land scout fewer.
const SMALL_MAP: i64 = 300 * U;

/// Land scouts `v`'s army keeps (see [`land_scouts_wanted`]), one fewer on a small map.
pub(super) fn land_scouts_for(v: &View) -> usize {
    let want = land_scouts_wanted(v.p.intel, v.enemy_starts.len());
    let near = v.enemy_starts.iter().any(|(_, e)| d2(*e, v.start) <= sq(SMALL_MAP));
    if near && want > 1 { want - 1 } else { want }
}

/// Land scouts an army keeps at intel level `lvl` against `enemies` enemy armies.
pub(super) fn land_scouts_wanted(lvl: i64, enemies: usize) -> usize {
    match lvl {
        ..=0 => 0,
        1 => 1,
        2 => 2,
        _ => (2 + enemies).min(3),
    }
}

/// Air scouts an army keeps at intel level `lvl` (`late`: from 20 minutes or T3).
pub(super) fn air_scouts_wanted(lvl: i64, late: bool) -> usize {
    match lvl {
        ..=0 => 1,
        1 => 1,
        2 => 1 + usize::from(late),
        _ => 2 + usize::from(late),
    }
}

/// Most scouts of a kind that may appear within [`BUDGET_WINDOW`] (5 minutes).
pub(super) fn scout_budget(lvl: i64, air: bool) -> usize {
    match (lvl, air) {
        (..=1, _) => 2,
        (2, false) => 3,
        (2, true) => 2,
        (_, false) => 3,
        (_, true) => 3,
    }
}

/// Mass income (per second) from which intel level `lvl` upgrades a radar of `tier`: T1 to
/// T2 at 60 / 50 / 20, T2 to omni never / 150 / 60 for levels 1 / 2 / 3.
pub(super) fn radar_step_income(lvl: i64, tier: u8) -> i64 {
    match (lvl, tier) {
        (..=0, _) => i64::MAX,
        (1, 1) => 60,
        (1, _) => i64::MAX,
        (2, 1) => 50,
        (2, _) => 150,
        (_, 1) => 20,
        (_, _) => 60,
    }
}

/// Mass income (per second) from which intel level `lvl` upgrades a shield to one costing
/// `next_cost` (milli-mass): the Fortress only, from 20 plus a fiftieth of the next shield's
/// cost (the Cybran chain, all "T2", steps at 26 / 36 / 44 / 68; UEF T3 at 80).
pub(super) fn shield_step_income(lvl: i64, next_cost: i64) -> i64 {
    if lvl < 3 { i64::MAX } else { 20 + next_cost / SCALE / 50 }
}

/// Ticks a lost scout waits before it is replaced at intel level `lvl`.
pub(super) fn replace_wait(lvl: i64, air: bool) -> u64 {
    match (lvl, air) {
        (..=1, false) => 900,
        (2, false) => 300,
        (_, false) => 150,
        (..=1, true) => 900,
        (2, true) => 600,
        (_, true) => 300,
    }
}

impl Smart {
    /// The land scout type for land factory `fac`: the cheapest `SCOUT` land unit it
    /// produces; content factions without one fall back to their fastest land unit.
    pub(super) fn land_scout_type(&self, v: &View, fac: &Unit) -> Option<String> {
        producible(v.w, v.f, fac, &[])
            .into_iter()
            .filter(|t| {
                t.role == Role::Mobile
                    && t.domain != NavDomain::Air
                    && t.domain != NavDomain::Naval
                    && t.tier <= 1
                    && has_cat(t, "SCOUT")
            })
            .min_by_key(|t| (t.cost_mass, t.id.clone()))
            // A scout type that is also the faction's land line unit (the Seraphim Selen)
            // cannot be told apart from the army: such a faction keeps the rules-42 scouting
            // (drafting line units as scouts bled the Seraphim Fortress, 30 lost by 19:00).
            .filter(|t| !v.f.land_units.contains(&t.id))
            .map(|t| t.id.clone())
    }

    /// Whether this army's land scouting is the Phase 206 one: its faction has a real land
    /// scout of its own (known once a land factory stands). A faction without one (the
    /// hand-made test catalog, Seraphim whose Selen is its line unit) keeps the rules-42
    /// scout: a fast combat unit on a route.
    pub(super) fn real_land_scouts(&self) -> bool {
        self.intel.land_scout != Some(false)
    }

    /// Phase 206: the interest list, what was seen, and radar contacts to identify.
    pub(super) fn intel_update(&mut self, v: &View) {
        let tick = v.tick;
        let lvl = v.p.intel;
        if lvl <= 0 {
            return;
        }
        let w = v.w;
        let cat = w.catalog();
        if self.intel.land_scout.is_none()
            && let Some(fac) = v.factories.iter().find(|f| f.role == Role::Factory)
        {
            self.intel.land_scout = Some(self.land_scout_type(v, fac).is_some());
        }
        if !self.intel.init {
            self.intel.init = true;
            let home = v.start;
            let add = |pois: &mut Vec<Poi>, p: (i64, i64), kind: PoiKind, enemy_side: bool| {
                if pois.len() < POI_MAX && !pois.iter().any(|x| d2(x.pos, p) <= sq(POI_MERGE)) {
                    pois.push(Poi { pos: p, kind, last: 0, added: tick, claim: None, enemy_side });
                }
            };
            let mut pois = Vec::new();
            for &(_, s) in &v.enemy_starts {
                add(&mut pois, s, PoiKind::Start, true);
            }
            let allies: Vec<(i64, i64)> = v.ally_starts.iter().map(|a| a.1).chain([home]).collect();
            let mut mps: Vec<(i64, i64)> =
                w.mass_points().iter().copied().filter(|m| allies.iter().all(|a| d2(*m, *a) > sq(60 * U))).collect();
            // Enemy-side expansions first (they fill the list before our own side's).
            let near_enemy = |m: &(i64, i64)| {
                let de = v.enemy_starts.iter().map(|e| d2(*m, e.1)).min().unwrap_or(i128::MAX);
                let da = allies.iter().map(|a| d2(*m, *a)).min().unwrap_or(i128::MAX);
                de < da
            };
            mps.sort_by_key(|m| (!near_enemy(m), d2(*m, v.focus.map_or(home, |f| f.1)), *m));
            for m in mps {
                let e = near_enemy(&m);
                add(&mut pois, m, PoiKind::Expansion, e);
            }
            self.intel.pois = pois;
        }
        // Sightings: threat classes (fog-honest: `contacts` are units in sight).
        for c in &v.contacts {
            let Some(t) = w.unit(c.id).and_then(|u| cat.get(&u.type_id)) else { continue };
            let bits = threat_bits(t);
            for k in 0..7 {
                if bits & (1 << k) == 0 {
                    continue;
                }
                if self.intel.first[k] == 0 {
                    self.intel.first[k] = tick;
                    let (x, y) = (c.pos.0 / U, c.pos.1 / U);
                    self.intel.note(tick, format!("first {} seen ({}) at ({x}, {y})", SEEN_NAMES[k], t.id));
                }
                self.intel.last[k] = tick;
                self.intel.at[k] = c.pos;
            }
        }
        // Scouts lost since the last think (and where), scouts new since then.
        let land: Vec<(UnitId, (i64, i64))> = v.scouts.iter().map(|u| (u.id, pos(u))).collect();
        let air: Vec<(UnitId, (i64, i64))> =
            if v.p.air_war > 0 { self.air_scouts(v).iter().map(|u| (u.id, pos(u))).collect() } else { Vec::new() };
        for (old, now, is_air) in [(&self.intel.land_ids, &land, false), (&self.intel.air_ids, &air, true)] {
            for (id, p) in old {
                if !now.iter().any(|x| x.0 == *id) && !v.w.unit(*id).is_some_and(|u| u.alive && u.army == self.army) {
                    self.intel.deaths.push((*p, tick, is_air));
                    self.intel.scouts_lost += 1;
                    if is_air {
                        self.intel.air_lost = tick;
                    } else {
                        self.intel.land_lost = tick;
                    }
                }
            }
            for (id, _) in now {
                if !old.iter().any(|x| x.0 == *id) {
                    if is_air { self.intel.built_air.push(tick) } else { self.intel.built_land.push(tick) }
                }
            }
        }
        self.intel.land_ids = land;
        self.intel.air_ids = air;
        self.intel.deaths.retain(|d| tick < d.1 + DEATH_MEMORY);
        self.intel.built_land.retain(|t| tick < *t + BUDGET_WINDOW);
        self.intel.built_air.retain(|t| tick < *t + BUDGET_WINDOW);
        let tm = self.threat.as_ref().expect("threat map");
        if self.intel.cell_seen.len() != tm.len() {
            self.intel.cell_seen = vec![0; tm.len()];
        }
        for (seen, vis) in self.intel.cell_seen.iter_mut().zip(&tm.vis) {
            if *vis == VIS_SIGHT {
                *seen = tick;
            }
        }
        // Places in sight now are fresh; claims of dead scouts lapse.
        let alive = |id: UnitId| w.unit(id).is_some_and(|u| u.alive && u.army == self.army);
        let mut visits = 0;
        for poi in &mut self.intel.pois {
            if tm.visibility(poi.pos) == VIS_SIGHT {
                if poi.claim.is_some() {
                    visits += 1;
                }
                poi.last = tick;
                poi.claim = None;
            } else if poi.claim.is_some_and(|id| !alive(id)) {
                poi.claim = None;
            }
        }
        self.intel.visits += visits;
        // Identified blips are done; structures seen become high-priority places.
        self.intel.pois.retain(|p| p.kind != PoiKind::Blip || p.last == 0);
        let mut new: Vec<(i64, i64, PoiKind)> = Vec::new();
        for c in v.contacts.iter().filter(|c| c.structure && c.role != Role::Wall) {
            new.push((c.pos.0, c.pos.1, PoiKind::Structure));
        }
        for &b in &self.intel.blips {
            // A contact in a cell seen recently is probably known; only stale ones are must-see.
            let fresh = self.intel.pois.iter().any(|p| d2(p.pos, b) <= sq(POI_MERGE) && tick < p.last + BLIP_STALE);
            if !fresh && d2(b, v.start) > sq(DEFEND_RADIUS) {
                new.push((b.0, b.1, PoiKind::Blip));
            }
        }
        for (x, y, kind) in new {
            let p = (x, y);
            if let Some(q) = self.intel.pois.iter_mut().find(|q| d2(q.pos, p) <= sq(POI_MERGE)) {
                // A structure seen at a mass point / blip promotes the place.
                if kind == PoiKind::Structure && q.kind > PoiKind::Structure && q.kind != PoiKind::Blip {
                    q.kind = PoiKind::Structure;
                }
                continue;
            }
            if self.intel.pois.len() >= POI_MAX {
                // Blips replace the oldest blip; structures the oldest expansion.
                let victim = self
                    .intel
                    .pois
                    .iter()
                    .enumerate()
                    .filter(|(_, q)| q.kind == if kind == PoiKind::Blip { PoiKind::Blip } else { PoiKind::Expansion })
                    .min_by_key(|(i, q)| (q.added, *i))
                    .map(|(i, _)| i);
                let Some(i) = victim else { continue };
                self.intel.pois.remove(i);
            }
            let enemy_side = v.enemy_starts.iter().map(|e| d2(p, e.1)).min().unwrap_or(i128::MAX) < d2(p, v.start);
            self.intel.pois.push(Poi { pos: p, kind, last: 0, added: tick, claim: None, enemy_side });
        }
        self.intel.blips.clear();
    }

    /// The place a scout at `from` goes next: the most overdue one, by priority and
    /// distance, that no other scout is on its way to.
    fn pick_poi(&self, v: &View, id: UnitId, from: (i64, i64), air: bool) -> Option<usize> {
        let tick = v.tick;
        let tm = self.tm();
        let mut best: Option<(i64, usize)> = None;
        for (i, p) in self.intel.pois.iter().enumerate() {
            if p.claim.is_some_and(|c| c != id) {
                continue;
            }
            if p.last > 0 && tick < p.last + RESEEN {
                continue;
            }
            let stale = if p.last == 0 { tick as i64 + 3_000 } else { (tick - p.last) as i64 };
            if stale < 6_000 && self.intel.deaths.iter().any(|d| d.2 == air && d2(d.0, p.pos) <= sq(30 * U)) {
                continue;
            }
            if air {
                // Flak remembered there: only when overdue (an enemy start: 3 / 2 min at the
                // two upper levels, else 6 min).
                let overdue = match (p.kind, v.p.intel) {
                    (PoiKind::Start, 3..) => 1_200,
                    (PoiKind::Start, 2) => 1_800,
                    _ => 3_600,
                };
                if tm.sum(&tm.anti_air, p.pos, 24 * U) > 150 && stale < overdue {
                    continue;
                }
            } else {
                if !self.land.as_ref().is_none_or(|r| r.near(p.pos, 2)) {
                    continue;
                }
                // Defences remembered there: a land scout would only die at them.
                if p.last > 0 && tm.sum(&tm.defense, p.pos, 20 * U) > 40 {
                    continue;
                }
            }
            let w = p.kind.weight() + i64::from(p.enemy_side && p.kind == PoiKind::Expansion);
            let per_m = if air { 3 } else { 10 };
            let score = stale * w - dist(from, p.pos) / U * per_m;
            if best.is_none_or(|(bs, _)| score > bs) {
                best = Some((score, i));
            }
        }
        best.map(|b| b.1)
    }

    /// An idle scout with nothing due on the interest list explores: the map cell it has
    /// least recently had in sight (never-seen first), reachable for a land scout, without
    /// remembered defences (land) or flak (air) and not already in another scout's path,
    /// less the way there.
    fn pick_explore(&self, v: &View, from: (i64, i64), air: bool) -> Option<(i64, i64)> {
        let tm = self.tm();
        let tick = v.tick;
        let busy: Vec<(i64, i64)> = v
            .scouts
            .iter()
            .chain(self.air_scouts(v).iter())
            .filter_map(|u| match u.orders.front() {
                Some(UnitOrder::Move { x, y }) => Some((*x, *y)),
                _ => None,
            })
            .collect();
        let per_m = if air { 3 } else { 10 };
        let mut best: Option<(i64, (i64, i64))> = None;
        for (idx, &seen) in self.intel.cell_seen.iter().enumerate() {
            let stale = if seen == 0 { tick as i64 + 3_000 } else { (tick - seen) as i64 };
            if stale < RESEEN as i64 {
                continue;
            }
            let c = tm.center(idx);
            if air {
                if tm.anti_air[idx] > 150 {
                    continue;
                }
            } else if tm.defense[idx] > 40 || !self.land.as_ref().is_none_or(|r| r.near(c, 2)) {
                continue;
            }
            if busy.iter().any(|b| d2(*b, c) <= sq(2 * POI_MERGE)) {
                continue;
            }
            let score = stale - dist(from, c) / U * per_m;
            if best.is_none_or(|(bs, _)| score > bs) {
                best = Some((score, c));
            }
        }
        best.map(|b| clamp_map(v.w, b.1))
    }

    /// Sends scout `s` to its next place when it arrived, idles or has none.
    fn steer_scout(&mut self, v: &View, s: &Unit, air: bool, out: &mut Out) {
        let tick = v.tick;
        if !out.room() || self.recent(s.id, tick, 20) {
            return;
        }
        let current = self.intel.pois.iter().position(|p| p.claim == Some(s.id));
        let arrived = current.is_some_and(|i| d2(pos(s), self.intel.pois[i].pos) <= sq(ARRIVE));
        if current.is_some() && !arrived && !s.orders.is_empty() {
            return;
        }
        if let Some(i) = current {
            self.intel.pois[i].claim = None;
            if arrived {
                self.intel.pois[i].last = tick;
            }
        }
        let Some(i) = self.pick_poi(v, s.id, pos(s), air) else {
            if s.orders.is_empty() {
                match self.pick_explore(v, pos(s), air) {
                    Some(p) => self.push_group(out, vec![s.id], p, 1, tick),
                    None if d2(pos(s), v.start) > sq(30 * U) => self.push_group(out, vec![s.id], v.gather, 1, tick),
                    None => {}
                }
            }
            return;
        };
        self.intel.pois[i].claim = Some(s.id);
        let p = self.intel.pois[i].pos;
        self.push_group(out, vec![s.id], p, 1, tick);
    }

    /// Phase 206: land scouts work the interest list.
    pub(super) fn plan_intel_scouts(&mut self, v: &View, out: &mut Out) {
        let mut scouts: Vec<&Unit> = v.scouts.iter().copied().filter(|s| s.carried_by.is_none()).collect();
        scouts.sort_by_key(|s| s.id);
        // A picket at the enemy base (tried: the oldest scout waiting on the approach at
        // three quarters of its vision) cost the Fortress on small maps — the picket died
        // and was replaced over and over — so every land scout works the interest list.
        for s in scouts {
            if self.intel.spotter == Some(s.id) {
                continue;
            }
            self.steer_scout(v, s, false, out);
        }
    }

    /// SEB-143: the eyes of a push. Weapons fire only at what their army sees or has on
    /// radar, so units that shoot farther than they see (artillery: FA's T1 pieces shoot 30 m
    /// and see 18 m) are blind at their own range. While such units are in the push `front`
    /// heading for `t`, the land scout that sees or senses farthest rides with the unit
    /// nearest the target, and is put back on the interest list when no longer needed.
    pub(super) fn plan_spotter(&mut self, v: &View, front: &[&Unit], t: (i64, i64), out: &mut Out) {
        let reach_of = |u: &Unit| u.vision_radius.max(u.radar_radius);
        let range_of = |u: &Unit| u.weapons.iter().map(|w| isqrt(w.range_sq) as i64).max().unwrap_or(0);
        let outrange = front.iter().filter(|u| range_of(u) > u.vision_radius).map(|u| range_of(u)).max();
        self.intel.spotter_wanted = outrange.is_some() && v.p.intel > 0 && self.real_land_scouts();
        self.intel.blind_push = outrange.map(|r| (t, r));
        let Some(range) = outrange.filter(|_| self.intel.spotter_wanted) else {
            self.release_spotter();
            return;
        };
        let Some(lead) = front.iter().min_by_key(|u| (d2(pos(u), t), u.id)) else { return };
        let spot = pos(lead);
        let free = |u: &&&Unit| u.carried_by.is_none() && reach_of(u) > 0;
        let current = self.intel.spotter.and_then(|id| v.scouts.iter().find(|u| u.id == id && free(u)).copied());
        let Some(s) = current.or_else(|| {
            v.scouts
                .iter()
                .filter(free)
                .max_by_key(|u| (reach_of(u), std::cmp::Reverse(d2(pos(u), spot)), std::cmp::Reverse(u.id)))
                .copied()
        }) else {
            return;
        };
        self.intel.blind_push = None;
        if self.intel.spotter != Some(s.id) {
            self.release_spotter();
            self.intel.spotter = Some(s.id);
        }
        // Close enough while the units at the lead still have their whole reach covered.
        let tol = (reach_of(s) - range).max(U);
        if self.needs(s, spot, tol, v.tick, v.p.reorder) {
            self.push_group(out, vec![s.id], spot, 1, v.tick);
        }
    }

    /// SEB-143: a radar for a blind push ([`Intel::blind_push`]): sited on the way from the
    /// target home, as far from the target as covering it allows less the push's longest
    /// weapon range (so the radar stands no nearer the enemy than the guns it serves), while
    /// radars are wanted at all and no own radar covers the target or is being placed.
    pub(super) fn forward_radar_job(&self, v: &mut View, b: &Unit) -> Option<Work> {
        let (t, range) = self.intel.blind_push?;
        let (w, f) = (v.w, v.f);
        if v.want.radar == 0 || v.planned[Role::Radar.code() as usize] > 0 || !builder_may_build(w, f, b, &f.radar) {
            return None;
        }
        let reach = w.catalog().get(&f.radar).map(|r| r.radar_radius)?;
        let covered = w.units().any(|u| {
            u.alive && w.are_allies(self.army, u.army) && u.radar_radius > 0 && d2(pos(u), t) <= sq(u.radar_radius)
        });
        if covered || reach <= range {
            return None;
        }
        let back = (reach - range).max(range);
        let d = dist(t, v.start).max(1);
        if d <= back {
            return None;
        }
        let anchor = (t.0 + (v.start.0 - t.0) * back / d, t.1 + (v.start.1 - t.1) * back / d);
        let ty = f.radar.clone();
        let site = self.find_site(v, &ty, clamp_map(w, anchor), 10).filter(|s| d2(*s, t) <= sq(reach))?;
        Some(Work::Build(vec![(ty, site)]))
    }

    /// The spotter goes back to scouting.
    pub(super) fn release_spotter(&mut self) {
        if let Some(id) = self.intel.spotter.take() {
            for p in self.intel.pois.iter_mut().filter(|p| p.claim == Some(id)) {
                p.claim = None;
            }
        }
    }

    /// Phase 206: air scouts work the interest list (they skip remembered flak).
    pub(super) fn plan_intel_air_scouts(&mut self, v: &View, scouts: &[&Unit], out: &mut Out) {
        for s in scouts {
            self.steer_scout(v, s, true, out);
        }
    }

    /// Phase 206: a land scout to produce at land factory `fac`, if one is due.
    pub(super) fn land_scout_due(&self, v: &View, fac: &Unit) -> Option<String> {
        let lvl = v.p.intel;
        if lvl <= 0 || fac.role != Role::Factory {
            return None;
        }
        let extra = usize::from(self.intel.spotter_wanted);
        let want = land_scouts_for(v) + extra;
        if v.scouts.len() >= want || self.intel.built_land.len() >= scout_budget(lvl, false) + extra {
            return None;
        }
        if self.intel.land_lost > 0 && v.tick < self.intel.land_lost + replace_wait(lvl, false) {
            return None;
        }
        let ty = self.land_scout_type(v, fac)?;
        let queued = v
            .factories
            .iter()
            .any(|f| f.build.as_ref().is_some_and(|b| b.unit_type == ty) || f.production.iter().any(|t| *t == ty));
        if queued {
            return None;
        }
        Some(ty)
    }

    /// Phase 206: generic answers to what was seen, for the levels without a fortress
    /// layer (a Fortress plans its own in its rings): anti-air while aircraft were seen
    /// within the last 5 minutes, tactical missile defence once a launcher was seen.
    pub(super) fn intel_wants(&self, v: &mut View) {
        let lvl = v.p.intel;
        if lvl <= 0 {
            return;
        }
        let (w, f) = (v.w, v.f);
        let inc = v.inc_m_s();
        let tick = v.tick;
        // Phase 250: with the need model the anti-air arm decides (it follows the air seen).
        if !self.needs.on
            && self.intel.seen(SEEN_AIR)
            && self.intel.since(SEEN_AIR, tick) < 3_000
            && has(w, &f.anti_air)
            && inc >= 3
        {
            v.want.aa = v.want.aa.max(1 + u32::from(lvl >= 2 && inc >= 20));
        }
        if self.intel.seen(SEEN_TML) && has(w, &f.tac_defense) && inc >= 10 {
            v.want.tmd = 1 + u32::from(lvl >= 2 && inc >= 40);
        }
        // Radar from the start of the mid game; a second one on a wider front.
        if has(w, &f.radar) && inc >= if lvl >= 2 { 4 } else { 6 } {
            v.want.radar = v.want.radar.max(1);
        }
    }

    /// Phase 206: upgrades intel structures (radar → T2 → omni) and, from level 2, shields
    /// (the Cybran shield chain) when the income carries them; one at a time.
    pub(super) fn plan_intel_upgrades(&mut self, v: &View, out: &mut Out) {
        let lvl = v.p.intel;
        if lvl <= 0 || !out.room() || v.mass_stall() || v.energy_emergency() {
            return;
        }
        let inc = v.inc_m_s();
        let cat = v.w.catalog();
        let busy = v.w.units().any(|u| {
            u.army == self.army
                && u.alive
                && matches!(u.role, Role::Radar | Role::Shield)
                && matches!(u.orders.front(), Some(UnitOrder::Upgrade(_)))
        });
        if busy {
            return;
        }
        let mut best: Option<((u8, UnitId), String)> = None;
        for u in v.w.units().filter(|u| u.army == self.army && u.alive && matches!(u.role, Role::Radar | Role::Shield))
        {
            if !is_idle(u) || u.carried_by.is_some() || self.recent(u.id, v.tick, 300) {
                continue;
            }
            let Some(t) = cat.get(&u.type_id) else { continue };
            if has_cat(t, "SONAR") || t.speed_per_tick > 0 {
                continue;
            }
            let Some(next) = upgrade_target(v.w, u) else { continue };
            let Some(nt) = cat.get(&next) else { continue };
            let need = if u.role == Role::Radar {
                radar_step_income(lvl, u.tier)
            } else {
                shield_step_income(lvl, nt.cost_mass)
            };
            if inc < need {
                continue;
            }
            // The upgraded structure's upkeep must stay a small part of the energy income (a
            // fifth; a third for the Fortress).
            let upkeep = nt.ext.maint_energy_per_tick + nt.shield_energy_upkeep;
            if upkeep * if lvl >= 3 { 3 } else { 5 } > v.inc_e {
                continue;
            }
            let key = (u.tier, u.id);
            if best.as_ref().is_none_or(|(bk, _)| key < *bk) {
                best = Some((key, next));
            }
        }
        if let Some(((_, id), next)) = best
            && out.push(Command::Upgrade { unit: id, target_type: next.clone() })
        {
            self.mark(&[id], v.tick);
            self.intel
                .note(v.tick, format!("upgrading {} to {next}", v.w.unit(id).map_or("?", |u| u.type_id.as_str())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Higher levels scout more and replace sooner; level 0 is the rules-42 AI.
    #[test]
    fn scouting_scales_with_the_level() {
        assert_eq!(land_scouts_wanted(0, 1), 0);
        assert_eq!((land_scouts_wanted(1, 1), land_scouts_wanted(2, 1), land_scouts_wanted(3, 1)), (1, 2, 3));
        assert_eq!(land_scouts_wanted(3, 3), 3, "capped");
        for air in [false, true] {
            assert!(scout_budget(1, air) <= scout_budget(2, air) && scout_budget(2, air) <= scout_budget(3, air));
            assert!(replace_wait(1, air) >= replace_wait(2, air) && replace_wait(2, air) >= replace_wait(3, air));
        }
        assert!(air_scouts_wanted(3, true) > air_scouts_wanted(3, false));
    }

    /// Radar upgrades come sooner the higher the level (no omni for normal); shield upgrades
    /// are the Fortress's, one step at a time by the next shield's cost.
    #[test]
    fn upgrade_gates_by_level() {
        assert_eq!(radar_step_income(0, 1), i64::MAX);
        assert!(radar_step_income(3, 1) < radar_step_income(2, 1) && radar_step_income(2, 1) < radar_step_income(1, 1));
        assert_eq!(radar_step_income(1, 2), i64::MAX, "normal never goes to omni");
        assert!(radar_step_income(3, 2) < radar_step_income(2, 2));
        assert_eq!(shield_step_income(2, 300 * SCALE), i64::MAX);
        // The FA Cybran chain URB4202 -> 4204 -> 4205 -> 4206 -> 4207 (300 / 800 / 1200 /
        // 2400 mass); UEF T2 -> T3 (3000).
        let steps: Vec<i64> = [300, 800, 1200, 2400, 3000].iter().map(|m| shield_step_income(3, m * SCALE)).collect();
        assert_eq!(steps, vec![26, 36, 44, 68, 80]);
    }
}
