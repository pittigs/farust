//! Phase 132: Nemesis player model from replays.
//!
//! Extracts, per profile, from that player's replays: opening (first build
//! orders, clustered), composition curves over time, aggression (first-attack
//! time/size, army-in-enemy-half share), tech timings (T2/T3/experimental) and
//! weak spots (where/when the most value was lost, undefended expansions).
//!
//! Privacy/determinism contract: opt-in only (`rebuild --opt-in`, consent is a
//! local marker file), local only (nothing is uploaded), deletable
//! (`farust nemesis forget`). The model only changes between matches — this
//! module never touches the sim, so there is no `RULES_VERSION` bump.
//! Rebuilding from the same replays yields a bit-identical model file: facts
//! are sorted by replay digest before aggregation, all accumulation is
//! integer (fixed-point permille, no floats), maps are `BTreeMap`s, opening
//! clustering is deterministic k-medoids, and serialization is a canonical
//! sorted text format (`FARNEM1`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::flowfield::NavDomain;
use crate::replay::Replay;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, Catalog, Command, MapContext, Role, Skirmish, UnitId};

/// Opening length: the first N build steps (structures / T2+ units) of a game.
pub const OPENING_LEN: usize = 6;
/// Composition bucket width: 2 minutes.
pub const BUCKET_TICKS: u64 = 1200;
/// Composition buckets kept (30 minutes of game).
pub const MAX_BUCKETS: usize = 15;
/// At most this many opening clusters are stored.
pub const MAX_CLUSTERS: usize = 4;
/// Model file format magic / version.
pub const MODEL_MAGIC: &str = "FARNEM1";

/// Phase 133: prediction outcome bins. Bin `i < EDGES.len()` is
/// `tick < EDGES[i]` (and `>= EDGES[i-1]`); the last bin is "never".
pub const PRED_BIN_EDGES: [u64; 8] = [900, 1500, 2100, 2700, 3300, 4200, 5400, 7200];
/// Number of prediction bins (one per edge plus the "never" bin).
pub const PRED_BINS: usize = 9 + 1;

/// First-attack target classes (Phase 133).
pub const ATTACK_TARGET_NONE: u8 = 0;
pub const ATTACK_TARGET_BASE: u8 = 1;
pub const ATTACK_TARGET_EXPANSION: u8 = 2;
pub const ATTACK_TARGET_FIELD: u8 = 3;

/// Prediction bin of a tick (`None` = never happens).
pub fn pred_bin(tick: Option<u64>) -> usize {
    match tick {
        None => PRED_BINS - 1,
        Some(t) => PRED_BIN_EDGES.iter().position(|&e| t < e).unwrap_or(PRED_BINS - 2),
    }
}

/// Classifies where a first attack is headed: near a defender start is a base
/// attack, near a mass point an expansion attack, anywhere else a field attack.
pub fn classify_attack_target(pos: (i64, i64), defender_starts: &[(i64, i64)], mass_points: &[(i64, i64)]) -> u8 {
    let d2 = |a: (i64, i64), b: (i64, i64)| -> i128 {
        let dx = (a.0 - b.0) as i128;
        let dy = (a.1 - b.1) as i128;
        dx * dx + dy * dy
    };
    let base_r = (60 * SCALE) as i128 * (60 * SCALE) as i128;
    if defender_starts.iter().any(|s| d2(pos, *s) <= base_r) {
        return ATTACK_TARGET_BASE;
    }
    let mex_r = (30 * SCALE) as i128 * (30 * SCALE) as i128;
    if mass_points.iter().any(|m| d2(pos, *m) <= mex_r) {
        return ATTACK_TARGET_EXPANSION;
    }
    ATTACK_TARGET_FIELD
}

const SAMPLE_EVERY: u64 = 10;
const LOSS_WINDOW_TICKS: u64 = 150; // 15 s
const HOME_RADIUS: i64 = 60 * SCALE;
const DEFENCE_RADIUS: i64 = 30 * SCALE;

// ---------------------------------------------------------------------------
// Per-game facts
// ---------------------------------------------------------------------------

/// Facts extracted from one replay for one army. Integer-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameFacts {
    pub digest: String,
    pub faction_key: String,
    pub map_id: String,
    pub duration_ticks: u64,
    /// Role tokens of the first [`OPENING_LEN`] build steps, in order.
    pub opening: Vec<String>,
    /// Type ids of those steps (for display / debugging).
    pub opening_types: Vec<String>,
    /// Per 2-minute bucket: summed [land, air, naval, defence] values (whole mass).
    pub bucket_values: Vec<[i64; 4]>,
    pub bucket_samples: Vec<u32>,
    /// Alive-unit counts by role key, summed over samples.
    pub role_counts: BTreeMap<String, u64>,
    pub first_attack_tick: Option<u64>,
    /// Army value (whole mass) in the enemy half at the first attack.
    pub first_attack_size: i64,
    /// Phase 133: where the first attack is headed (an `ATTACK_TARGET_*` class).
    pub first_attack_target: u8,
    /// Phase 133: first-attack destination (command target, else the centroid
    /// of the attacking force when it first crossed into the enemy half).
    pub first_attack_pos: Option<(i64, i64)>,
    pub first_attack_cmd_tick: Option<u64>,
    pub attack_commands: u32,
    pub enemy_half_value_sum: i64,
    pub army_value_sum: i64,
    pub first_t2_tick: Option<u64>,
    pub first_t3_tick: Option<u64>,
    pub first_experimental_tick: Option<u64>,
    pub first_air_factory_tick: Option<u64>,
    pub first_naval_factory_tick: Option<u64>,
    pub first_aa_tick: Option<u64>,
    pub total_lost_mass: i64,
    pub home_lost_mass: i64,
    pub field_lost_mass: i64,
    pub extractor_lost_mass: i64,
    pub extractor_lost_count: u32,
    pub undefended_extractor_lost: u32,
    pub engineer_lost_mass: i64,
    pub engineer_lost_count: u32,
    /// Largest value lost inside any aligned 15 s window, and its start tick.
    pub worst_window_mass: i64,
    pub worst_window_tick: u64,
    /// Value lost in [0-5, 5-10, 10-20, 20+] minute bands.
    pub loss_by_band: [i64; 4],
    /// Phase 138: which new-faction mechanics the player used in this game.
    pub mech: MechFacts,
}

/// Phase 138: how much a player used each new-faction mechanic in one game (whole counts;
/// all zero for a player of an FA faction). Bloom: root seeds planted, biomass sources
/// built, mutation orders; Rustborn: haulers built, reclaim share of credited mass,
/// deploy and hardpoint-swap orders; Lattice: field nodes built (not the commander),
/// phase-gate transit orders. Summed over games in a [`PlayerModel`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MechFacts {
    pub root_seeds: u32,
    pub biomass_sources: u32,
    pub mutations: u32,
    pub haulers: u32,
    pub reclaim_permille: u32,
    pub deploys: u32,
    pub swaps: u32,
    pub field_nodes: u32,
    pub gate_transits: u32,
}

impl MechFacts {
    /// The mechanics used, as `faction::AiReact` bits (`FIELD` / `BIOMASS` / `SALVAGE`).
    pub fn bits(&self) -> u8 {
        use crate::faction::AiReact;
        let mut b = 0;
        if self.root_seeds + self.biomass_sources + self.mutations > 0 {
            b |= AiReact::BIOMASS;
        }
        // A reclaim share (salvage factions only) counts once it is a real part of the
        // economy (15 %).
        if self.haulers + self.deploys + self.swaps > 0 || self.reclaim_permille >= 150 {
            b |= AiReact::SALVAGE;
        }
        if self.field_nodes + self.gate_transits > 0 {
            b |= AiReact::FIELD;
        }
        b
    }

    fn add(&mut self, o: &MechFacts) {
        self.root_seeds += o.root_seeds;
        self.biomass_sources += o.biomass_sources;
        self.mutations += o.mutations;
        self.haulers += o.haulers;
        self.reclaim_permille += o.reclaim_permille;
        self.deploys += o.deploys;
        self.swaps += o.swaps;
        self.field_nodes += o.field_nodes;
        self.gate_transits += o.gate_transits;
    }

    fn fields(&self) -> [(&'static str, u32); 9] {
        [
            ("roots", self.root_seeds),
            ("biomass", self.biomass_sources),
            ("mutations", self.mutations),
            ("haulers", self.haulers),
            ("reclaim", self.reclaim_permille),
            ("deploys", self.deploys),
            ("swaps", self.swaps),
            ("nodes", self.field_nodes),
            ("gates", self.gate_transits),
        ]
    }

    fn set(&mut self, key: &str, v: u32) {
        match key {
            "roots" => self.root_seeds = v,
            "biomass" => self.biomass_sources = v,
            "mutations" => self.mutations = v,
            "haulers" => self.haulers = v,
            "reclaim" => self.reclaim_permille = v,
            "deploys" => self.deploys = v,
            "swaps" => self.swaps = v,
            "nodes" => self.field_nodes = v,
            "gates" => self.gate_transits = v,
            _ => {}
        }
    }
}

pub(crate) fn role_token(role: Role) -> &'static str {
    match role {
        Role::Commander => "commander",
        Role::Factory => "factory",
        Role::Extractor => "extractor",
        Role::Generator => "generator",
        Role::PointDefense => "point_defense",
        Role::Radar => "radar",
        Role::Engineer => "engineer",
        Role::Mobile => "mobile",
        Role::AirFactory => "air_factory",
        Role::NavalFactory => "naval_factory",
        Role::Hydro => "hydro",
        Role::MassStorage => "mass_storage",
        Role::EnergyStorage => "energy_storage",
        Role::Shield => "shield",
        Role::AntiAir => "anti_air",
        Role::MissileSilo => "missile_silo",
        Role::MissileDefense => "missile_defense",
        Role::Experimental => "experimental",
        Role::Wall => "wall",
        Role::AirStaging => "air_staging",
        Role::EngStation => "eng_station",
        Role::Orbital => "orbital",
        Role::NetworkNode => "network_node",
    }
}

/// Composition class: 0 land, 1 air, 2 naval, 3 defence; `None` = not counted.
fn composition_class(u: &crate::skirmish::Unit) -> Option<usize> {
    if matches!(u.role, Role::PointDefense | Role::AntiAir | Role::Shield | Role::MissileDefense) {
        return Some(3);
    }
    if u.role.is_structure() || u.role == Role::Commander {
        return None;
    }
    // Phase 138: hover / amphibious units are land armies (Lattice drones, Bloom beetles,
    // Aeon hover tanks); only ships count as naval. Counting them as naval made the
    // predictor expect a fleet from a land army and switched the land counters off.
    Some(match u.domain {
        NavDomain::Air => 1,
        NavDomain::Naval => 2,
        NavDomain::Amphibious | NavDomain::Land => 0,
    })
}

#[derive(Clone)]
struct PrevUnit {
    army: ArmyId,
    role: Role,
    tier: u8,
    cost_mass: i64,
    pos: (i64, i64),
}

struct Observer {
    me: ArmyId,
    seen: BTreeSet<UnitId>,
    build_steps: Vec<(String, Role)>,
    prev: BTreeMap<UnitId, PrevUnit>,
    bucket_values: Vec<[i64; 4]>,
    bucket_samples: Vec<u32>,
    role_counts: BTreeMap<String, u64>,
    first_attack_tick: Option<u64>,
    first_attack_size: i64,
    first_attack_pos: Option<(i64, i64)>,
    enemy_half_value_sum: i64,
    army_value_sum: i64,
    first_t2: Option<u64>,
    first_t3: Option<u64>,
    first_exp: Option<u64>,
    first_air_fac: Option<u64>,
    first_naval_fac: Option<u64>,
    first_aa: Option<u64>,
    total_lost: i64,
    home_lost: i64,
    field_lost: i64,
    extractor_lost_mass: i64,
    extractor_lost_count: u32,
    undefended_extractor: u32,
    engineer_lost_mass: i64,
    engineer_lost_count: u32,
    loss_windows: BTreeMap<u64, i64>,
    loss_by_band: [i64; 4],
    /// Phase 138: new-faction mechanic units built (roots, biomass, haulers, nodes).
    mech: MechFacts,
}

impl Observer {
    fn new(me: ArmyId) -> Self {
        Self {
            me,
            seen: BTreeSet::new(),
            build_steps: Vec::new(),
            prev: BTreeMap::new(),
            bucket_values: vec![[0; 4]; MAX_BUCKETS],
            bucket_samples: vec![0; MAX_BUCKETS],
            role_counts: BTreeMap::new(),
            first_attack_tick: None,
            first_attack_size: 0,
            first_attack_pos: None,
            enemy_half_value_sum: 0,
            army_value_sum: 0,
            first_t2: None,
            first_t3: None,
            first_exp: None,
            first_air_fac: None,
            first_naval_fac: None,
            first_aa: None,
            total_lost: 0,
            home_lost: 0,
            field_lost: 0,
            extractor_lost_mass: 0,
            extractor_lost_count: 0,
            undefended_extractor: 0,
            engineer_lost_mass: 0,
            engineer_lost_count: 0,
            loss_windows: BTreeMap::new(),
            loss_by_band: [0; 4],
            mech: MechFacts::default(),
        }
    }

    fn observe(&mut self, world: &Skirmish) {
        let tick = world.tick();
        let me = self.me;
        let own_start = world.armies().get(usize::from(me)).map_or((0, 0), |a| a.start);
        let enemy_starts: Vec<(i64, i64)> =
            world.armies().iter().filter(|a| a.id != me && world.are_enemies(me, a.id)).map(|a| a.start).collect();

        // Tech milestones from in-place upgrades (same unit id, higher tier).
        if tick > 0 {
            for u in world.units().filter(|u| u.alive && u.army == me && u.role != Role::Commander) {
                let prev_tier = self.prev.get(&u.id).map_or(0, |p| p.tier);
                if prev_tier < u.tier {
                    if u.tier >= 2 && self.first_t2.is_none() {
                        self.first_t2 = Some(tick);
                    }
                    if u.tier >= 3 && self.first_t3.is_none() {
                        self.first_t3 = Some(tick);
                    }
                }
            }
        }

        // New units: build order + tech milestones.
        for u in world.units().filter(|u| u.alive && u.army == me) {
            if self.seen.insert(u.id) && tick > 0 {
                if (u.role.is_structure() || u.role == Role::Experimental || u.tier >= 2)
                    && u.role != Role::Wall
                    && self.build_steps.len() < 16
                {
                    self.build_steps.push((u.type_id.clone(), u.role));
                }
                if u.tier >= 2 && u.role != Role::Commander && self.first_t2.is_none() {
                    self.first_t2 = Some(tick);
                }
                if u.tier >= 3 && u.role != Role::Commander && self.first_t3.is_none() {
                    self.first_t3 = Some(tick);
                }
                if (u.tier >= 4 || u.role == Role::Experimental) && self.first_exp.is_none() {
                    self.first_exp = Some(tick);
                }
                if u.role == Role::AirFactory && self.first_air_fac.is_none() {
                    self.first_air_fac = Some(tick);
                }
                if u.role == Role::NavalFactory && self.first_naval_fac.is_none() {
                    self.first_naval_fac = Some(tick);
                }
                if u.role == Role::AntiAir && self.first_aa.is_none() {
                    self.first_aa = Some(tick);
                }
                // Phase 138: new-faction mechanic units (the commander's own reach /
                // field / hold come with the faction and say nothing about the player).
                if u.role != Role::Commander
                    && let Some(t) = world.catalog().get(&u.type_id)
                {
                    let l = &t.ext.layer;
                    if l.root_seed {
                        self.mech.root_seeds += 1;
                    } else if l.biomass_radius > 0 && u.role.is_structure() {
                        self.mech.biomass_sources += 1;
                    }
                    if t.ext.salv.is_hauler {
                        self.mech.haulers += 1;
                    }
                    if l.field.field_radius > 0 {
                        self.mech.field_nodes += 1;
                    }
                }
            }
        }

        // Losses since last tick (units that vanished).
        if tick > 0 && !self.prev.is_empty() {
            let alive: BTreeSet<UnitId> = world.units().filter(|u| u.alive).map(|u| u.id).collect();
            let lost_ids: Vec<UnitId> =
                self.prev.iter().filter(|e| e.1.army == me && !alive.contains(e.0)).map(|e| *e.0).collect();
            for id in lost_ids {
                let Some(p) = self.prev.get(&id).cloned() else { continue };
                // Commander death ends the game; the auto-wipe is not a weak spot.
                if p.role == Role::Commander {
                    continue;
                }
                let mass = (p.cost_mass / SCALE).max(0);
                self.total_lost += mass;
                let dx = p.pos.0 - own_start.0;
                let dy = p.pos.1 - own_start.1;
                if dx * dx + dy * dy <= HOME_RADIUS * HOME_RADIUS {
                    self.home_lost += mass;
                } else {
                    self.field_lost += mass;
                }
                let band = match tick {
                    0..=2999 => 0,
                    3000..=5999 => 1,
                    6000..=11999 => 2,
                    _ => 3,
                };
                self.loss_by_band[band] += mass;
                *self.loss_windows.entry(tick / LOSS_WINDOW_TICKS).or_insert(0) += mass;
                if p.role == Role::Extractor {
                    self.extractor_lost_mass += mass;
                    self.extractor_lost_count += 1;
                    let defended = world.units().any(|u| {
                        u.alive
                            && u.army == me
                            && matches!(u.role, Role::PointDefense | Role::AntiAir | Role::Mobile)
                            && (u.pos.x - p.pos.0).pow(2) + (u.pos.y - p.pos.1).pow(2)
                                <= DEFENCE_RADIUS * DEFENCE_RADIUS
                    });
                    if !defended {
                        self.undefended_extractor += 1;
                    }
                }
                if p.role == Role::Engineer {
                    self.engineer_lost_mass += mass;
                    self.engineer_lost_count += 1;
                }
            }
        }

        // Periodic samples: composition + enemy-half share + first attack.
        if tick.is_multiple_of(SAMPLE_EVERY) {
            let bucket = ((tick / BUCKET_TICKS) as usize).min(MAX_BUCKETS - 1);
            let mut army_value: i64 = 0;
            let mut enemy_half_value: i64 = 0;
            let (mut eh_x, mut eh_y, mut eh_n) = (0i64, 0i64, 0i64);
            for u in world.units().filter(|u| u.alive && u.army == me) {
                let cost = world.catalog().get(&u.type_id).map_or(0, |t| (t.cost_mass / SCALE).max(0));
                if let Some(class) = composition_class(u) {
                    self.bucket_values[bucket][class] += cost;
                    *self.role_counts.entry(role_token(u.role).to_string()).or_insert(0) += 1;
                }
                if !u.role.is_structure() && u.role != Role::Commander && u.role != Role::Engineer {
                    army_value += cost;
                    let d_own = (u.pos.x - own_start.0).pow(2) + (u.pos.y - own_start.1).pow(2);
                    let in_enemy_half =
                        enemy_starts.iter().any(|s| (u.pos.x - s.0).pow(2) + (u.pos.y - s.1).pow(2) < d_own);
                    if in_enemy_half {
                        enemy_half_value += cost;
                        eh_x += u.pos.x;
                        eh_y += u.pos.y;
                        eh_n += 1;
                    }
                }
            }
            self.bucket_samples[bucket] += 1;
            self.army_value_sum += army_value;
            self.enemy_half_value_sum += enemy_half_value;
            if enemy_half_value > 0 && self.first_attack_tick.is_none() {
                self.first_attack_tick = Some(tick);
                self.first_attack_size = enemy_half_value;
                if eh_n > 0 {
                    self.first_attack_pos = Some((eh_x / eh_n, eh_y / eh_n));
                }
            }
        }

        self.prev = world
            .units()
            .filter(|u| u.alive)
            .map(|u| {
                (
                    u.id,
                    PrevUnit {
                        army: u.army,
                        role: u.role,
                        tier: u.tier,
                        cost_mass: world.catalog().get(&u.type_id).map_or(0, |t| t.cost_mass),
                        pos: (u.pos.x, u.pos.y),
                    },
                )
            })
            .collect();
    }
}

/// Extracts [`GameFacts`] for `army` from `rep` by re-simulating it (all
/// checkpoints and the final hash are verified by `Replay::resimulate`).
pub fn extract_game_facts(rep: &Replay, catalog: Catalog, map: &MapContext, army: ArmyId) -> Result<GameFacts, String> {
    if usize::from(army) >= rep.header.setups.len() {
        return Err(format!("army {army} is not in this replay"));
    }
    rep.header.check_rules("this replay")?;
    let mut attack_commands = 0u32;
    let mut first_attack_cmd_tick: Option<u64> = None;
    let mut first_attack_cmd_pos: Option<(i64, i64)> = None;
    for c in rep.commands.iter().filter(|c| c.army == army && c.tick < rep.final_tick) {
        if matches!(c.command, Command::AttackMove { .. } | Command::Attack { .. } | Command::AttackGround { .. }) {
            attack_commands += 1;
            let is_first = first_attack_cmd_tick.is_none_or(|t| c.tick < t);
            first_attack_cmd_tick = Some(first_attack_cmd_tick.map_or(c.tick, |t| t.min(c.tick)));
            if is_first {
                first_attack_cmd_pos = match &c.command {
                    Command::AttackMove { x, y, .. } | Command::AttackGround { x, y, .. } => Some((*x, *y)),
                    _ => None,
                };
            }
        }
    }
    // Phase 138: new-faction mechanic orders.
    let mut mech_cmds = MechFacts::default();
    for c in rep.commands.iter().filter(|c| c.army == army && c.tick < rep.final_tick) {
        match &c.command {
            Command::Mutate { .. } => mech_cmds.mutations += 1,
            Command::Deploy { .. } => mech_cmds.deploys += 1,
            Command::SwapHardpoint { .. } => mech_cmds.swaps += 1,
            Command::GateTransit { .. } => mech_cmds.gate_transits += 1,
            _ => {}
        }
    }
    let mut obs = Observer::new(army);
    let (world, _) = rep.resimulate(catalog, map, None, &mut |w| obs.observe(w))?;
    let mut mech = obs.mech;
    mech.add(&mech_cmds);
    // The reclaim share is a mechanic only for a faction whose economy is salvage (every
    // faction reclaims wrecks; an FA player's reclaim says nothing about haulers).
    if let Some(a) = world.armies().get(usize::from(army)).filter(|_| world.salvage_rule(army).is_some()) {
        let credited = a.mass_from_income.max(0) + a.mass_from_reclaim.max(0);
        if credited > 0 {
            mech.reclaim_permille = (a.mass_from_reclaim.max(0) as i128 * 1000 / credited as i128) as u32;
        }
    }
    let faction_key = world
        .catalog()
        .factions
        .get(world.armies()[usize::from(army)].faction)
        .map(|f| f.key.clone())
        .unwrap_or_else(|| format!("faction{}", world.armies()[usize::from(army)].faction));
    let (worst_window_tick, worst_window_mass) = obs
        .loss_windows
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map_or((0, 0), |(t, m)| (*t * LOSS_WINDOW_TICKS, *m));
    Ok(GameFacts {
        digest: crate::achievements::replay_digest(rep),
        faction_key,
        map_id: rep.header.map_id.clone(),
        duration_ticks: rep.final_tick,
        opening: obs.build_steps.iter().take(OPENING_LEN).map(|(_, r)| role_token(*r).to_string()).collect(),
        opening_types: obs.build_steps.iter().take(OPENING_LEN).map(|(t, _)| t.clone()).collect(),
        bucket_values: obs.bucket_values,
        bucket_samples: obs.bucket_samples,
        role_counts: obs.role_counts,
        first_attack_tick: obs.first_attack_tick,
        first_attack_size: obs.first_attack_size,
        first_attack_target: {
            let pos = first_attack_cmd_pos.or(obs.first_attack_pos);
            let my_team = rep.header.setups[usize::from(army)].team;
            let defender_starts: Vec<(i64, i64)> =
                rep.header.setups.iter().filter(|s| s.team != my_team).map(|s| s.start).collect();
            match pos {
                Some(p) if obs.first_attack_tick.is_some() || first_attack_cmd_tick.is_some() => {
                    classify_attack_target(p, &defender_starts, &map.mass_points)
                }
                _ => ATTACK_TARGET_NONE,
            }
        },
        first_attack_pos: first_attack_cmd_pos.or(obs.first_attack_pos),
        first_attack_cmd_tick,
        attack_commands,
        enemy_half_value_sum: obs.enemy_half_value_sum,
        army_value_sum: obs.army_value_sum,
        first_t2_tick: obs.first_t2,
        first_t3_tick: obs.first_t3,
        first_experimental_tick: obs.first_exp,
        first_air_factory_tick: obs.first_air_fac,
        first_naval_factory_tick: obs.first_naval_fac,
        first_aa_tick: obs.first_aa,
        total_lost_mass: obs.total_lost,
        home_lost_mass: obs.home_lost,
        field_lost_mass: obs.field_lost,
        extractor_lost_mass: obs.extractor_lost_mass,
        extractor_lost_count: obs.extractor_lost_count,
        undefended_extractor_lost: obs.undefended_extractor,
        engineer_lost_mass: obs.engineer_lost_mass,
        engineer_lost_count: obs.engineer_lost_count,
        worst_window_mass,
        worst_window_tick,
        loss_by_band: obs.loss_by_band,
        mech,
    })
}

// ---------------------------------------------------------------------------
// Opening clustering (deterministic k-medoids over role-token sequences)
// ---------------------------------------------------------------------------

/// Levenshtein distance between two opening token sequences.
pub fn opening_distance(a: &[String], b: &[String]) -> u32 {
    let mut prev: Vec<u32> = (0..=b.len() as u32).collect();
    let mut cur = vec![0u32; b.len() + 1];
    for (i, x) in a.iter().enumerate() {
        cur[0] = i as u32 + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = u32::from(x != y);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// One opening cluster: its medoid opening and how many games use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpeningCluster {
    pub medoid: Vec<String>,
    pub games: u32,
}

/// Clusters distinct openings (with game counts) deterministically.
/// Input order does not matter: distinct openings are sorted first.
pub fn cluster_openings(distinct: &[(Vec<String>, u32)]) -> Vec<OpeningCluster> {
    let mut sorted: Vec<(Vec<String>, u32)> = distinct.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    sorted.dedup_by(|a, b| {
        if a.0 == b.0 {
            b.1 += a.1;
            true
        } else {
            false
        }
    });
    if sorted.is_empty() {
        return Vec::new();
    }
    let k = sorted.len().min(MAX_CLUSTERS);
    // Init: lexicographically first, then farthest-point (ties keep the
    // lexicographically smallest because iteration is in sorted order).
    let mut medoids: Vec<Vec<String>> = vec![sorted[0].0.clone()];
    while medoids.len() < k {
        let mut best: Option<(&Vec<String>, u32)> = None;
        for (op, _) in &sorted {
            if medoids.contains(op) {
                continue;
            }
            let d = medoids.iter().map(|m| opening_distance(op, m)).min().unwrap_or(0);
            if best.is_none_or(|(_, bd)| d > bd) {
                best = Some((op, d));
            }
        }
        let Some((next, _)) = best else { break };
        medoids.push(next.clone());
    }
    for _ in 0..32 {
        medoids.sort();
        // Assign each distinct opening to its nearest medoid.
        let mut groups: Vec<Vec<usize>> = vec![Vec::new(); medoids.len()];
        for (idx, (op, _)) in sorted.iter().enumerate() {
            let mut best = 0usize;
            let mut best_d = u32::MAX;
            for (mi, m) in medoids.iter().enumerate() {
                let d = opening_distance(op, m);
                if d < best_d {
                    best_d = d;
                    best = mi;
                }
            }
            groups[best].push(idx);
        }
        // Recompute each medoid: weighted-minimum-distance member.
        let mut new_medoids: Vec<Vec<String>> = Vec::new();
        for group in &groups {
            if group.is_empty() {
                continue;
            }
            let mut best_op: Option<&Vec<String>> = None;
            let mut best_cost = u64::MAX;
            for &ci in group {
                let cost: u64 = group
                    .iter()
                    .map(|&oi| opening_distance(&sorted[ci].0, &sorted[oi].0) as u64 * sorted[oi].1 as u64)
                    .sum();
                if cost < best_cost || (cost == best_cost && best_op.is_some_and(|b| sorted[ci].0 < *b)) {
                    best_cost = cost;
                    best_op = Some(&sorted[ci].0);
                }
            }
            if let Some(op) = best_op {
                new_medoids.push(op.clone());
            }
        }
        new_medoids.sort();
        new_medoids.dedup();
        if new_medoids == medoids {
            break;
        }
        medoids = new_medoids;
        if medoids.is_empty() {
            break;
        }
    }
    medoids.sort();
    let mut out: Vec<OpeningCluster> = medoids
        .iter()
        .map(|m| {
            let games = sorted
                .iter()
                .filter(|(op, _)| {
                    medoids.iter().min_by_key(|mm| (opening_distance(op, mm), *mm)).is_some_and(|mm| mm == m)
                })
                .map(|(_, c)| *c)
                .sum();
            OpeningCluster { medoid: m.clone(), games }
        })
        .collect();
    out.sort_by(|a, b| b.games.cmp(&a.games).then_with(|| a.medoid.cmp(&b.medoid)));
    out
}

/// Index of the cluster `opening` belongs to (nearest medoid, first on ties).
/// Used by the exit test; Phase 133's predictor will use it in-match.
#[allow(dead_code)]
pub fn assign_opening(opening: &[String], clusters: &[OpeningCluster]) -> Option<usize> {
    clusters
        .iter()
        .enumerate()
        .min_by_key(|(_, c)| (opening_distance(opening, &c.medoid), c.medoid.clone()))
        .map(|(i, _)| i)
}

// ---------------------------------------------------------------------------
// Aggregated player model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionBucket {
    pub bucket: usize,
    /// [land, air, naval, defence] share in permille (sums to ~1000).
    pub share_permille: [i64; 4],
    pub games_present: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TechStats {
    pub median_tick: Option<u64>,
    pub reached: u32,
    pub games: u32,
}

/// Phase 133: per-opening-cluster prediction histograms (aligned with
/// [`PlayerModel::clusters`] by index).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterPredStats {
    pub games: u32,
    pub t2_hist: [u32; PRED_BINS],
    pub t3_hist: [u32; PRED_BINS],
    pub attack_time_hist: [u32; PRED_BINS],
    /// Counts over [base, expansion, field].
    pub attack_target_counts: [u32; 3],
}

impl Default for ClusterPredStats {
    fn default() -> Self {
        Self {
            games: 0,
            t2_hist: [0; PRED_BINS],
            t3_hist: [0; PRED_BINS],
            attack_time_hist: [0; PRED_BINS],
            attack_target_counts: [0; 3],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerModel {
    pub profile: String,
    pub games: u32,
    /// Sorted replay digests the model was built from.
    pub digests: Vec<String>,
    pub clusters: Vec<OpeningCluster>,
    pub composition: Vec<CompositionBucket>,
    /// Top roles by sampled alive count: (role, count).
    pub favourite_roles: Vec<(String, u64)>,
    pub first_attack_median_tick: Option<u64>,
    pub first_attack_median_size: i64,
    pub first_attack_cmd_median_tick: Option<u64>,
    pub attack_commands_per_game_x10: i64,
    pub enemy_half_share_permille: i64,
    pub tech_t2: TechStats,
    pub tech_t3: TechStats,
    pub tech_exp: TechStats,
    pub first_aa_median_tick: Option<u64>,
    pub no_aa_games: u32,
    pub avg_total_lost_mass: i64,
    pub avg_home_lost_mass: i64,
    pub avg_field_lost_mass: i64,
    pub avg_worst_window_mass: i64,
    pub avg_extractor_lost_mass: i64,
    pub extractor_lost_count: u32,
    pub undefended_extractor_lost: u32,
    pub engineer_lost_mass: i64,
    pub engineer_lost_count: u32,
    pub loss_by_band_avg: [i64; 4],
    /// Phase 133: global prediction histograms over [`PRED_BINS`].
    pub t2_hist: [u32; PRED_BINS],
    pub t3_hist: [u32; PRED_BINS],
    pub attack_time_hist: [u32; PRED_BINS],
    /// Phase 133: first-attack target counts over [base, expansion, field].
    pub attack_target_counts: [u32; 3],
    /// Phase 133: per-cluster prediction histograms, aligned with `clusters`.
    pub cluster_stats: Vec<ClusterPredStats>,
    /// Phase 138: new-faction mechanic use summed over the games, and in how many games
    /// each mechanic (`faction::AiReact` bit order: field, biomass, salvage) was used.
    pub mech_sum: MechFacts,
    pub mech_games: [u32; 3],
}

impl PlayerModel {
    /// Phase 138: the new-faction mechanics this player uses — each one used in at least
    /// half of the model's games (`faction::AiReact` bits; 0 for an FA-only player).
    pub fn mechanics_used(&self) -> u8 {
        use crate::faction::AiReact;
        let mut b = 0;
        for (i, bit) in [AiReact::FIELD, AiReact::BIOMASS, AiReact::SALVAGE].into_iter().enumerate() {
            if self.mech_games[i] > 0 && self.mech_games[i] * 2 >= self.games {
                b |= bit;
            }
        }
        b
    }
}

fn median_sorted(sorted: &[u64]) -> Option<u64> {
    if sorted.is_empty() { None } else { Some(sorted[(sorted.len() - 1) / 2]) }
}

fn tech_stats(values: &[Option<u64>], games: u32) -> TechStats {
    let mut reached_vals: Vec<u64> = values.iter().flatten().copied().collect();
    reached_vals.sort_unstable();
    TechStats { median_tick: median_sorted(&reached_vals), reached: reached_vals.len() as u32, games }
}

/// Builds the aggregated model from per-game facts. Facts are sorted by
/// digest first, so input order never affects the result.
pub fn build_model(profile: &str, facts: &[GameFacts]) -> PlayerModel {
    let mut fs: Vec<&GameFacts> = facts.iter().collect();
    fs.sort_by(|a, b| a.digest.cmp(&b.digest).then_with(|| a.map_id.cmp(&b.map_id)));
    let games = fs.len() as u32;
    let g = games.max(1) as i64;

    let mut distinct_map: BTreeMap<Vec<String>, u32> = BTreeMap::new();
    for f in &fs {
        *distinct_map.entry(f.opening.clone()).or_insert(0) += 1;
    }
    let distinct: Vec<(Vec<String>, u32)> = distinct_map.into_iter().collect();
    let clusters = cluster_openings(&distinct);

    let mut composition = Vec::new();
    for b in 0..MAX_BUCKETS {
        let mut sums = [0i64; 4];
        let mut present = 0u32;
        for f in &fs {
            let v = f.bucket_values[b];
            if f.bucket_samples[b] > 0 {
                present += 1;
                for c in 0..4 {
                    sums[c] += v[c];
                }
            }
        }
        if present == 0 {
            continue;
        }
        let total: i64 = sums.iter().sum();
        let share = if total > 0 {
            let mut s = [0i64; 4];
            for c in 0..4 {
                s[c] = sums[c] * 1000 / total;
            }
            s
        } else {
            [0; 4]
        };
        composition.push(CompositionBucket { bucket: b, share_permille: share, games_present: present });
    }

    let mut role_totals: BTreeMap<String, u64> = BTreeMap::new();
    for f in &fs {
        for (k, v) in &f.role_counts {
            *role_totals.entry(k.clone()).or_insert(0) += v;
        }
    }
    let mut favourite_roles: Vec<(String, u64)> = role_totals.into_iter().collect();
    favourite_roles.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    favourite_roles.truncate(6);

    let mut first_attacks: Vec<u64> = fs.iter().filter_map(|f| f.first_attack_tick).collect();
    first_attacks.sort_unstable();
    let mut first_sizes: Vec<i64> =
        fs.iter().filter(|f| f.first_attack_tick.is_some()).map(|f| f.first_attack_size).collect();
    first_sizes.sort_unstable();
    let first_attack_median_size = if first_sizes.is_empty() { 0 } else { first_sizes[(first_sizes.len() - 1) / 2] };
    let mut first_cmds: Vec<u64> = fs.iter().filter_map(|f| f.first_attack_cmd_tick).collect();
    first_cmds.sort_unstable();
    let mut first_aa: Vec<u64> = fs.iter().filter_map(|f| f.first_aa_tick).collect();
    first_aa.sort_unstable();

    let enemy_sum: i64 = fs.iter().map(|f| f.enemy_half_value_sum).sum();
    let army_sum: i64 = fs.iter().map(|f| f.army_value_sum).sum();

    // Phase 133: prediction histograms, global and per opening cluster.
    let mut t2_hist = [0u32; PRED_BINS];
    let mut t3_hist = [0u32; PRED_BINS];
    let mut attack_time_hist = [0u32; PRED_BINS];
    let mut attack_target_counts = [0u32; 3];
    let mut cluster_stats: Vec<ClusterPredStats> = vec![ClusterPredStats::default(); clusters.len()];
    for f in &fs {
        t2_hist[pred_bin(f.first_t2_tick)] += 1;
        t3_hist[pred_bin(f.first_t3_tick)] += 1;
        attack_time_hist[pred_bin(f.first_attack_tick)] += 1;
        if (ATTACK_TARGET_BASE..=ATTACK_TARGET_FIELD).contains(&f.first_attack_target) {
            attack_target_counts[(f.first_attack_target - 1) as usize] += 1;
        }
        if let Some(ci) = assign_opening(&f.opening, &clusters) {
            let s = &mut cluster_stats[ci];
            s.games += 1;
            s.t2_hist[pred_bin(f.first_t2_tick)] += 1;
            s.t3_hist[pred_bin(f.first_t3_tick)] += 1;
            s.attack_time_hist[pred_bin(f.first_attack_tick)] += 1;
            if (ATTACK_TARGET_BASE..=ATTACK_TARGET_FIELD).contains(&f.first_attack_target) {
                s.attack_target_counts[(f.first_attack_target - 1) as usize] += 1;
            }
        }
    }

    PlayerModel {
        profile: profile.to_string(),
        games,
        digests: fs.iter().map(|f| f.digest.clone()).collect(),
        clusters,
        composition,
        favourite_roles,
        first_attack_median_tick: median_sorted(&first_attacks),
        first_attack_median_size,
        first_attack_cmd_median_tick: median_sorted(&first_cmds),
        attack_commands_per_game_x10: fs.iter().map(|f| f.attack_commands as i64).sum::<i64>() * 10 / g,
        enemy_half_share_permille: if army_sum > 0 { enemy_sum * 1000 / army_sum } else { 0 },
        tech_t2: tech_stats(&fs.iter().map(|f| f.first_t2_tick).collect::<Vec<_>>(), games),
        tech_t3: tech_stats(&fs.iter().map(|f| f.first_t3_tick).collect::<Vec<_>>(), games),
        tech_exp: tech_stats(&fs.iter().map(|f| f.first_experimental_tick).collect::<Vec<_>>(), games),
        first_aa_median_tick: median_sorted(&first_aa),
        no_aa_games: games - first_aa.len() as u32,
        avg_total_lost_mass: fs.iter().map(|f| f.total_lost_mass).sum::<i64>() / g,
        avg_home_lost_mass: fs.iter().map(|f| f.home_lost_mass).sum::<i64>() / g,
        avg_field_lost_mass: fs.iter().map(|f| f.field_lost_mass).sum::<i64>() / g,
        avg_worst_window_mass: fs.iter().map(|f| f.worst_window_mass).sum::<i64>() / g,
        avg_extractor_lost_mass: fs.iter().map(|f| f.extractor_lost_mass).sum::<i64>() / g,
        extractor_lost_count: fs.iter().map(|f| f.extractor_lost_count).sum(),
        undefended_extractor_lost: fs.iter().map(|f| f.undefended_extractor_lost).sum(),
        engineer_lost_mass: fs.iter().map(|f| f.engineer_lost_mass).sum(),
        engineer_lost_count: fs.iter().map(|f| f.engineer_lost_count).sum(),
        loss_by_band_avg: {
            let mut out = [0i64; 4];
            for (i, v) in out.iter_mut().enumerate() {
                *v = fs.iter().map(|f| f.loss_by_band[i]).sum::<i64>() / g;
            }
            out
        },
        t2_hist,
        t3_hist,
        attack_time_hist,
        attack_target_counts,
        cluster_stats,
        mech_sum: fs.iter().fold(MechFacts::default(), |mut a, f| {
            a.add(&f.mech);
            a
        }),
        mech_games: {
            use crate::faction::AiReact;
            let mut g = [0u32; 3];
            for f in &fs {
                for (i, bit) in [AiReact::FIELD, AiReact::BIOMASS, AiReact::SALVAGE].into_iter().enumerate() {
                    g[i] += u32::from(f.mech.bits() & bit != 0);
                }
            }
            g
        },
    }
}

// ---------------------------------------------------------------------------
// Canonical serialization (bit-identical for identical models)
// ---------------------------------------------------------------------------

fn opt_tick(v: Option<u64>) -> String {
    v.map_or_else(|| "none".to_string(), |t| t.to_string())
}

fn parse_opt_tick(s: &str) -> Option<u64> {
    if s == "none" { None } else { s.parse().ok() }
}

impl PlayerModel {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut o = String::new();
        o.push_str(MODEL_MAGIC);
        o.push('\n');
        o.push_str(&format!("profile {}\n", self.profile));
        o.push_str(&format!("games {}\n", self.games));
        o.push_str(&format!("digests {}\n", self.digests.join(",")));
        for c in &self.clusters {
            o.push_str(&format!("cluster {} {}\n", c.medoid.join(">"), c.games));
        }
        for b in &self.composition {
            o.push_str(&format!(
                "composition {} {} {} {} {} {}\n",
                b.bucket,
                b.share_permille[0],
                b.share_permille[1],
                b.share_permille[2],
                b.share_permille[3],
                b.games_present
            ));
        }
        for (role, count) in &self.favourite_roles {
            o.push_str(&format!("role {role} {count}\n"));
        }
        o.push_str(&format!(
            "aggression first={} size={} cmd={} cmds_x10={} enemy_half={}\n",
            opt_tick(self.first_attack_median_tick),
            self.first_attack_median_size,
            opt_tick(self.first_attack_cmd_median_tick),
            self.attack_commands_per_game_x10,
            self.enemy_half_share_permille
        ));
        for (key, t) in [("t2", &self.tech_t2), ("t3", &self.tech_t3), ("exp", &self.tech_exp)] {
            o.push_str(&format!(
                "tech {key} median={} reached={} games={}\n",
                opt_tick(t.median_tick),
                t.reached,
                t.games
            ));
        }
        o.push_str(&format!(
            "first_aa median={} no_aa_games={}\n",
            opt_tick(self.first_aa_median_tick),
            self.no_aa_games
        ));
        let csv = |h: &[u32; PRED_BINS]| h.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        o.push_str(&format!(
            "pred t2={} t3={} attack={} targets={},{},{}\n",
            csv(&self.t2_hist),
            csv(&self.t3_hist),
            csv(&self.attack_time_hist),
            self.attack_target_counts[0],
            self.attack_target_counts[1],
            self.attack_target_counts[2]
        ));
        for (i, s) in self.cluster_stats.iter().enumerate() {
            o.push_str(&format!(
                "cpred {} games={} t2={} t3={} attack={} targets={},{},{}\n",
                i,
                s.games,
                csv(&s.t2_hist),
                csv(&s.t3_hist),
                csv(&s.attack_time_hist),
                s.attack_target_counts[0],
                s.attack_target_counts[1],
                s.attack_target_counts[2]
            ));
        }
        o.push_str(&format!(
            "weak total={} home={} field={} worst_window={} extractor_mass={} extractor_count={} undefended={} engineer_mass={} engineer_count={} band={},{},{},{}\n",
            self.avg_total_lost_mass,
            self.avg_home_lost_mass,
            self.avg_field_lost_mass,
            self.avg_worst_window_mass,
            self.avg_extractor_lost_mass,
            self.extractor_lost_count,
            self.undefended_extractor_lost,
            self.engineer_lost_mass,
            self.engineer_lost_count,
            self.loss_by_band_avg[0],
            self.loss_by_band_avg[1],
            self.loss_by_band_avg[2],
            self.loss_by_band_avg[3]
        ));
        // Phase 138: only written when a new-faction mechanic was seen, so the bytes of a
        // model of FA games (and every replay header holding one) are unchanged.
        if self.mech_sum != MechFacts::default() || self.mech_games != [0; 3] {
            let kvs: Vec<String> = self.mech_sum.fields().iter().map(|(k, v)| format!("{k}={v}")).collect();
            o.push_str(&format!(
                "mech games={},{},{} {}\n",
                self.mech_games[0],
                self.mech_games[1],
                self.mech_games[2],
                kvs.join(" ")
            ));
        }
        o.push_str("end\n");
        o.into_bytes()
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(data).map_err(|_| "nemesis model is not UTF-8".to_string())?;
        let mut lines = text.lines();
        if lines.next() != Some(MODEL_MAGIC) {
            return Err("not a nemesis model (bad magic)".to_string());
        }
        let mut m = PlayerModel {
            profile: String::new(),
            games: 0,
            digests: Vec::new(),
            clusters: Vec::new(),
            composition: Vec::new(),
            favourite_roles: Vec::new(),
            first_attack_median_tick: None,
            first_attack_median_size: 0,
            first_attack_cmd_median_tick: None,
            attack_commands_per_game_x10: 0,
            enemy_half_share_permille: 0,
            tech_t2: TechStats { median_tick: None, reached: 0, games: 0 },
            tech_t3: TechStats { median_tick: None, reached: 0, games: 0 },
            tech_exp: TechStats { median_tick: None, reached: 0, games: 0 },
            first_aa_median_tick: None,
            no_aa_games: 0,
            avg_total_lost_mass: 0,
            avg_home_lost_mass: 0,
            avg_field_lost_mass: 0,
            avg_worst_window_mass: 0,
            avg_extractor_lost_mass: 0,
            extractor_lost_count: 0,
            undefended_extractor_lost: 0,
            engineer_lost_mass: 0,
            engineer_lost_count: 0,
            loss_by_band_avg: [0; 4],
            t2_hist: [0; PRED_BINS],
            t3_hist: [0; PRED_BINS],
            attack_time_hist: [0; PRED_BINS],
            attack_target_counts: [0; 3],
            cluster_stats: Vec::new(),
            mech_sum: MechFacts::default(),
            mech_games: [0; 3],
        };
        let kv = |s: &str, key: &str| -> Option<String> {
            s.split_whitespace().find_map(|p| p.strip_prefix(&format!("{key}=")).map(str::to_string))
        };
        for line in lines {
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("profile") => m.profile = parts.next().unwrap_or("").to_string(),
                Some("games") => m.games = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0),
                Some("digests") => {
                    let d = parts.next().unwrap_or("");
                    m.digests = if d.is_empty() { Vec::new() } else { d.split(',').map(str::to_string).collect() };
                }
                Some("cluster") => {
                    let medoid = parts.next().unwrap_or("");
                    let games: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.clusters.push(OpeningCluster {
                        medoid: if medoid.is_empty() {
                            Vec::new()
                        } else {
                            medoid.split('>').map(str::to_string).collect()
                        },
                        games,
                    });
                }
                Some("composition") => {
                    let v: Vec<i64> = parts.filter_map(|s| s.parse().ok()).collect();
                    if v.len() == 6 {
                        m.composition.push(CompositionBucket {
                            bucket: v[0] as usize,
                            share_permille: [v[1], v[2], v[3], v[4]],
                            games_present: v[5] as u32,
                        });
                    }
                }
                Some("role") => {
                    if let (Some(r), Some(c)) = (parts.next(), parts.next().and_then(|s| s.parse().ok())) {
                        m.favourite_roles.push((r.to_string(), c));
                    }
                }
                Some("aggression") => {
                    m.first_attack_median_tick = kv(line, "first").and_then(|s| parse_opt_tick(&s));
                    m.first_attack_median_size = kv(line, "size").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.first_attack_cmd_median_tick = kv(line, "cmd").and_then(|s| parse_opt_tick(&s));
                    m.attack_commands_per_game_x10 = kv(line, "cmds_x10").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.enemy_half_share_permille = kv(line, "enemy_half").and_then(|s| s.parse().ok()).unwrap_or(0);
                }
                Some("tech") => {
                    let which = parts.next().unwrap_or("");
                    let t = TechStats {
                        median_tick: kv(line, "median").and_then(|s| parse_opt_tick(&s)),
                        reached: kv(line, "reached").and_then(|s| s.parse().ok()).unwrap_or(0),
                        games: kv(line, "games").and_then(|s| s.parse().ok()).unwrap_or(0),
                    };
                    match which {
                        "t2" => m.tech_t2 = t,
                        "t3" => m.tech_t3 = t,
                        _ => m.tech_exp = t,
                    }
                }
                Some("first_aa") => {
                    m.first_aa_median_tick = kv(line, "median").and_then(|s| parse_opt_tick(&s));
                    m.no_aa_games = kv(line, "no_aa_games").and_then(|s| s.parse().ok()).unwrap_or(0);
                }
                Some("pred") => {
                    let parse_hist = |key: &str| -> [u32; PRED_BINS] {
                        let mut h = [0u32; PRED_BINS];
                        if let Some(s) = kv(line, key) {
                            for (i, v) in s.split(',').filter_map(|x| x.parse().ok()).take(PRED_BINS).enumerate() {
                                h[i] = v;
                            }
                        }
                        h
                    };
                    m.t2_hist = parse_hist("t2");
                    m.t3_hist = parse_hist("t3");
                    m.attack_time_hist = parse_hist("attack");
                    if let Some(s) = kv(line, "targets") {
                        for (i, v) in s.split(',').filter_map(|x| x.parse().ok()).take(3).enumerate() {
                            m.attack_target_counts[i] = v;
                        }
                    }
                }
                Some("cpred") => {
                    let idx: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                    let parse_hist = |key: &str| -> [u32; PRED_BINS] {
                        let mut h = [0u32; PRED_BINS];
                        if let Some(s) = kv(line, key) {
                            for (i, v) in s.split(',').filter_map(|x| x.parse().ok()).take(PRED_BINS).enumerate() {
                                h[i] = v;
                            }
                        }
                        h
                    };
                    let mut s = ClusterPredStats {
                        games: kv(line, "games").and_then(|x| x.parse().ok()).unwrap_or(0),
                        t2_hist: parse_hist("t2"),
                        t3_hist: parse_hist("t3"),
                        attack_time_hist: parse_hist("attack"),
                        attack_target_counts: [0; 3],
                    };
                    if let Some(t) = kv(line, "targets") {
                        for (i, v) in t.split(',').filter_map(|x| x.parse().ok()).take(3).enumerate() {
                            s.attack_target_counts[i] = v;
                        }
                    }
                    if m.cluster_stats.len() <= idx {
                        m.cluster_stats.resize(idx + 1, ClusterPredStats::default());
                    }
                    m.cluster_stats[idx] = s;
                }
                Some("weak") => {
                    m.avg_total_lost_mass = kv(line, "total").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.avg_home_lost_mass = kv(line, "home").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.avg_field_lost_mass = kv(line, "field").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.avg_worst_window_mass = kv(line, "worst_window").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.avg_extractor_lost_mass = kv(line, "extractor_mass").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.extractor_lost_count = kv(line, "extractor_count").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.undefended_extractor_lost = kv(line, "undefended").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.engineer_lost_mass = kv(line, "engineer_mass").and_then(|s| s.parse().ok()).unwrap_or(0);
                    m.engineer_lost_count = kv(line, "engineer_count").and_then(|s| s.parse().ok()).unwrap_or(0);
                    if let Some(band) = kv(line, "band") {
                        let v: Vec<i64> = band.split(',').filter_map(|s| s.parse().ok()).collect();
                        if v.len() == 4 {
                            m.loss_by_band_avg = [v[0], v[1], v[2], v[3]];
                        }
                    }
                }
                Some("mech") => {
                    for p in parts {
                        let Some((k, v)) = p.split_once('=') else { continue };
                        if k == "games" {
                            for (i, x) in v.split(',').filter_map(|x| x.parse().ok()).take(3).enumerate() {
                                m.mech_games[i] = x;
                            }
                        } else if let Ok(x) = v.parse() {
                            m.mech_sum.set(k, x);
                        }
                    }
                }
                Some("end") => break,
                _ => {}
            }
        }
        if m.profile.is_empty() {
            return Err("nemesis model has no profile".to_string());
        }
        Ok(m)
    }

    /// Human-readable summary (`farust nemesis show`).
    pub fn format_text(&self) -> String {
        let mmss = |t: Option<u64>| match t {
            Some(t) => crate::controls::fmt_ticks(t),
            None => "never".to_string(),
        };
        let mut o = format!("Nemesis model for {} ({} games, local only)\n", self.profile, self.games);
        o.push_str("Openings:\n");
        if self.clusters.is_empty() {
            o.push_str("  (none)\n");
        }
        for c in &self.clusters {
            let share = (c.games * 100).checked_div(self.games).unwrap_or(0);
            o.push_str(&format!("  {} games ({}%): {}\n", c.games, share, c.medoid.join(" -> ")));
        }
        o.push_str("Composition (land/air/naval/defence permille per 2 min):\n");
        for b in &self.composition {
            o.push_str(&format!(
                "  {:>2}-{:>2} min: {}/{}/{}/{} ({} games)\n",
                b.bucket * 2,
                b.bucket * 2 + 2,
                b.share_permille[0],
                b.share_permille[1],
                b.share_permille[2],
                b.share_permille[3],
                b.games_present
            ));
        }
        if !self.favourite_roles.is_empty() {
            let roles: Vec<String> = self.favourite_roles.iter().map(|(r, c)| format!("{r}={c}")).collect();
            o.push_str(&format!("Favourite roles: {}\n", roles.join(", ")));
        }
        o.push_str(&format!(
            "Aggression: first attack {} (size {} mass), first attack order {}, {:.1} attack orders/game, army in enemy half {} permille\n",
            mmss(self.first_attack_median_tick),
            self.first_attack_median_size,
            mmss(self.first_attack_cmd_median_tick),
            self.attack_commands_per_game_x10 as f64 / 10.0,
            self.enemy_half_share_permille
        ));
        o.push_str(&format!(
            "Tech: T2 {} ({}/{} games), T3 {} ({}/{}), experimental {} ({}/{}), first AA {} (no AA in {} games)\n",
            mmss(self.tech_t2.median_tick),
            self.tech_t2.reached,
            self.tech_t2.games,
            mmss(self.tech_t3.median_tick),
            self.tech_t3.reached,
            self.tech_t3.games,
            mmss(self.tech_exp.median_tick),
            self.tech_exp.reached,
            self.tech_exp.games,
            mmss(self.first_aa_median_tick),
            self.no_aa_games
        ));
        o.push_str(&format!(
            "Weak spots: loses {} mass/game (home {}, field {}), worst 15 s loss {}, extractors lost {} ({} undefended, {} mass/game), engineers lost {} ({} mass)\n",
            self.avg_total_lost_mass,
            self.avg_home_lost_mass,
            self.avg_field_lost_mass,
            self.avg_worst_window_mass,
            self.extractor_lost_count,
            self.undefended_extractor_lost,
            self.avg_extractor_lost_mass,
            self.engineer_lost_count,
            self.engineer_lost_mass
        ));
        o
    }
}

// ---------------------------------------------------------------------------
// Storage: <data>/nemesis/<profile>.txt + <profile>.consent (opt-in marker)
// ---------------------------------------------------------------------------

pub fn nemesis_dir() -> PathBuf {
    crate::savegame::data_dir("nemesis")
}

fn file_stem(profile: &str) -> String {
    profile.to_ascii_lowercase()
}

pub fn model_path_in(dir: &Path, profile: &str) -> PathBuf {
    dir.join(format!("{}.txt", file_stem(profile)))
}

pub fn consent_path_in(dir: &Path, profile: &str) -> PathBuf {
    dir.join(format!("{}.consent", file_stem(profile)))
}

pub fn save_model_in(dir: &Path, model: &PlayerModel) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = model_path_in(dir, &model.profile);
    std::fs::write(&path, model.to_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn load_model_in(dir: &Path, profile: &str) -> Result<Option<PlayerModel>, String> {
    let path = model_path_in(dir, profile);
    if !path.is_file() {
        return Ok(None);
    }
    let data = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    PlayerModel::from_bytes(&data).map(Some)
}

/// Deletes model + opt-in consent + bandit state for `profile`.
/// Returns true if anything existed.
pub fn forget_in(dir: &Path, profile: &str) -> bool {
    let mut existed = false;
    for p in [model_path_in(dir, profile), consent_path_in(dir, profile)] {
        if p.is_file() {
            existed = true;
            let _ = std::fs::remove_file(p);
        }
    }
    // Not `existed || ...`: that skipped the bandit file whenever a model existed.
    let bandit = bandit::forget_bandit_in(dir, profile);
    let micro = micro::forget_micro_in(dir, profile); // Phase 136
    existed || bandit || micro
}

/// Which army of `rep` belongs to `profile`: a unique army named like the
/// profile, else the replay's recorded perspective.
pub fn select_army(rep: &Replay, profile: &str, army_override: Option<ArmyId>) -> Option<ArmyId> {
    if let Some(a) = army_override {
        return (usize::from(a) < rep.header.setups.len()).then_some(a);
    }
    let named: Vec<ArmyId> = rep
        .header
        .setups
        .iter()
        .enumerate()
        .filter(|(_, s)| s.name.eq_ignore_ascii_case(profile))
        .map(|(i, _)| i as ArmyId)
        .collect();
    if named.len() == 1 {
        return named.first().copied();
    }
    crate::achievements::perspective_of(rep).filter(|a| usize::from(*a) < rep.header.setups.len())
}

/// Extracts `profile`'s facts from replay files (unreadable / foreign-rules replays and
/// games the profile's army cannot be found in are skipped and counted). Catalog and map
/// are loaded once per map.
pub fn facts_from_paths(
    profile: &str,
    paths: &[PathBuf],
    game_dir: &Path,
    army_override: Option<ArmyId>,
) -> (Vec<GameFacts>, usize) {
    let mut cache: BTreeMap<String, (Catalog, MapContext)> = BTreeMap::new();
    let mut facts: Vec<GameFacts> = Vec::new();
    let mut skipped = 0usize;
    for path in paths {
        let rep = match Replay::load(path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("nemesis: skipping {}: {e}", path.display());
                skipped += 1;
                continue;
            }
        };
        let Some(army) = select_army(&rep, profile, army_override) else {
            skipped += 1;
            continue;
        };
        if !cache.contains_key(&rep.header.map_id) {
            match crate::achievements::load_for_replay(&rep, game_dir) {
                Ok(cm) => {
                    cache.insert(rep.header.map_id.clone(), cm);
                }
                Err(e) => {
                    eprintln!("nemesis: skipping {}: {e}", path.display());
                    skipped += 1;
                    continue;
                }
            }
        }
        let (cat, map) = cache.get(&rep.header.map_id).expect("cached").clone();
        match extract_game_facts(&rep, cat, &map, army) {
            Ok(f) => facts.push(f),
            Err(e) => {
                eprintln!("nemesis: skipping {}: {e}", path.display());
                skipped += 1;
            }
        }
    }
    (facts, skipped)
}

// ---------------------------------------------------------------------------
// CLI: farust nemesis rebuild|show|forget [PROFILE]
// ---------------------------------------------------------------------------

pub fn cmd_nemesis(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust nemesis rebuild [PROFILE] [--opt-in] [--replays DIR] [--game-dir DIR] [--army N] [REPLAY...]\n\
         \x20      farust nemesis show [PROFILE]\n\
         \x20      farust nemesis forget [PROFILE]\n\
         \x20      farust nemesis plan [PROFILE] [--seed N]  (Phase 134: the bandit's pick vs this human)\n\
         \x20      farust nemesis result [PROFILE] PLAN win|loss|draw [--context KEY]  (Phase 134: between-match learning)";
    let sub = args.get(2).map(String::as_str).ok_or(USAGE)?;
    if sub == "micro" {
        return micro_arena::cmd_micro(args); // Phase 136
    }
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    // Profile selector, as the other profile commands use: first non-flag
    // positional after the subcommand, else the configured player name.
    let mut positional: Vec<String> = Vec::new();
    let mut i = 3;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with("--") {
            i += if matches!(a.as_str(), "--opt-in") { 1 } else { 2 };
            continue;
        }
        positional.push(a.clone());
        i += 1;
    }
    let profile = positional.first().cloned().unwrap_or_else(|| crate::settings::input_settings().player_name);
    if !crate::rendezvous::valid_name(&profile) {
        return Err(format!("'{profile}' is not a valid profile name (1-24 letters, digits, '_', '-', '.')\n{USAGE}"));
    }
    let dir = nemesis_dir();
    match sub {
        "plan" => {
            // Phase 134: what the bandit would play against this human next.
            let model = load_model_in(&dir, &profile)?;
            let context = match &model {
                Some(m) => bandit::context_key(m),
                None => "cx:tx:ax".to_string(),
            };
            let state = bandit::load_bandit_in(&dir, &profile)?;
            let plans: Vec<String> = crate::skirmish_ai::strategy_names().iter().map(|s| s.to_string()).collect();
            let match_seed: u64 = flag("--seed").and_then(|s| s.parse().ok()).unwrap_or(0);
            let seed = state.pick_seed(&context, match_seed);
            let (plan, _) =
                state.pick_robust(&context, &plans, seed).ok_or("nemesis bandit has no plans to pick from")?;
            println!(
                "nemesis plan vs {profile}: {plan} (context {context}, seed {seed:016x}, {} games in this context)",
                state.context_games(&context)
            );
            Ok(())
        }
        "result" => {
            // Phase 134: the between-match bandit update (never inside a match).
            let plan = positional.get(1).cloned().ok_or(USAGE)?;
            crate::skirmish_ai::parse_plan(&plan)?;
            let outcome = match positional.get(2).map(String::as_str) {
                Some("win") => bandit::Outcome::Win,
                Some("loss") => bandit::Outcome::Loss,
                Some("draw") => bandit::Outcome::Draw,
                _ => return Err(USAGE.into()),
            };
            let context = match flag("--context") {
                Some(c) => c,
                None => match load_model_in(&dir, &profile)? {
                    Some(m) => bandit::context_key(&m),
                    None => {
                        return Err(format!(
                            "no nemesis model for {profile} to derive a context from; pass --context KEY\n{USAGE}"
                        ));
                    }
                },
            };
            let mut state = bandit::load_bandit_in(&dir, &profile)?;
            state.record(&context, &plan, outcome);
            let path = bandit::save_bandit_in(&dir, &state)?;
            let s = state.stats(&context, &plan);
            println!(
                "nemesis: recorded {plan} {:?} vs {profile} [{context}] (now {}W/{}L/{}D) -> {}",
                outcome,
                s.wins,
                s.losses,
                s.draws,
                path.display()
            );
            Ok(())
        }
        "show" => match load_model_in(&dir, &profile)? {
            Some(m) => {
                print!("{}", m.format_text());
                let state = bandit::load_bandit_in(&dir, &profile)?;
                print!("{}", state.format_text());
                Ok(())
            }
            None => {
                println!("no nemesis model for {profile} (build one with: farust nemesis rebuild {profile} --opt-in)");
                Ok(())
            }
        },
        "forget" => {
            if forget_in(&dir, &profile) {
                println!("forgot nemesis model for {profile} (model and opt-in consent deleted)");
            } else {
                println!("no nemesis model for {profile}");
            }
            Ok(())
        }
        "rebuild" => {
            let opted_in = has("--opt-in") || consent_path_in(&dir, &profile).is_file();
            if !opted_in {
                return Err(format!(
                    "nemesis is opt-in and local only: re-run with --opt-in to let farust learn from {profile}'s replays\n{USAGE}"
                ));
            }
            let game_dir = flag("--game-dir").map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
            let army_override: Option<ArmyId> = flag("--army")
                .map(|s| s.parse::<ArmyId>().map_err(|_| "bad --army (expected army index)"))
                .transpose()?;
            // Replay files: explicit positionals after the profile, else the
            // profile's replay vault directory, sorted for determinism.
            let mut paths: Vec<PathBuf> = positional.iter().skip(1).map(PathBuf::from).collect();
            if paths.is_empty() {
                let rdir = flag("--replays").map(PathBuf::from).unwrap_or_else(|| crate::savegame::data_dir("replays"));
                if rdir.is_dir() {
                    let mut found: Vec<PathBuf> = std::fs::read_dir(&rdir)
                        .map_err(|e| format!("cannot read {}: {e}", rdir.display()))?
                        .filter_map(|e| e.ok().map(|e| e.path()))
                        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("farust-replay")))
                        .collect();
                    found.sort();
                    paths = found;
                }
            }
            if paths.is_empty() {
                return Err(format!("no replays found for {profile} (pass REPLAY files or --replays DIR)\n{USAGE}"));
            }
            paths.sort();
            let (facts, skipped) = facts_from_paths(&profile, &paths, &game_dir, army_override);
            if facts.is_empty() {
                return Err(format!("no usable replays for {profile} ({skipped} skipped)"));
            }
            let model = build_model(&profile, &facts);
            std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
            if has("--opt-in") {
                std::fs::write(consent_path_in(&dir, &profile), "opt-in\n")
                    .map_err(|e| format!("cannot write consent: {e}"))?;
            }
            let path = save_model_in(&dir, &model)?;
            println!(
                "nemesis: rebuilt model for {profile} from {} games ({} skipped) -> {}",
                model.games,
                skipped,
                path.display()
            );
            print!("{}", model.format_text());
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

pub mod bandit;
pub mod micro;
pub mod micro_arena;
pub mod predict;
pub mod robust;
pub mod session;

#[cfg(test)]
mod faction_tests;
#[cfg(test)]
pub(crate) mod tests;
