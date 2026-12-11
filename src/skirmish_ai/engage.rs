//! Phase 136: unit-level engagement decisions — when a combat group takes a fight, which
//! target it shoots, when a unit or the whole group falls back, and how far it chases.
//!
//! [`EngageParams`] are data: the Nemesis micro policy table (`data/ai/micro.txt`, trained
//! offline by `farust nemesis micro train`) holds one set per micro-habit class of the
//! human, and the Smart AI uses them only when a learned policy is attached
//! ([`super::ScriptedAi::with_micro`]). Without one every AI keeps its old behaviour
//! bit-for-bit: [`EngageParams::BASE`] restates what the hard profile's `plan_army` does
//! (hurt units out at 25 % HP, group retreat at 180 % enemy power, commander focus fire,
//! attack-move chasing as far as the sim's acquisition reaches).
//!
//! [`MicroLayer`] is the per-unit part: it runs on the units of a push that are in contact
//! and issues per-unit orders. [`GroupBrain`] is a small replica of `plan_army`'s attack /
//! retreat phases for the headless micro arena (`src/nemesis/micro_arena.rs`), so the arena
//! measures the same layer the AI uses in a match. Everything is integer maths over units
//! visited in id order; enemy information is fog-honest (only enemies inside the sight
//! radius of one of our units are used).

use std::collections::{BTreeMap, BTreeSet};

use crate::ai_threat;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, Command, Role, Skirmish, Unit, UnitId, UnitOrder, isqrt};

const U: i64 = SCALE;

/// Leash value meaning "chase as far as attack-move does" (no leash).
pub const LEASH_OFF: i64 = 999;

/// Engagement knobs (integers; distances in metres, shares in permille).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EngageParams {
    /// A unit below this HP share (permille) leaves the fight for home.
    pub retreat_hp: i64,
    /// The group falls back when local enemy power × 100 exceeds own × this (0 = never).
    pub retreat_ratio: i64,
    /// How far (m) a unit follows an enemy that is moving away beyond its own weapon range
    /// before it stops chasing and holds. [`LEASH_OFF`] = attack-move chasing.
    pub leash: i64,
    /// Target priority inside weapon reach: 0 = the sim's nearest-target pick,
    /// 1 = the weakest enemy (lowest HP), 2 = the most damaging per HP (dps / hp),
    /// 3 = the enemy that is standing still (moving units dodge slow shells).
    pub focus: u8,
    /// Focus fire on an enemy commander within 60 m (the hard profile's micro).
    pub focus_acu: bool,
    /// Keep this many metres outside an enemy commander's weapon range (0 = ignore it).
    pub acu_keep: i64,
    /// Give ground: a unit whose nearest enemy is closing in inside its weapon range + 4 m
    /// steps this many metres back (it keeps firing; the enemy walks into the shells).
    /// 0 = off.
    pub backstep: i64,
}

impl EngageParams {
    /// What the hard profile's `plan_army` does (`hurt_pct 25`, `retreat_ratio 180`, `micro 1`).
    pub const BASE: EngageParams = EngageParams {
        retreat_hp: 250,
        retreat_ratio: 180,
        leash: LEASH_OFF,
        focus: 0,
        focus_acu: true,
        acu_keep: 0,
        backstep: 0,
    };

    /// Whether these parameters change anything relative to [`Self::BASE`]'s per-unit layer.
    pub fn needs_layer(&self) -> bool {
        self.leash != LEASH_OFF || self.focus != 0 || self.acu_keep != 0 || self.backstep != 0
    }

    /// `key=value` text (the policy table's format).
    pub fn to_text(&self) -> String {
        format!(
            "retreat_hp={} retreat_ratio={} leash={} focus={} focus_acu={} acu_keep={} backstep={}",
            self.retreat_hp,
            self.retreat_ratio,
            self.leash,
            self.focus,
            u8::from(self.focus_acu),
            self.acu_keep,
            self.backstep
        )
    }

    /// Parses `key=value` pairs over [`Self::BASE`]; unknown keys are an error.
    pub fn parse_kv<'a>(pairs: impl Iterator<Item = &'a str>) -> Result<Self, String> {
        let mut p = Self::BASE;
        for kv in pairs {
            let (k, v) = kv.split_once('=').ok_or_else(|| format!("expected key=value, got '{kv}'"))?;
            let n: i64 = v.parse().map_err(|_| format!("bad number in '{kv}'"))?;
            match k {
                "retreat_hp" => p.retreat_hp = n.clamp(0, 1000),
                "retreat_ratio" => p.retreat_ratio = n.clamp(0, 10_000),
                "leash" => p.leash = n.clamp(0, LEASH_OFF),
                "focus" => p.focus = n.clamp(0, 3) as u8,
                "focus_acu" => p.focus_acu = n != 0,
                "acu_keep" => p.acu_keep = n.clamp(0, 200),
                "backstep" => p.backstep = n.clamp(0, 30),
                _ => return Err(format!("unknown engagement key '{k}'")),
            }
        }
        Ok(p)
    }
}

impl Default for EngageParams {
    fn default() -> Self {
        Self::BASE
    }
}

fn pos(u: &Unit) -> (i64, i64) {
    (u.pos.x, u.pos.y)
}

fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dy) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dy * dy
}

fn sq(r: i64) -> i128 {
    (r as i128) * (r as i128)
}

fn dist(a: (i64, i64), b: (i64, i64)) -> i64 {
    isqrt(d2(a, b))
}

/// `len` milli-units from `a` toward `b` (a itself when they coincide).
fn toward(a: (i64, i64), b: (i64, i64), len: i64) -> (i64, i64) {
    let d = dist(a, b);
    if d == 0 {
        return a;
    }
    (a.0 + (b.0 - a.0) * len / d, a.1 + (b.1 - a.1) * len / d)
}

fn clamp_map(w: &Skirmish, p: (i64, i64)) -> (i64, i64) {
    let (sx, sy) = w.size();
    (p.0.clamp(2 * U, sx - 2 * U), p.1.clamp(2 * U, sy - 2 * U))
}

/// One visible enemy as the layer sees it.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    pub id: UnitId,
    pub pos: (i64, i64),
    pub vel: (i64, i64),
    pub hp: i64,
    pub max_hp: i64,
    pub range: i64,
    pub commander: bool,
    pub structure: bool,
    pub power: i64,
    /// Damage per second against surface units (integer).
    pub dps: i64,
}

/// Enemy surface units inside the sight radius of one of `army`'s units, id order.
pub fn visible_enemies(w: &Skirmish, army: ArmyId) -> Vec<Seen> {
    let eyes: Vec<((i64, i64), i64)> = w
        .units()
        .filter(|u| u.alive && u.army == army && u.carried_by.is_none())
        .map(|u| (pos(u), u.vision_radius))
        .collect();
    let mut out = Vec::new();
    for u in w.units() {
        if !u.alive || u.carried_by.is_some() || !w.are_enemies(army, u.army) || u.altitude > 4 * U {
            continue;
        }
        let p = pos(u);
        if !eyes.iter().any(|(e, r)| d2(*e, p) <= sq(*r)) {
            continue;
        }
        let power = ai_threat::unit_power(u).surface as i64;
        let dps: i64 = u
            .weapons
            .iter()
            .filter(|wp| wp.anti_surface)
            .map(|wp| wp.damage * wp.burst.shots() * 10 / i64::from(wp.reset.max(1)) / SCALE)
            .sum();
        out.push(Seen {
            id: u.id,
            pos: p,
            vel: u.vel,
            hp: u.hp,
            max_hp: u.max_hp.max(1),
            range: u.max_range,
            commander: u.role == Role::Commander,
            structure: u.role.is_structure(),
            power,
            dps,
        });
    }
    out.sort_by_key(|s| s.id);
    out
}

/// Whether `e` is moving away from `from` (positive radial speed).
fn moving_away(e: &Seen, from: (i64, i64)) -> bool {
    let (rx, ry) = ((e.pos.0 - from.0) as i128, (e.pos.1 - from.1) as i128);
    let dot = rx * e.vel.0 as i128 + ry * e.vel.1 as i128;
    // Ignore jitter: the radial speed must be at least a fifth of a m/s.
    let r = isqrt(rx * rx + ry * ry).max(1) as i128;
    dot * 50 > r * U as i128
}

/// Whether `e` is closing in on `to` (negative radial speed).
fn closing(e: &Seen, to: (i64, i64)) -> bool {
    let (rx, ry) = ((to.0 - e.pos.0) as i128, (to.1 - e.pos.1) as i128);
    let dot = rx * e.vel.0 as i128 + ry * e.vel.1 as i128;
    let r = isqrt(rx * rx + ry * ry).max(1) as i128;
    dot * 50 > r * U as i128
}

fn still(e: &Seen) -> bool {
    e.vel.0.abs() + e.vel.1.abs() <= U / 50
}

/// The per-unit engagement layer of a push (see the module docs).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MicroLayer {
    /// Units this layer told to hold (stop chasing) and where, until the tick.
    held: BTreeMap<UnitId, ((i64, i64), u64)>,
    /// Target each unit was last told to focus.
    focus: BTreeMap<UnitId, UnitId>,
    pub stats: LayerStats,
}

/// Decision counters (debug output and tests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayerStats {
    pub holds: u32,
    pub focus_orders: u32,
    pub acu_evades: u32,
    pub backsteps: u32,
}

impl MicroLayer {
    /// Per-unit orders for `ids` (our units that belong to the push). Returns the commands
    /// and the units they touched (the caller leaves those alone this think).
    pub fn orders(
        &mut self,
        w: &Skirmish,
        army: ArmyId,
        ids: &[UnitId],
        enemies: &[Seen],
        p: &EngageParams,
        tick: u64,
    ) -> (Vec<Command>, BTreeSet<UnitId>) {
        let mut cmds = Vec::new();
        let mut touched = BTreeSet::new();
        self.held.retain(|id, (_, until)| *until > tick && w.unit(*id).is_some_and(|u| u.alive));
        self.focus.retain(|id, t| w.unit(*id).is_some_and(|u| u.alive) && w.unit(*t).is_some_and(|u| u.alive));
        if enemies.is_empty() {
            self.focus.clear();
            return (cmds, touched);
        }
        let mut units: Vec<&Unit> = ids
            .iter()
            .filter_map(|id| w.unit(*id))
            .filter(|u| u.alive && u.army == army && !u.weapons.is_empty())
            .collect();
        units.sort_by_key(|u| u.id);

        // 1) Respect an aggressive enemy commander: step out of its reach.
        if p.acu_keep > 0 {
            let mut evade: Vec<(UnitId, (i64, i64))> = Vec::new();
            for u in &units {
                if u.role == Role::Commander {
                    continue;
                }
                if let Some(acu) = enemies
                    .iter()
                    .filter(|e| e.commander && d2(e.pos, pos(u)) <= sq(e.range + p.acu_keep * U))
                    .min_by_key(|e| (d2(e.pos, pos(u)), e.id))
                {
                    let d = dist(pos(u), acu.pos).max(1);
                    let away = (
                        pos(u).0 + (pos(u).0 - acu.pos.0) * 10 * U / d,
                        pos(u).1 + (pos(u).1 - acu.pos.1) * 10 * U / d,
                    );
                    evade.push((u.id, clamp_map(w, away)));
                }
            }
            for (id, dest) in evade {
                cmds.push(Command::Move { units: vec![id], x: dest.0, y: dest.1, queue: false });
                touched.insert(id);
                self.stats.acu_evades += 1;
            }
        }

        // 2) Give ground to an enemy creeping into reach.
        if p.backstep > 0 {
            for u in &units {
                if touched.contains(&u.id) || u.role == Role::Commander {
                    continue;
                }
                let Some(near) = enemies.iter().filter(|e| !e.structure).min_by_key(|e| (d2(e.pos, pos(u)), e.id))
                else {
                    continue;
                };
                if closing(near, pos(u)) && d2(near.pos, pos(u)) <= sq(u.max_range + 4 * U) {
                    let dest = away_from(w, pos(u), near.pos, p.backstep);
                    cmds.push(Command::Move { units: vec![u.id], x: dest.0, y: dest.1, queue: false });
                    touched.insert(u.id);
                    self.stats.backsteps += 1;
                }
            }
        }

        // 3) Chase discipline: a unit whose nearest enemy is out of reach and moving away
        // stops chasing once it is `leash` metres past its weapon range.
        if p.leash != LEASH_OFF {
            for u in &units {
                if touched.contains(&u.id) {
                    continue;
                }
                let Some(near) = enemies.iter().min_by_key(|e| (d2(e.pos, pos(u)), e.id)) else { continue };
                let d = dist(pos(u), near.pos);
                let chasing =
                    matches!(u.orders.front(), Some(UnitOrder::AttackMove { .. }) | Some(UnitOrder::Attack(_)));
                if let Some((hold, _)) = self.held.get(&u.id) {
                    // Held units stay put while the enemy keeps backing off; they rejoin
                    // the push when the enemy comes back into reach or the hold expires.
                    if d > u.max_range && u.orders.is_empty() {
                        touched.insert(u.id);
                        continue;
                    }
                    if d > u.max_range && d2(pos(u), *hold) <= sq(3 * U) {
                        touched.insert(u.id);
                        continue;
                    }
                }
                if chasing && d > u.max_range + p.leash * U && moving_away(near, pos(u)) {
                    cmds.push(Command::Stop { units: vec![u.id] });
                    touched.insert(u.id);
                    self.held.insert(u.id, (pos(u), tick + 60));
                    self.stats.holds += 1;
                }
            }
        }

        // 4) Target priority inside weapon reach (commander focus fire stays with the
        // caller: `plan_army`'s own rule, gated by `focus_acu`).
        let mut by_target: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
        for u in &units {
            if touched.contains(&u.id) {
                continue;
            }
            let reach = |e: &Seen| d2(e.pos, pos(u)) <= sq(u.max_range + 2 * U);
            let cands = enemies.iter().filter(|e| reach(e));
            let pick = match p.focus {
                1 => cands.min_by_key(|e| (e.hp, e.id)).map(|e| e.id),
                2 => {
                    cands.max_by_key(|e| (e.dps * 1000 / (e.hp / SCALE).max(1), std::cmp::Reverse(e.id))).map(|e| e.id)
                }
                3 => {
                    let v: Vec<&Seen> = cands.collect();
                    v.iter()
                        .filter(|e| still(e))
                        .min_by_key(|e| (d2(e.pos, pos(u)), e.id))
                        .or_else(|| v.iter().min_by_key(|e| (d2(e.pos, pos(u)), e.id)))
                        .map(|e| e.id)
                }
                _ => None,
            };
            if let Some(t) = pick {
                let already = matches!(u.orders.front(), Some(UnitOrder::Attack(x)) if *x == t);
                if !already {
                    by_target.entry(t).or_default().push(u.id);
                }
                touched.insert(u.id);
                self.focus.insert(u.id, t);
            }
        }
        for (t, us) in by_target {
            self.stats.focus_orders += 1;
            cmds.push(Command::Attack { units: us, target: t, queue: false });
        }
        (cmds, touched)
    }
}

/// Attack / retreat phase of [`GroupBrain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GPhase {
    Attack,
    Retreat,
}

/// A small replica of the Smart AI's `plan_army` attack / retreat rules for one group
/// (the micro arena's Nemesis side), with the [`MicroLayer`] on top. `think` and
/// `reorder` are the hard profile's 10 / 20 ticks.
#[derive(Debug, Clone)]
pub struct GroupBrain {
    pub army: ArmyId,
    pub params: EngageParams,
    pub layer: MicroLayer,
    phase: GPhase,
    phase_tick: u64,
    attack_power: i64,
    recent: BTreeMap<UnitId, u64>,
    /// Units pulled out hurt (they stay home, like the AI's guards).
    pulled: BTreeSet<UnitId>,
    pub think: u64,
    pub reorder: u64,
}

impl GroupBrain {
    pub fn new(army: ArmyId, params: EngageParams) -> Self {
        Self {
            army,
            params,
            layer: MicroLayer::default(),
            phase: GPhase::Attack,
            phase_tick: 0,
            attack_power: 0,
            recent: BTreeMap::new(),
            pulled: BTreeSet::new(),
            think: 10,
            reorder: 20,
        }
    }

    fn recent(&self, id: UnitId, tick: u64) -> bool {
        self.recent.get(&id).is_some_and(|t| tick < t + self.reorder)
    }

    fn mark(&mut self, ids: &[UnitId], tick: u64) {
        for id in ids {
            self.recent.insert(*id, tick);
        }
    }

    /// Orders for this tick: push toward `objective`, fall back to `home`.
    pub fn decide(&mut self, w: &Skirmish, objective: (i64, i64), home: (i64, i64)) -> Vec<Command> {
        let tick = w.tick();
        if !(tick + self.army as u64 * 3).is_multiple_of(self.think) {
            return Vec::new();
        }
        let p = self.params;
        let mut out = Vec::new();
        let army: Vec<&Unit> = w
            .units()
            .filter(|u| u.alive && u.army == self.army && !u.weapons.is_empty() && u.role != Role::Commander)
            .filter(|u| !self.pulled.contains(&u.id))
            .collect();
        if army.is_empty() {
            return out;
        }
        let power: i64 = army.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        if self.attack_power == 0 {
            self.attack_power = power.max(1);
        }
        let enemies = visible_enemies(w, self.army);

        // Hurt units leave the fight (plan_army: `hurt_pct`, they guard home afterwards).
        let hurt: Vec<UnitId> = army
            .iter()
            .filter(|u| u.hp * 1000 < u.max_hp * p.retreat_hp && !self.recent(u.id, tick))
            .map(|u| u.id)
            .collect();
        if !hurt.is_empty() {
            out.push(Command::Move { units: hurt.clone(), x: home.0, y: home.1, queue: false });
            self.pulled.extend(hurt.iter().copied());
            self.mark(&hurt, tick);
        }
        let army: Vec<&Unit> = army.into_iter().filter(|u| !self.pulled.contains(&u.id)).collect();
        if army.is_empty() {
            return out;
        }
        let ids: Vec<UnitId> = army.iter().map(|u| u.id).collect();
        let c = centroid(&army);

        match self.phase {
            GPhase::Attack => {
                if p.retreat_ratio > 0 {
                    let enemy_local: i64 = enemies.iter().filter(|e| d2(e.pos, c) <= sq(40 * U)).map(|e| e.power).sum();
                    let own_local: i64 = army
                        .iter()
                        .filter(|u| d2(pos(u), c) <= sq(45 * U))
                        .map(|u| ai_threat::unit_power(u).surface as i64)
                        .sum();
                    let outgunned = enemy_local > 150 && enemy_local * 100 > own_local * p.retreat_ratio;
                    let depleted = power * 100 < self.attack_power * 30;
                    if outgunned || depleted {
                        self.phase = GPhase::Retreat;
                        self.phase_tick = tick;
                        out.push(Command::Move { units: ids.clone(), x: home.0, y: home.1, queue: false });
                        self.mark(&ids, tick);
                        return out;
                    }
                }
                let (cmds, mut touched) = self.layer.orders(w, self.army, &ids, &enemies, &p, tick);
                out.extend(cmds);
                let touched_v: Vec<UnitId> = touched.iter().copied().collect();
                self.mark(&touched_v, tick);
                // plan_army: focus fire on an enemy commander within 60 m of the push.
                if p.focus_acu
                    && let Some(acu) = enemies
                        .iter()
                        .filter(|e| e.commander && d2(e.pos, c) <= sq(60 * U))
                        .min_by_key(|e| (d2(e.pos, c), e.id))
                {
                    let f: Vec<UnitId> = army
                        .iter()
                        .filter(|u| !touched.contains(&u.id) && d2(pos(u), acu.pos) <= sq(50 * U))
                        .filter(|u| !matches!(u.orders.front(), Some(UnitOrder::Attack(x)) if *x == acu.id))
                        .map(|u| u.id)
                        .collect();
                    if !f.is_empty() {
                        out.push(Command::Attack { units: f.clone(), target: acu.id, queue: false });
                        self.mark(&f, tick);
                        touched.extend(f);
                    }
                }
                // Everyone else keeps (re-)attack-moving to the objective (plan_army's `needs`).
                let push: Vec<UnitId> = army
                    .iter()
                    .filter(|u| !touched.contains(&u.id) && !self.recent(u.id, tick))
                    .filter(|u| match u.orders.front() {
                        None => d2(pos(u), objective) > sq(40 * U),
                        Some(UnitOrder::AttackMove { x, y })
                        | Some(UnitOrder::Move { x, y })
                        | Some(UnitOrder::Patrol { x, y }) => d2((*x, *y), objective) > sq(40 * U),
                        Some(UnitOrder::Attack(_)) => false,
                        _ => true,
                    })
                    .map(|u| u.id)
                    .collect();
                if !push.is_empty() {
                    out.push(Command::AttackMove { units: push.clone(), x: objective.0, y: objective.1, queue: false });
                    self.mark(&push, tick);
                }
            }
            GPhase::Retreat => {
                let back: Vec<UnitId> = army
                    .iter()
                    .filter(|u| {
                        !self.recent(u.id, tick)
                            && match u.orders.front() {
                                None => d2(pos(u), home) > sq(30 * U),
                                Some(UnitOrder::Move { x, y }) => d2((*x, *y), home) > sq(30 * U),
                                _ => true,
                            }
                    })
                    .map(|u| u.id)
                    .collect();
                if !back.is_empty() {
                    out.push(Command::Move { units: back.clone(), x: home.0, y: home.1, queue: false });
                    self.mark(&back, tick);
                }
                let at_home = army.iter().filter(|u| d2(pos(u), home) <= sq(45 * U)).count();
                if at_home * 10 >= army.len() * 7 || tick > self.phase_tick + 900 {
                    self.phase = GPhase::Attack;
                    self.phase_tick = tick;
                    self.attack_power = power.max(1);
                }
            }
        }
        out
    }
}

fn centroid(units: &[&Unit]) -> (i64, i64) {
    let n = units.len().max(1) as i64;
    let (sx, sy) = units.iter().fold((0i64, 0i64), |a, u| (a.0 + u.pos.x, a.1 + u.pos.y));
    (sx / n, sy / n)
}

/// Point `len` m from `from` straight away from `threat` (clamped to the map).
pub fn away_from(w: &Skirmish, from: (i64, i64), threat: (i64, i64), len: i64) -> (i64, i64) {
    let d = dist(from, threat).max(1);
    clamp_map(w, (from.0 + (from.0 - threat.0) * len * U / d, from.1 + (from.1 - threat.1) * len * U / d))
}

/// Point at distance `r` m from `target` on the line toward `from`.
pub fn at_range(w: &Skirmish, from: (i64, i64), target: (i64, i64), r: i64) -> (i64, i64) {
    clamp_map(w, toward(target, from, r * U))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_round_trip_and_base_is_the_hard_profile() {
        let p = EngageParams { leash: 4, focus: 3, acu_keep: 6, backstep: 6, ..EngageParams::BASE };
        let t = p.to_text();
        assert_eq!(EngageParams::parse_kv(t.split_whitespace()).unwrap(), p);
        assert!(EngageParams::parse_kv(["bogus=1"].into_iter()).is_err());
        let hard = super::super::Profile::of(super::super::Difficulty::Hard);
        assert_eq!(EngageParams::BASE.retreat_hp, hard.hurt_pct * 10);
        assert_eq!(EngageParams::BASE.retreat_ratio, hard.retreat_ratio);
        assert!(hard.micro && EngageParams::BASE.focus_acu);
        assert!(!EngageParams::BASE.needs_layer());
    }
}
