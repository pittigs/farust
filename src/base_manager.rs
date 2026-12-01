//! Phase 71: campaign AI base managers — scripted enemy bases that maintain their layout,
//! build attack waves in their factories and defend themselves, inside the deterministic sim.
//!
//! Mission DSL (all optional; missions without `base` lines simulate exactly as before):
//!
//! ```text
//! wave raid UAL0201 x4 UAA0203 x2           # wave template: unit types and counts
//! during m2                                 # (a base declared in a phase activates with it)
//! base north army 3 area M1_North_Base_Area engineers UAL0208 x2 income 6 rebuild 0:30 build 200% guard home
//! base north waves raid,heavy every 1:30 from 0:45 attack CDRWarp [factory TYPE] [difficulty >= normal]
//! ```
//!
//! - The structures the base maintains are the army's structures inside its area when the base
//!   activates (the operation's `start` layout). A destroyed one is rebuilt by an idle base
//!   engineer after the `rebuild` delay; structures that engineers cannot place directly (T2/T3
//!   factories, upgraded extractors) are rebuilt as the base of their upgrade chain and upgraded.
//! - `guard WAVE` keeps a home-defence platoon of that template at strength: produced before
//!   the waves, it stays at the base with the garrison.
//! - `engineers TYPE xN` keeps N engineers alive (produced by the base's factories first). Idle
//!   engineers repair damaged base structures, else assist a busy factory.
//! - `waves` lines queue a wave template (round-robin over the listed ones) on the base's
//!   factories every period (times count from the base's activation); the produced units gather
//!   at the factories and attack-move to the target (`player` = the nearest enemy structure, else
//!   unit) once the wave is complete or one period has passed.
//! - Enemy units inside the base area (plus a margin) pull the base's garrison (mobile units in
//!   the area at activation) and its gathering wave onto the nearest intruder; when the area is
//!   clear they return.
//! - Economy: an active base adds storage (so script armies without a commander can bank their
//!   income), its `income` (mass/s; energy 10×) and its `build` rate (factories and engineers of
//!   the army, FA's AI build cheat) to its army.
//! - Mission difficulty scales waves (easy 75 %, hard 125 %), the income and build-rate bonus
//!   (50 % / 150 %) and the rebuild delay (150 % / 50 %).
//! - Phase 101 co-op scaling: every co-op partner beyond the first player adds 40 % (easy),
//!   60 % (normal) or 80 % (hard) to wave sizes, income and the build-rate bonus (see
//!   [`coop_scale`]); scripted `spawn`s of enemy armies scale the same way.

use std::collections::BTreeSet;

use crate::mission::{Cmp, MissionDifficulty, Place, PlayArea};
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Command, Role, Skirmish, UnitId, UnitOrder};

/// Ticks between two base-manager thinks.
pub const THINK_TICKS: u64 = 10;
/// Enemy units this far outside the base area still count as a threat (milli).
pub const GUARD_MARGIN: i64 = 25 * SCALE;
/// A maintained structure counts as present within this distance of its site (milli).
const SITE_SNAP: i64 = 2 * SCALE;
/// Storage an active base adds to its army (milli-mass / milli-energy).
const BASE_MASS_STORAGE: i64 = 4_000 * SCALE;
const BASE_ENERGY_STORAGE: i64 = 40_000 * SCALE;
/// At most this many waves wait for production at once (factories that cannot keep up skip).
const MAX_PENDING_WAVES: usize = 2;

/// `wave ID TYPE xN [TYPE xN ...]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveTemplate {
    pub id: String,
    pub units: Vec<(String, u32)>,
}

/// Where a wave goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaveTarget {
    Place(Place),
    /// The nearest enemy structure (else unit) to the base when the wave launches.
    Player,
}

/// `base ID waves W[,W...] every m:ss [from m:ss] [until m:ss] attack P|player [factory TYPE]
/// [difficulty [OP] D]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveSchedule {
    pub templates: Vec<String>,
    pub period: u64,
    pub from: u64,
    pub until: Option<u64>,
    pub target: WaveTarget,
    pub factory: Option<String>,
    pub difficulty: Option<(Cmp, MissionDifficulty)>,
}

/// `base ID army A area AREA [engineers TYPE xN] [income M[,E]] [rebuild m:ss]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseDecl {
    pub id: String,
    pub army: ArmyId,
    pub area: PlayArea,
    pub engineers: Option<(String, u32)>,
    /// Extra income in mass / energy per second (whole units, before difficulty scaling).
    pub income: (i64, i64),
    /// Ticks a destroyed structure stays down before rebuilding starts.
    pub rebuild: u64,
    /// Build-rate percentage of the army's factories and engineers (100 = blueprint rate).
    pub build: i64,
    /// `guard WAVE`: home-defence platoon the base keeps at full strength (produced before waves).
    pub guard: Option<String>,
    /// `during ID` scope: the base activates when this phase begins.
    pub phase: Option<String>,
    pub schedules: Vec<WaveSchedule>,
}

fn parse_count(s: &str, what: &str) -> Result<u32, String> {
    s.strip_prefix('x')
        .and_then(|n| n.parse().ok())
        .filter(|n| (1..=200).contains(n))
        .ok_or_else(|| format!("{what}: count must be x1..x200"))
}

/// Parses `wave ID TYPE xN [TYPE xN ...]`.
pub fn parse_wave(t: &[String]) -> Result<WaveTemplate, String> {
    let id = t.get(1).cloned().ok_or("wave needs an id")?;
    let rest = &t[2..];
    if rest.is_empty() || !rest.len().is_multiple_of(2) {
        return Err("wave: expected 'wave ID TYPE xN [TYPE xN ...]'".into());
    }
    let units = rest
        .chunks(2)
        .map(|c| Ok((c[0].to_ascii_uppercase(), parse_count(&c[1], "wave")?)))
        .collect::<Result<Vec<_>, String>>()?;
    Ok(WaveTemplate { id, units })
}

/// Parses a `base ID army ...` declaration.
pub fn parse_base(t: &[String], phase: Option<String>) -> Result<BaseDecl, String> {
    let w = |i: usize| t.get(i).map(String::as_str).ok_or_else(|| "incomplete base".to_string());
    let id = w(1)?.to_string();
    if w(2)? != "army" {
        return Err("base: expected 'base ID army A area AREA ...'".into());
    }
    let army = crate::mission::parse_army(w(3)?)?;
    if w(4)? != "area" {
        return Err("base: expected 'area AREA|X0,Z0,X1,Z1'".into());
    }
    let area = PlayArea::parse(w(5)?)?;
    if area == PlayArea::Full {
        return Err("base: the area cannot be 'full'".into());
    }
    let mut d = BaseDecl {
        id,
        army,
        area,
        engineers: None,
        income: (0, 0),
        rebuild: 30 * TICK_HZ,
        build: 100,
        guard: None,
        phase,
        schedules: vec![],
    };
    let mut i = 6;
    while i < t.len() {
        match t[i].as_str() {
            "engineers" => {
                d.engineers = Some((w(i + 1)?.to_ascii_uppercase(), parse_count(w(i + 2)?, "engineers")?));
                i += 3;
            }
            "income" => {
                let raw = w(i + 1)?;
                let num = |s: &str| s.trim().parse::<i64>().ok().filter(|v| (0..=100_000).contains(v));
                let (m, e) = match raw.split_once(',') {
                    Some((m, e)) => (num(m), num(e)),
                    None => (num(raw), num(raw).map(|m| m * 10)),
                };
                d.income = m.zip(e).ok_or("base: income must be M or M,E (0..100000)")?;
                i += 2;
            }
            "rebuild" => {
                d.rebuild = crate::mission::parse_time(w(i + 1)?)?;
                i += 2;
            }
            "guard" => {
                d.guard = Some(w(i + 1)?.to_string());
                i += 2;
            }
            "build" => {
                let raw = w(i + 1)?;
                d.build = raw
                    .strip_suffix('%')
                    .unwrap_or(raw)
                    .parse::<i64>()
                    .ok()
                    .filter(|v| (100..=1000).contains(v))
                    .ok_or("base: build must be 100%..1000%")?;
                i += 2;
            }
            o => return Err(format!("base: unknown option '{o}'")),
        }
    }
    Ok(d)
}

/// Parses `base ID waves ...` (the schedule part after `waves`).
pub fn parse_schedule(t: &[String]) -> Result<WaveSchedule, String> {
    let w = |i: usize| t.get(i).map(String::as_str).ok_or_else(|| "incomplete base waves".to_string());
    let templates: Vec<String> = w(3)?.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
    if templates.is_empty() {
        return Err("base waves: needs a wave template".into());
    }
    let mut s = WaveSchedule {
        templates,
        period: 0,
        from: 0,
        until: None,
        target: WaveTarget::Player,
        factory: None,
        difficulty: None,
    };
    let mut i = 4;
    while i < t.len() {
        match t[i].as_str() {
            "every" => s.period = crate::mission::parse_time(w(i + 1)?)?.max(THINK_TICKS),
            "from" => s.from = crate::mission::parse_time(w(i + 1)?)?,
            "until" => s.until = Some(crate::mission::parse_time(w(i + 1)?)?),
            "attack" => {
                s.target = match w(i + 1)? {
                    "player" => WaveTarget::Player,
                    p => WaveTarget::Place(crate::mission::parse_place(p)?),
                }
            }
            "factory" => s.factory = Some(w(i + 1)?.to_ascii_uppercase()),
            "difficulty" => {
                let a = w(i + 1)?;
                let (cmp, d, used) = match crate::mission::parse_cmp(a) {
                    Ok(c) => (c, w(i + 2)?, 3),
                    Err(_) => (Cmp::Eq, a, 2),
                };
                let d = MissionDifficulty::parse(d).ok_or_else(|| format!("unknown difficulty '{d}'"))?;
                s.difficulty = Some((cmp, d));
                i += used;
                continue;
            }
            o => return Err(format!("base waves: unknown option '{o}'")),
        }
        i += 2;
    }
    if s.period == 0 {
        return Err("base waves: needs 'every m:ss'".into());
    }
    Ok(s)
}

/// Phase 101: co-op scaling in percent for `players` human players (100 in single player):
/// each partner adds 40 % on easy, 60 % on normal and 80 % on hard.
pub fn coop_scale(players: usize, d: MissionDifficulty) -> i64 {
    let per = match d {
        MissionDifficulty::Easy => 40,
        MissionDifficulty::Normal => 60,
        MissionDifficulty::Hard => 80,
    };
    100 + per * players.saturating_sub(1) as i64
}

/// Mission difficulty (and Phase 101 co-op) scaling in percent: (wave size, income, rebuild
/// delay).
pub fn difficulty_scale(d: MissionDifficulty, players: usize) -> (i64, i64, i64) {
    let (wave, income, rebuild) = match d {
        MissionDifficulty::Easy => (75, 50, 150),
        MissionDifficulty::Normal => (100, 100, 100),
        MissionDifficulty::Hard => (125, 150, 50),
    };
    let c = coop_scale(players, d);
    (wave * c / 100, income * c / 100, rebuild)
}

/// Phase 101b: [`difficulty_scale`] for base `d`: a base of an army allied with the human
/// player (`human`) runs unscaled — difficulty and co-op scaling make the *enemy* stronger
/// (FA's allied bases, such as the Princess's in Red Flag, get fewer defenders on hard; a
/// mission declares those per difficulty with `waves … difficulty …` lines).
fn base_scale(
    d: &BaseDecl,
    w: &Skirmish,
    difficulty: MissionDifficulty,
    players: usize,
    human: Option<ArmyId>,
) -> (i64, i64, i64) {
    if human.is_some_and(|h| h == d.army || w.are_allies(h, d.army)) {
        (100, 100, 100)
    } else {
        difficulty_scale(difficulty, players)
    }
}

/// A wave template count scaled by difficulty (rounded, at least one).
pub fn scaled_count(n: u32, pct: i64) -> u32 {
    ((i64::from(n) * pct + 50) / 100).max(1) as u32
}

/// One maintained structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub unit_type: String,
    pub pos: (i64, i64),
    /// Upgrade chain ending in `unit_type` (`[unit_type]` when engineers place it directly).
    pub chain: Vec<String>,
    pub dead_since: Option<u64>,
    pub builder: Option<UnitId>,
}

/// A wave waiting for its units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWave {
    pub requested: u32,
    pub deadline: u64,
    pub target: WaveTarget,
}

/// Deterministic per-base state (cloned and hashed with the mission runtime).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaseRuntime {
    pub active_since: Option<u64>,
    pub sites: Vec<Site>,
    known: BTreeSet<UnitId>,
    pub garrison: Vec<UnitId>,
    pub engineers: Vec<UnitId>,
    pub pool: Vec<UnitId>,
    pub pending: Vec<PendingWave>,
    next_due: Vec<u64>,
    rotation: Vec<usize>,
    factory_rr: usize,
    defending: Option<(i64, i64)>,
    last_defend: u64,
    /// Statistics: waves launched, units sent, structures rebuilt.
    pub waves_launched: u32,
    pub units_sent: u32,
    pub rebuilt: u32,
}

impl BaseRuntime {
    /// Digest bytes for the world hash.
    pub fn digest_into(&self, mix: &mut dyn FnMut(&[u8])) {
        mix(&self.active_since.unwrap_or(u64::MAX).to_le_bytes());
        for s in &self.sites {
            mix(&s.dead_since.unwrap_or(u64::MAX).to_le_bytes());
            mix(&s.builder.unwrap_or(0).to_le_bytes());
        }
        for v in [&self.garrison, &self.engineers, &self.pool] {
            mix(&(v.len() as u32).to_le_bytes());
            for id in v {
                mix(&id.to_le_bytes());
            }
        }
        mix(&(self.known.len() as u32).to_le_bytes());
        for p in &self.pending {
            mix(&p.requested.to_le_bytes());
            mix(&p.deadline.to_le_bytes());
        }
        for d in &self.next_due {
            mix(&d.to_le_bytes());
        }
        for r in &self.rotation {
            mix(&(*r as u32).to_le_bytes());
        }
        mix(&(self.factory_rr as u32).to_le_bytes());
        mix(&self.waves_launched.to_le_bytes());
        mix(&self.rebuilt.to_le_bytes());
    }
}

fn rect_of(d: &BaseDecl) -> (i64, i64, i64, i64) {
    d.area.rect().unwrap_or((0, 0, 0, 0))
}

fn inside(r: (i64, i64, i64, i64), margin: i64, p: (i64, i64)) -> bool {
    p.0 >= r.0 - margin && p.0 <= r.2 + margin && p.1 >= r.1 - margin && p.1 <= r.3 + margin
}

fn center(r: (i64, i64, i64, i64)) -> (i64, i64) {
    ((r.0 + r.2) / 2, (r.1 + r.3) / 2)
}

fn dist2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dz) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dz * dz
}

/// The upgrade chain `[base, ..., target]` an engineer of `faction` can start (shortest first;
/// `[target]` when it is placed directly or nothing upgrades into it).
fn upgrade_chain(w: &Skirmish, army: ArmyId, engineer: Option<&str>, target: &str) -> Vec<String> {
    let cat = w.catalog();
    let fi = w.army(army).map_or(usize::MAX, |a| a.faction);
    let placeable = |t: &str| cat.faction_can_build(fi, t) || engineer.is_some_and(|e| cat.builder_can_build(e, t));
    let mut chain = vec![target.to_string()];
    while !placeable(&chain[0]) && chain.len() < 4 {
        let head = chain[0].clone();
        // `catalog.types` is a BTreeMap: the lowest id that upgrades into `head` wins.
        let Some(prev) =
            cat.types.values().find(|t| t.upgrades_to.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&head)))
        else {
            break;
        };
        chain.insert(0, prev.id.clone());
    }
    if placeable(&chain[0]) { chain } else { vec![target.to_string()] }
}

/// Per-army storage / income / build-rate bonus of the active bases: `[mass/tick, energy/tick,
/// mass cap, energy cap, build rate %]` (the highest build rate of the army's active bases).
pub fn economy(
    decls: &[BaseDecl],
    states: &[BaseRuntime],
    w: &Skirmish,
    difficulty: MissionDifficulty,
    players: usize,
    human: Option<ArmyId>,
) -> Vec<[i64; 5]> {
    let mut out = vec![[0i64; 5]; w.armies().len()];
    for (d, s) in decls.iter().zip(states) {
        let (_, inc_pct, _) = base_scale(d, w, difficulty, players, human);
        if s.active_since.is_none() || w.army(d.army).is_none_or(|a| a.defeated) {
            continue;
        }
        // A base keeps its economy while anything of it stands or an engineer can rebuild.
        let standing = s.sites.iter().any(|st| st.dead_since.is_none());
        if !standing && s.engineers.is_empty() {
            continue;
        }
        let e = &mut out[usize::from(d.army)];
        e[0] += d.income.0 * SCALE * inc_pct / 100 / TICK_HZ as i64;
        e[1] += d.income.1 * SCALE * inc_pct / 100 / TICK_HZ as i64;
        e[2] += BASE_MASS_STORAGE;
        e[3] += BASE_ENERGY_STORAGE;
        // Difficulty scales the bonus part of the build rate like the income.
        e[4] = e[4].max(100 + (d.build - 100) * inc_pct / 100);
    }
    out
}

/// Activates `s` at `tick`: snapshots the maintained layout, garrison and engineers.
fn activate(d: &BaseDecl, s: &mut BaseRuntime, w: &Skirmish, tick: u64) {
    let r = rect_of(d);
    s.active_since = Some(tick);
    let eng_type = d.engineers.as_ref().map(|(t, _)| t.as_str());
    for u in w.units() {
        if !u.alive || u.army != d.army {
            continue;
        }
        s.known.insert(u.id);
        if !inside(r, 0, (u.pos.x, u.pos.y)) || u.carried_by.is_some() {
            continue;
        }
        if u.role.is_structure() {
            if u.role != Role::Wall {
                let chain = upgrade_chain(w, d.army, eng_type, &u.type_id);
                s.sites.push(Site {
                    unit_type: u.type_id.clone(),
                    pos: (u.pos.x, u.pos.y),
                    chain,
                    dead_since: None,
                    builder: None,
                });
            }
        } else if u.role == Role::Engineer {
            s.engineers.push(u.id);
        } else if u.role != Role::Commander {
            s.garrison.push(u.id);
        }
    }
    s.next_due = d.schedules.iter().map(|sc| sc.from).collect();
    s.rotation = vec![0; d.schedules.len()];
}

fn alive_mobile(w: &Skirmish, army: ArmyId, id: UnitId) -> bool {
    w.unit(id).is_some_and(|u| u.alive && u.army == army && !u.role.is_structure())
}

fn idle(w: &Skirmish, id: UnitId) -> bool {
    w.unit(id).is_some_and(|u| u.orders.is_empty() && u.build.is_none())
}

/// Factories of the base (alive, inside its area), lowest id first.
fn factories(d: &BaseDecl, w: &Skirmish, only: Option<&str>) -> Vec<UnitId> {
    let r = rect_of(d);
    w.units()
        .filter(|u| {
            u.alive
                && u.army == d.army
                && w.is_producer(u)
                && u.role.is_structure()
                && inside(r, 0, (u.pos.x, u.pos.y))
                && only.is_none_or(|t| u.type_id.eq_ignore_ascii_case(t))
        })
        .map(|u| u.id)
        .collect()
}

/// Queues one `unit_type` on the base's factories (round-robin); true when accepted.
fn produce(d: &BaseDecl, s: &mut BaseRuntime, w: &mut Skirmish, unit_type: &str, only: Option<&str>) -> bool {
    let facs = factories(d, w, only);
    for k in 0..facs.len() {
        let f = facs[(s.factory_rr + k) % facs.len()];
        if w.apply_command_direct(d.army, Command::Produce { factory: f, unit_type: unit_type.to_string(), count: 1 }) {
            s.factory_rr = (s.factory_rr + k + 1) % facs.len().max(1);
            return true;
        }
    }
    false
}

/// The nearest enemy structure (else unit) to `from`, inside the playable area.
fn nearest_enemy(w: &Skirmish, army: ArmyId, from: (i64, i64)) -> Option<(i64, i64)> {
    let enemy = |a: ArmyId| a != army && !w.are_allies(a, army) && w.army(a).is_some_and(|x| !x.defeated);
    let pick = |structures: bool| {
        w.units()
            .filter(|u| {
                u.alive
                    && u.carried_by.is_none()
                    && enemy(u.army)
                    && u.role.is_structure() == structures
                    && w.in_playable(u.pos.x, u.pos.y)
            })
            .min_by_key(|u| (dist2(from, (u.pos.x, u.pos.y)), u.id))
            .map(|u| (u.pos.x, u.pos.y))
    };
    pick(true).or_else(|| pick(false))
}

/// One base-manager pass for every declared base (called from the mission runtime each tick).
#[allow(clippy::too_many_arguments)] // the mission runtime passes its scope: decls, state, waves, world, time, phase, scaling
pub fn step(
    decls: &[BaseDecl],
    states: &mut [BaseRuntime],
    waves: &[WaveTemplate],
    w: &mut Skirmish,
    tick: u64,
    phase: Option<&str>,
    difficulty: MissionDifficulty,
    players: usize,
    human: Option<ArmyId>,
) {
    for (i, (d, s)) in decls.iter().zip(states.iter_mut()).enumerate() {
        if w.army(d.army).is_none_or(|a| a.defeated) {
            continue;
        }
        if s.active_since.is_none() {
            let due = match &d.phase {
                None => true,
                Some(p) => phase == Some(p.as_str()),
            };
            if due {
                activate(d, s, w, tick);
            }
            continue;
        }
        // Stagger the thinks of several bases over the think period.
        if !(tick + i as u64).is_multiple_of(THINK_TICKS) {
            continue;
        }
        let scale = base_scale(d, w, difficulty, players, human);
        think(d, s, waves, w, tick, difficulty, scale);
    }
}

fn think(
    d: &BaseDecl,
    s: &mut BaseRuntime,
    waves: &[WaveTemplate],
    w: &mut Skirmish,
    tick: u64,
    difficulty: MissionDifficulty,
    scale: (i64, i64, i64),
) {
    let army = d.army;
    let r = rect_of(d);
    let home = center(r);
    let (wave_pct, _, rebuild_pct) = scale;
    let local = tick - s.active_since.unwrap_or(tick);

    // 1. Bookkeeping: drop the dead, adopt newly produced units.
    s.garrison.retain(|id| alive_mobile(w, army, *id));
    s.engineers.retain(|id| alive_mobile(w, army, *id));
    s.pool.retain(|id| alive_mobile(w, army, *id));
    let fresh: Vec<(UnitId, bool)> = w
        .units()
        .filter(|u| {
            u.alive
                && u.army == army
                && !s.known.contains(&u.id)
                && !u.role.is_structure()
                && u.role != Role::Commander
                && u.carried_by.is_none()
        })
        .map(|u| {
            // Produced units roll out with at most their exit / rally move; scripted spawns with
            // an attack goal stay out of the base's pool.
            let rolled_out = inside(r, GUARD_MARGIN, (u.pos.x, u.pos.y))
                && u.orders.len() <= 1
                && matches!(u.orders.front(), None | Some(UnitOrder::Move { .. }));
            (u.id, rolled_out)
        })
        .collect();
    let guard: Vec<(String, u32)> = d
        .guard
        .as_ref()
        .and_then(|g| waves.iter().find(|t| &t.id == g))
        .map(|t| t.units.iter().map(|(ty, n)| (ty.clone(), scaled_count(*n, wave_pct))).collect())
        .unwrap_or_default();
    let garrison_of = |s: &BaseRuntime, w: &Skirmish, ty: &str| {
        s.garrison.iter().filter(|id| w.unit(**id).is_some_and(|u| u.type_id.eq_ignore_ascii_case(ty))).count()
    };
    // Phase 101: only types this base builds (its wave / guard templates, its engineers) join the
    // pool; anything else that appears idle in the base (a scripted experimental guard) is left
    // to its script.
    let builds = |ty: &str| {
        d.engineers.as_ref().is_some_and(|(e, _)| e.eq_ignore_ascii_case(ty))
            || d.schedules
                .iter()
                .flat_map(|sc| sc.templates.iter())
                .chain(d.guard.iter())
                .filter_map(|id| waves.iter().find(|t| &t.id == id))
                .any(|t| t.units.iter().any(|(u, _)| u.eq_ignore_ascii_case(ty)))
    };
    for (id, adopt) in fresh {
        s.known.insert(id);
        if !adopt {
            continue;
        }
        let Some((is_eng, ty)) = w.unit(id).map(|u| (u.role == Role::Engineer, u.type_id.clone())) else { continue };
        if !is_eng && !builds(&ty) {
            continue;
        }
        if is_eng {
            s.engineers.push(id);
        } else if guard.iter().any(|(gt, n)| gt.eq_ignore_ascii_case(&ty) && garrison_of(s, w, gt) < *n as usize) {
            s.garrison.push(id);
            w.apply_command_direct(army, Command::Move { units: vec![id], x: home.0, y: home.1, queue: false });
        } else {
            s.pool.push(id);
        }
    }

    // 2. Engineers: keep the declared number alive.
    if let Some((et, n)) = &d.engineers {
        let in_flight: usize = factories(d, w, None)
            .iter()
            .filter_map(|f| w.unit(*f))
            .map(|f| {
                f.production.iter().filter(|t| *t == et).count()
                    + usize::from(f.build.as_ref().is_some_and(|b| &b.unit_type == et))
            })
            .sum();
        if s.engineers.len() + in_flight < *n as usize {
            produce(d, s, w, et, None);
        }
    }

    // Home guard: replace lost guard units one type at a time (before any wave).
    for (gt, n) in &guard {
        let in_flight = factories(d, w, None)
            .iter()
            .filter_map(|f| w.unit(*f))
            .any(|f| f.production.iter().any(|t| t == gt) || f.build.as_ref().is_some_and(|b| &b.unit_type == gt));
        if !in_flight && garrison_of(s, w, gt) < *n as usize {
            produce(d, s, w, gt, None);
            break;
        }
    }

    // 3. Maintained layout: detect losses, rebuild, finish upgrade chains.
    let rebuild_delay = d.rebuild * rebuild_pct as u64 / 100;
    let mut busy: BTreeSet<UnitId> = BTreeSet::new();
    for si in 0..s.sites.len() {
        let site = &s.sites[si];
        let snap = (SITE_SNAP as i128) * (SITE_SNAP as i128);
        let present = w
            .units()
            .filter(|u| {
                u.alive
                    && u.army == army
                    && u.role.is_structure()
                    && dist2((u.pos.x, u.pos.y), site.pos) <= snap
                    && site.chain.iter().any(|t| t.eq_ignore_ascii_case(&u.type_id))
            })
            .map(|u| (u.id, u.type_id.clone(), u.orders.is_empty() && u.build.is_none()))
            .next();
        match present {
            Some((_, ty, _)) if ty.eq_ignore_ascii_case(&site.unit_type) => {
                if s.sites[si].dead_since.take().is_some() {
                    s.rebuilt += 1;
                }
                s.sites[si].builder = None;
                continue;
            }
            Some((uid, ty, idle_struct)) => {
                // An earlier step of the upgrade chain stands: upgrade it once it is idle.
                if idle_struct
                    && let Some(k) = site.chain.iter().position(|t| t.eq_ignore_ascii_case(&ty))
                    && let Some(next) = site.chain.get(k + 1).cloned()
                {
                    w.apply_command_direct(army, Command::Upgrade { unit: uid, target_type: next });
                }
                s.sites[si].builder = None;
                continue;
            }
            None => {}
        }
        let dead_since = *s.sites[si].dead_since.get_or_insert(tick);
        if let Some(b) = s.sites[si].builder {
            let working = w.unit(b).is_some_and(|u| {
                u.alive && (u.build.is_some() || matches!(u.orders.front(), Some(UnitOrder::Build { .. })))
            });
            if working {
                busy.insert(b);
                continue;
            }
            s.sites[si].builder = None;
        }
        if tick < dead_since + rebuild_delay {
            continue;
        }
        let pos = s.sites[si].pos;
        let mut cands: Vec<(i128, UnitId)> = s
            .engineers
            .iter()
            .filter(|id| !busy.contains(id) && idle(w, **id))
            .filter_map(|id| w.unit(*id).map(|u| (dist2((u.pos.x, u.pos.y), pos), *id)))
            .collect();
        cands.sort_unstable();
        let chain = s.sites[si].chain.clone();
        'eng: for (_, e) in cands {
            for ty in [chain.last(), chain.first()].into_iter().flatten() {
                if w.apply_command_direct(
                    army,
                    Command::Build { builder: e, unit_type: ty.clone(), x: pos.0, y: pos.1, queue: false },
                ) {
                    s.sites[si].builder = Some(e);
                    busy.insert(e);
                    break 'eng;
                }
            }
        }
    }
    // Idle engineers repair the most damaged base structure, else assist a busy factory.
    let idle_engs: Vec<UnitId> = s.engineers.iter().copied().filter(|e| !busy.contains(e) && idle(w, *e)).collect();
    if !idle_engs.is_empty() {
        let damaged = w
            .units()
            .filter(|u| {
                u.alive
                    && u.army == army
                    && u.role.is_structure()
                    && u.hp * 10 < u.max_hp * 9
                    && inside(r, 0, (u.pos.x, u.pos.y))
            })
            .min_by_key(|u| (u.hp * 1000 / u.max_hp.max(1), u.id))
            .map(|u| u.id);
        let busy_factory = factories(d, w, None).into_iter().find(|f| w.unit(*f).is_some_and(|u| u.build.is_some()));
        if let Some(t) = damaged {
            w.apply_command_direct(army, Command::Repair { units: idle_engs, target: t, queue: false });
        } else if let Some(f) = busy_factory {
            w.apply_command_direct(army, Command::Assist { units: idle_engs, target: f, queue: false });
        }
    }

    // 4. Wave schedules.
    for (k, sc) in d.schedules.iter().enumerate() {
        if local < s.next_due[k] {
            continue;
        }
        while s.next_due[k] <= local {
            s.next_due[k] += sc.period;
        }
        if sc.until.is_some_and(|u| local > u)
            || sc.difficulty.is_some_and(|(cmp, dd)| !cmp.test(difficulty as i64, dd as i64))
            || s.pending.len() >= MAX_PENDING_WAVES
        {
            continue;
        }
        let name = &sc.templates[s.rotation[k] % sc.templates.len()];
        s.rotation[k] = (s.rotation[k] + 1) % sc.templates.len();
        let Some(tpl) = waves.iter().find(|t| &t.id == name) else { continue };
        let mut requested = 0u32;
        for (ty, n) in &tpl.units {
            for _ in 0..scaled_count(*n, wave_pct) {
                if produce(d, s, w, ty, sc.factory.as_deref()) {
                    requested += 1;
                }
            }
        }
        if requested > 0 {
            s.pending.push(PendingWave { requested, deadline: tick + sc.period, target: sc.target.clone() });
        }
    }

    // 5. Defence: enemies in or near the base pull the garrison and the gathering wave.
    let enemy = |a: ArmyId| a != army && !w.are_allies(a, army) && w.army(a).is_some_and(|x| !x.defeated);
    let threat = w
        .units()
        .filter(|u| {
            u.alive
                && u.carried_by.is_none()
                && !u.untargetable
                && enemy(u.army)
                && inside(r, GUARD_MARGIN, (u.pos.x, u.pos.y))
        })
        .min_by_key(|u| (dist2(home, (u.pos.x, u.pos.y)), u.id))
        .map(|u| (u.pos.x, u.pos.y));
    let defenders: Vec<UnitId> = s.garrison.iter().chain(&s.pool).copied().collect();
    match threat {
        Some(p) => {
            if !defenders.is_empty() && (s.defending.is_none() || tick >= s.last_defend + 5 * TICK_HZ) {
                w.apply_command_direct(army, Command::AttackMove { units: defenders, x: p.0, y: p.1, queue: false });
                s.last_defend = tick;
            }
            s.defending = Some(p);
            return;
        }
        None if s.defending.take().is_some() => {
            let away: Vec<UnitId> = defenders
                .into_iter()
                .filter(|id| w.unit(*id).is_some_and(|u| !inside(r, 0, (u.pos.x, u.pos.y))))
                .collect();
            if !away.is_empty() {
                w.apply_command_direct(army, Command::Move { units: away, x: home.0, y: home.1, queue: false });
            }
        }
        None => {}
    }

    // 6. Launch the oldest wave once complete (or when its time is up).
    let Some(front) = s.pending.first() else { return };
    let ready = s.pool.len() as u32 >= front.requested;
    if !ready && tick < front.deadline {
        return;
    }
    let front = s.pending.remove(0);
    if s.pool.is_empty() {
        return;
    }
    let goal = match &front.target {
        WaveTarget::Place(p) => Some(match p {
            Place::Pos(p) => *p,
            Place::Marker(_) => home,
        }),
        WaveTarget::Player => nearest_enemy(w, army, home),
    };
    let Some(goal) = goal else { return };
    let units = std::mem::take(&mut s.pool);
    s.units_sent += units.len() as u32;
    s.waves_launched += 1;
    w.apply_command_direct(army, Command::AttackMove { units, x: goal.0, y: goal.1, queue: false });
}
