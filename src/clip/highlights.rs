//! Phase 109: replay highlight finder (big fights by value destroyed per window,
//! experimental deaths, ACU deaths).
//!
//! Pure, deterministic post-match analysis over [`Replay::resimulate`] — read-only with
//! respect to the simulation, verifies every checkpoint and the final state hash, and
//! produces identical integer-ranked results regardless of worker thread count.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::controls::fmt_ticks;
use crate::jobs::WorkerPool;
use crate::replay::Replay;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Catalog, MapContext, Role, Skirmish, UnitId};
use crate::vault::sim_faction_label;

/// JSON schema tag for `farust highlights --json`.
pub const HIGHLIGHTS_SCHEMA: &str = "farust-highlights-1";

/// Classification of a detected highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HighlightKind {
    AcuDeath,
    ExperimentalDeath,
    BigFight,
}

impl HighlightKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::AcuDeath => "acu_death",
            Self::ExperimentalDeath => "experimental_death",
            Self::BigFight => "big_fight",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AcuDeath => "ACU DEATH",
            Self::ExperimentalDeath => "EXP DEATH",
            Self::BigFight => "BIG FIGHT",
        }
    }
}

/// Tunable parameters for highlight detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightOptions {
    /// Sliding window width in sim ticks (default: 150 ticks = 15 s).
    pub window_ticks: u64,
    /// Spatial clustering radius in meters (default: 95 m).
    pub cluster_radius_m: i64,
    /// Max quiet gap while expanding a peak fight backward/forward (default: 80 ticks = 8 s).
    pub expand_gap_ticks: u64,
    /// Max duration of an expanded fight span before clip padding (default: 450 ticks = 45 s).
    pub max_fight_ticks: u64,
    /// Pre-roll padding before the first death in a normal fight (default: 40 ticks = 4 s).
    pub lead_in_ticks: u64,
    /// Post-roll padding after the last death in a normal fight (default: 40 ticks = 4 s).
    pub lead_out_ticks: u64,
    /// Minimum whole-mass destroyed to qualify as a `BigFight` (default: 300 mass).
    pub min_mass: i64,
    /// Maximum highlights to return (`0` = unlimited; default: 10).
    pub top: usize,
    /// Simulation worker threads for `Replay::resimulate`.
    pub threads: usize,
}

impl Default for HighlightOptions {
    fn default() -> Self {
        Self {
            window_ticks: 15 * TICK_HZ,
            cluster_radius_m: 95,
            expand_gap_ticks: 8 * TICK_HZ,
            max_fight_ticks: 45 * TICK_HZ,
            lead_in_ticks: 4 * TICK_HZ,
            lead_out_ticks: 4 * TICK_HZ,
            min_mass: 300,
            top: 10,
            threads: 1,
        }
    }
}

/// One combat death observed from the simulation state diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeathEvent {
    pub tick: u64,
    /// World `(x, z)` in milli.
    pub pos: (i64, i64),
    /// Blueprint mass cost in milli (`SCALE = 1000`).
    pub mass_milli: i64,
    pub victim_army: ArmyId,
    pub killer_army: Option<ArmyId>,
    pub role: Role,
    pub tier: u8,
    pub type_id: String,
    pub unit_name: String,
}

impl DeathEvent {
    #[inline]
    pub fn is_acu(&self) -> bool {
        self.role == Role::Commander
    }

    #[inline]
    pub fn is_experimental(&self) -> bool {
        self.role == Role::Experimental || self.tier >= 4
    }
}

/// One ranked highlight with a clip time range, map focus, and combat waypoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    /// 1-based rank after sorting by score descending.
    pub rank: usize,
    pub kind: HighlightKind,
    /// Deterministic ranking score.
    pub score: u64,
    /// Recommended clip start tick (includes pre-roll padding).
    pub from_tick: u64,
    /// Recommended clip end tick (includes post-roll padding).
    pub to_tick: u64,
    /// Peak intensity tick (or the ACU / Experimental death tick).
    pub peak_tick: u64,
    /// First combat death tick in this highlight.
    pub action_start_tick: u64,
    /// Last combat death tick in this highlight.
    pub action_end_tick: u64,
    /// Mass-weighted world focus `(x, z)` in milli.
    pub focus: (i64, i64),
    /// Spatial spread radius in meters (useful for camera framing).
    pub radius_m: i64,
    /// Total whole mass destroyed in this highlight.
    pub mass_destroyed: i64,
    /// Total units/structures destroyed in this highlight.
    pub units_destroyed: u32,
    pub armies_involved: Vec<ArmyId>,
    pub notable_deaths: Vec<String>,
    pub summary: String,
    /// Mass-weighted combat centroids sampled across the fight `(tick, x_milli, z_milli)`.
    pub waypoints: Vec<(u64, i64, i64)>,
}

/// Full highlight-finder result for one verified replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightReport {
    pub map_id: String,
    pub duration_ticks: u64,
    pub final_hash: u64,
    pub total_deaths: usize,
    pub total_mass_destroyed: i64,
    pub highlights: Vec<Highlight>,
}

// ---------------------------------------------------------------------------
// Read-only replay death collector
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct PrevUnit {
    army: ArmyId,
    role: Role,
    tier: u8,
    pos: (i64, i64),
    cost_mass: i64,
    type_id: String,
    unit_name: String,
    last_hit_by_unit: Option<UnitId>,
}

struct DeathCollector {
    prev_units: BTreeMap<UnitId, PrevUnit>,
    prev_kills: Vec<u32>,
    prev_units_lost: Vec<u32>,
    prev_defeated: Vec<bool>,
    primed: bool,
    deaths: Vec<DeathEvent>,
}

impl DeathCollector {
    fn new(n_armies: usize) -> Self {
        Self {
            prev_units: BTreeMap::new(),
            prev_kills: vec![0; n_armies],
            prev_units_lost: vec![0; n_armies],
            prev_defeated: vec![false; n_armies],
            primed: false,
            deaths: Vec::new(),
        }
    }

    fn observe(&mut self, world: &Skirmish) {
        let tick = world.tick();
        let n = world.armies().len();
        let mut next_units: BTreeMap<UnitId, PrevUnit> = BTreeMap::new();
        for u in world.units().filter(|u| u.alive) {
            let ut = world.catalog().get(&u.type_id);
            let cost_mass = ut.map_or(0, |t| t.cost_mass);
            let unit_name =
                ut.map(|t| t.name.as_str()).filter(|s| !s.is_empty()).unwrap_or(u.type_id.as_str()).to_string();
            next_units.insert(
                u.id,
                PrevUnit {
                    army: u.army,
                    role: u.role,
                    tier: u.tier,
                    pos: (u.pos.x, u.pos.y),
                    cost_mass,
                    type_id: u.type_id.clone(),
                    unit_name,
                    last_hit_by_unit: u.last_hit_by_unit(),
                },
            );
        }

        if self.primed && tick > 0 {
            let mut kills_delta = vec![0u32; n];
            let mut lost_delta = vec![0u32; n];
            let mut newly_defeated = vec![false; n];
            for (ai, a) in world.armies().iter().enumerate() {
                if ai < self.prev_kills.len() {
                    kills_delta[ai] = a.kills.saturating_sub(self.prev_kills[ai]);
                    lost_delta[ai] = a.units_lost.saturating_sub(self.prev_units_lost[ai]);
                    newly_defeated[ai] = a.defeated && !self.prev_defeated[ai];
                }
            }

            for (&uid, prev) in &self.prev_units {
                if next_units.contains_key(&uid) {
                    continue;
                }
                let vi = usize::from(prev.army);
                if vi >= n || lost_delta[vi] == 0 {
                    continue;
                }
                // Skip auto-destroyed non-commander structures/units from army defeat wipe.
                if newly_defeated[vi] && prev.role != Role::Commander {
                    continue;
                }
                let mut killer: Option<ArmyId> = prev
                    .last_hit_by_unit
                    .and_then(|kid| {
                        next_units.get(&kid).map(|u| u.army).or_else(|| self.prev_units.get(&kid).map(|u| u.army))
                    })
                    .filter(|&ka| ka != prev.army && world.are_enemies(ka, prev.army));
                if killer.is_none() {
                    killer = (0..n)
                        .filter(|&ai| kills_delta[ai] > 0 && world.are_enemies(ai as ArmyId, prev.army))
                        .max_by_key(|&ai| (kills_delta[ai], std::cmp::Reverse(ai)))
                        .map(|ai| ai as ArmyId);
                }

                self.deaths.push(DeathEvent {
                    tick,
                    pos: prev.pos,
                    mass_milli: prev.cost_mass.max(0),
                    victim_army: prev.army,
                    killer_army: killer,
                    role: prev.role,
                    tier: prev.tier,
                    type_id: prev.type_id.clone(),
                    unit_name: prev.unit_name.clone(),
                });
            }
        }

        self.prev_units = next_units;
        self.prev_kills = world.armies().iter().map(|a| a.kills).collect();
        self.prev_units_lost = world.armies().iter().map(|a| a.units_lost).collect();
        self.prev_defeated = world.armies().iter().map(|a| a.defeated).collect();
        self.primed = true;
    }
}

/// Re-simulates `replay` via [`Replay::resimulate`] (verifying all checkpoints and the final
/// hash) and returns every combat [`DeathEvent`] in chronological order along with the
/// verified final state hash.
pub fn collect_replay_deaths(
    replay: &Replay,
    catalog: Catalog,
    map: &MapContext,
    threads: usize,
) -> Result<(Vec<DeathEvent>, u64), String> {
    let pool = (threads > 1).then(|| Arc::new(WorkerPool::new(threads)));
    let mut collector = DeathCollector::new(replay.header.setups.len());
    let (_, verify) = replay.resimulate(catalog, map, pool, &mut |w| collector.observe(w))?;
    Ok((collector.deaths, verify.final_hash))
}

/// Re-simulates `replay` (verifying checkpoints & final hash) and detects ranked highlights.
pub fn find_highlights(
    replay: &Replay,
    catalog: Catalog,
    map: &MapContext,
    opts: &HighlightOptions,
) -> Result<HighlightReport, String> {
    let (deaths, final_hash) = collect_replay_deaths(replay, catalog, map, opts.threads)?;
    let army_labels: Vec<String> =
        replay.header.setups.iter().map(|s| format!("{} ({})", s.name, sim_faction_label(s.faction))).collect();
    let total_mass_destroyed: i64 = deaths.iter().map(|d| d.mass_milli).sum::<i64>() / SCALE;
    let highlights = detect_highlights(&deaths, replay.final_tick, &army_labels, opts);
    Ok(HighlightReport {
        map_id: replay.header.map_id.clone(),
        duration_ticks: replay.final_tick,
        final_hash,
        total_deaths: deaths.len(),
        total_mass_destroyed,
        highlights,
    })
}

// ---------------------------------------------------------------------------
// Pure highlight detector (sliding window + spatial clustering + death-set NMS)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SpatialBucket {
    indices: Vec<usize>,
    wx: i128,
    wz: i128,
    wsum: i128,
    mass_milli: i64,
    has_acu: bool,
    exp_count: u32,
}

impl SpatialBucket {
    fn new(idx: usize, d: &DeathEvent) -> Self {
        let w = (d.mass_milli.max(SCALE)) as i128;
        Self {
            indices: vec![idx],
            wx: (d.pos.0 as i128) * w,
            wz: (d.pos.1 as i128) * w,
            wsum: w,
            mass_milli: d.mass_milli,
            has_acu: d.is_acu(),
            exp_count: u32::from(d.is_experimental()),
        }
    }

    fn centroid(&self) -> (i64, i64) {
        if self.wsum <= 0 { (0, 0) } else { ((self.wx / self.wsum) as i64, (self.wz / self.wsum) as i64) }
    }

    fn add(&mut self, idx: usize, d: &DeathEvent) {
        let w = (d.mass_milli.max(SCALE)) as i128;
        self.indices.push(idx);
        self.wx += (d.pos.0 as i128) * w;
        self.wz += (d.pos.1 as i128) * w;
        self.wsum += w;
        self.mass_milli += d.mass_milli;
        if d.is_acu() {
            self.has_acu = true;
        }
        if d.is_experimental() {
            self.exp_count += 1;
        }
    }
}

struct Candidate {
    indices: Vec<usize>,
    centroid: (i64, i64),
    mass_milli: i64,
    score: u64,
    earliest_tick: u64,
    anchor_idx: usize,
}

#[inline]
fn dist_sq_milli(a: (i64, i64), b: (i64, i64)) -> i128 {
    let dx = (a.0 - b.0) as i128;
    let dz = (a.1 - b.1) as i128;
    dx * dx + dz * dz
}

fn score_cluster(mass_milli: i64, has_acu: bool, exp_count: u32) -> (HighlightKind, u64) {
    let whole_mass = (mass_milli.max(0) / SCALE) as u64;
    if has_acu {
        (HighlightKind::AcuDeath, 100_000_u64.saturating_add(whole_mass))
    } else if exp_count > 0 {
        let bonus = 50_000_u64.saturating_add(u64::from(exp_count).saturating_mul(10_000));
        (HighlightKind::ExperimentalDeath, bonus.saturating_add(whole_mass))
    } else {
        (HighlightKind::BigFight, whole_mass)
    }
}

/// Pure, deterministic highlight detection from a chronological combat death log.
pub fn detect_highlights(
    deaths: &[DeathEvent],
    final_tick: u64,
    army_labels: &[String],
    opts: &HighlightOptions,
) -> Vec<Highlight> {
    if deaths.is_empty() {
        return Vec::new();
    }

    // Work on an index order sorted canonically by (tick, pos, victim_army, type_id).
    let mut order: Vec<usize> = (0..deaths.len()).collect();
    order.sort_by(|&a, &b| {
        let (da, db) = (&deaths[a], &deaths[b]);
        da.tick
            .cmp(&db.tick)
            .then_with(|| da.pos.cmp(&db.pos))
            .then_with(|| da.victim_army.cmp(&db.victim_army))
            .then_with(|| da.type_id.cmp(&db.type_id))
            .then_with(|| a.cmp(&b))
    });
    let sorted: Vec<&DeathEvent> = order.iter().map(|&i| &deaths[i]).collect();

    let win = opts.window_ticks.max(1);
    let rad_milli = opts.cluster_radius_m.max(10) * SCALE;
    let rad_sq = (rad_milli as i128) * (rad_milli as i128);
    // Slightly larger radius for expansion around the peak centroid so moving fronts stay captured.
    let expand_rad_milli = (opts.cluster_radius_m.max(10) * 5 / 4) * SCALE;
    let expand_rad_sq = (expand_rad_milli as i128) * (expand_rad_milli as i128);
    let min_mass_milli = opts.min_mass.max(1) * SCALE;

    // 1. Generate candidate spatial-temporal windows for every distinct starting death tick.
    let mut candidates: Vec<Candidate> = Vec::new();
    let n = sorted.len();
    let mut i = 0usize;
    while i < n {
        let t0 = sorted[i].tick;
        let t_end = t0.saturating_add(win);
        let mut j = i;
        while j < n && sorted[j].tick <= t_end {
            j += 1;
        }
        // Group deaths in [i..j) spatially into buckets.
        let mut buckets: Vec<SpatialBucket> = Vec::new();
        for (k, d) in sorted.iter().enumerate().take(j).skip(i) {
            let mut best: Option<(usize, i128)> = None;
            for (bi, b) in buckets.iter().enumerate() {
                let d2 = dist_sq_milli(d.pos, b.centroid());
                if d2 <= rad_sq && best.is_none_or(|(_, bd)| d2 < bd) {
                    best = Some((bi, d2));
                }
            }
            if let Some((bi, _)) = best {
                buckets[bi].add(k, d);
            } else {
                buckets.push(SpatialBucket::new(k, d));
            }
        }
        for b in buckets {
            if b.has_acu || b.exp_count > 0 || b.mass_milli >= min_mass_milli {
                let (_, score) = score_cluster(b.mass_milli, b.has_acu, b.exp_count);
                let earliest_tick = sorted[b.indices[0]].tick;
                let anchor_idx = b.indices[0];
                let centroid = b.centroid();
                candidates.push(Candidate {
                    indices: b.indices,
                    centroid,
                    mass_milli: b.mass_milli,
                    score,
                    earliest_tick,
                    anchor_idx,
                });
            }
        }
        // Advance to the next distinct tick.
        while i < n && sorted[i].tick == t0 {
            i += 1;
        }
    }

    // Guarantee a centered candidate around every ACU and Experimental death even if isolated.
    for (k, d) in sorted.iter().enumerate() {
        if !d.is_acu() && !d.is_experimental() {
            continue;
        }
        let half = win / 2;
        let t_lo = d.tick.saturating_sub(half);
        let t_hi = d.tick.saturating_add(half);
        let mut b = SpatialBucket::new(k, d);
        for (m, other) in sorted.iter().enumerate() {
            if m == k || other.tick < t_lo || other.tick > t_hi {
                continue;
            }
            if dist_sq_milli(other.pos, d.pos) <= rad_sq {
                b.add(m, other);
            }
        }
        b.indices.sort_unstable();
        let (_, score) = score_cluster(b.mass_milli, b.has_acu, b.exp_count);
        let earliest_tick = sorted[b.indices[0]].tick;
        candidates.push(Candidate {
            indices: b.indices,
            centroid: d.pos,
            mass_milli: b.mass_milli,
            score,
            earliest_tick,
            anchor_idx: k,
        });
    }

    // 2. Sort candidates by score DESC, mass DESC, earliest tick ASC, anchor ASC.
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.mass_milli.cmp(&a.mass_milli))
            .then_with(|| a.earliest_tick.cmp(&b.earliest_tick))
            .then_with(|| a.anchor_idx.cmp(&b.anchor_idx))
    });

    // 3. Greedy Non-Maximum Suppression over the death set + bounded fight expansion.
    let mut claimed = vec![false; n];
    let mut highlights: Vec<Highlight> = Vec::new();

    for cand in candidates {
        let mut unclaimed_indices: Vec<usize> = Vec::new();
        let mut unclaimed_mass: i64 = 0;
        let mut has_unclaimed_special = false;
        for &idx in &cand.indices {
            if !claimed[idx] {
                unclaimed_indices.push(idx);
                unclaimed_mass += sorted[idx].mass_milli;
                if sorted[idx].is_acu() || sorted[idx].is_experimental() {
                    has_unclaimed_special = true;
                }
            }
        }
        if unclaimed_indices.is_empty() {
            continue;
        }
        if !has_unclaimed_special {
            if unclaimed_mass < min_mass_milli {
                continue;
            }
            // Skip if > 50% of this window's mass was already captured by a higher-ranked highlight.
            if unclaimed_mass.saturating_mul(2) < cand.mass_milli {
                continue;
            }
        }

        // Expand backward & forward along the sorted death list within expand_gap_ticks and
        // expand_rad_sq of the peak centroid, capped at max_fight_ticks.
        let mut member_set: BTreeSet<usize> = unclaimed_indices.iter().copied().collect();
        let mut span_start = sorted[*member_set.first().unwrap()].tick;
        let mut span_end = sorted[*member_set.last().unwrap()].tick;
        let peak_center = cand.centroid;
        let max_span = opts.max_fight_ticks.max(win);

        // First absorb any unclaimed deaths already inside [span_start, span_end] near peak_center.
        for (k, d) in sorted.iter().enumerate() {
            if d.tick < span_start {
                continue;
            }
            if d.tick > span_end {
                break;
            }
            if !claimed[k] && dist_sq_milli(d.pos, peak_center) <= expand_rad_sq {
                member_set.insert(k);
            }
        }

        // Walk backward from the earliest member.
        let mut back = *member_set.first().unwrap();
        while back > 0 {
            back -= 1;
            let d = sorted[back];
            if span_start.saturating_sub(d.tick) > opts.expand_gap_ticks {
                break;
            }
            if span_end.saturating_sub(d.tick) > max_span {
                break;
            }
            if !claimed[back] && dist_sq_milli(d.pos, peak_center) <= expand_rad_sq {
                member_set.insert(back);
                span_start = d.tick;
            }
        }

        // Walk forward from the latest member.
        let mut fwd = *member_set.last().unwrap() + 1;
        while fwd < n {
            let d = sorted[fwd];
            if d.tick.saturating_sub(span_end) > opts.expand_gap_ticks {
                break;
            }
            if d.tick.saturating_sub(span_start) > max_span {
                break;
            }
            if !claimed[fwd] && dist_sq_milli(d.pos, peak_center) <= expand_rad_sq {
                member_set.insert(fwd);
                span_end = d.tick;
            }
            fwd += 1;
        }

        for &idx in &member_set {
            claimed[idx] = true;
        }

        highlights.push(build_highlight(&member_set, &sorted, final_tick, army_labels, opts));
    }

    // 4. Final deterministic ranking and truncation.
    highlights.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.mass_destroyed.cmp(&a.mass_destroyed))
            .then_with(|| a.from_tick.cmp(&b.from_tick))
            .then_with(|| a.focus.cmp(&b.focus))
    });
    if opts.top > 0 {
        highlights.truncate(opts.top);
    }
    for (idx, h) in highlights.iter_mut().enumerate() {
        h.rank = idx + 1;
    }
    highlights
}

fn build_highlight(
    members: &BTreeSet<usize>,
    sorted: &[&DeathEvent],
    final_tick: u64,
    army_labels: &[String],
    opts: &HighlightOptions,
) -> Highlight {
    let mut wx: i128 = 0;
    let mut wz: i128 = 0;
    let mut wsum: i128 = 0;
    let mut total_mass_milli: i64 = 0;
    let mut armies: BTreeSet<ArmyId> = BTreeSet::new();
    let mut notable: Vec<String> = Vec::new();
    let mut has_acu = false;
    let mut exp_count = 0u32;
    let mut special_peak: Option<u64> = None;
    let mut mass_by_tick: BTreeMap<u64, i64> = BTreeMap::new();
    // 2-second buckets for camera waypoints.
    let mut buckets: BTreeMap<u64, (i128, i128, i128)> = BTreeMap::new();

    let action_start_tick = sorted[*members.first().unwrap()].tick;
    let action_end_tick = sorted[*members.last().unwrap()].tick;

    for &idx in members {
        let d = sorted[idx];
        let w = d.mass_milli.max(SCALE) as i128;
        wx += (d.pos.0 as i128) * w;
        wz += (d.pos.1 as i128) * w;
        wsum += w;
        total_mass_milli += d.mass_milli;
        armies.insert(d.victim_army);
        if let Some(ka) = d.killer_army {
            armies.insert(ka);
        }
        *mass_by_tick.entry(d.tick).or_insert(0) += d.mass_milli;

        let bkey = (d.tick / (2 * TICK_HZ)) * (2 * TICK_HZ);
        let be = buckets.entry(bkey).or_insert((0, 0, 0));
        be.0 += (d.pos.0 as i128) * w;
        be.1 += (d.pos.1 as i128) * w;
        be.2 += w;

        let who =
            army_labels.get(usize::from(d.victim_army)).cloned().unwrap_or_else(|| format!("Army {}", d.victim_army));
        if d.is_acu() {
            has_acu = true;
            special_peak = Some(d.tick);
            notable.push(format!("{who} ACU destroyed"));
        } else if d.is_experimental() {
            exp_count += 1;
            special_peak.get_or_insert(d.tick);
            notable.push(format!("{who} {} destroyed", d.unit_name));
        }
    }

    let focus = if wsum > 0 { ((wx / wsum) as i64, (wz / wsum) as i64) } else { (0, 0) };
    let mut dists_m: Vec<i64> = members
        .iter()
        .map(|&idx| {
            let d2 = dist_sq_milli(sorted[idx].pos, focus);
            ((d2 as f64).sqrt() / SCALE as f64).round() as i64
        })
        .collect();
    dists_m.sort_unstable();
    let p85 = dists_m.get((dists_m.len() * 85) / 100).copied().unwrap_or(40);
    let radius_m = p85.clamp(25, 160);

    let peak_tick = special_peak.unwrap_or_else(|| {
        mass_by_tick.into_iter().max_by_key(|&(t, m)| (m, std::cmp::Reverse(t))).map_or(action_start_tick, |(t, _)| t)
    });

    let (kind, score) = score_cluster(total_mass_milli, has_acu, exp_count);
    let (lead_in, lead_out) = match kind {
        HighlightKind::AcuDeath | HighlightKind::ExperimentalDeath => {
            (opts.lead_in_ticks.max(8 * TICK_HZ), opts.lead_out_ticks.max(6 * TICK_HZ))
        }
        HighlightKind::BigFight => (opts.lead_in_ticks, opts.lead_out_ticks),
    };
    let from_tick = action_start_tick.saturating_sub(lead_in);
    let upper = final_tick.max(action_end_tick);
    let to_tick = action_end_tick.saturating_add(lead_out).min(upper).max(from_tick.saturating_add(TICK_HZ));
    let mass_destroyed = total_mass_milli / SCALE;
    let units_destroyed = members.len() as u32;

    let waypoints: Vec<(u64, i64, i64)> =
        buckets.into_iter().map(|(t, (bx, bz, bw))| (t, (bx / bw) as i64, (bz / bw) as i64)).collect();

    let summary = match kind {
        HighlightKind::AcuDeath => {
            let headline = notable.first().map(String::as_str).unwrap_or("ACU destroyed");
            format!("{headline} ({mass_destroyed} mass, {units_destroyed} units)")
        }
        HighlightKind::ExperimentalDeath => {
            let headline = notable.first().map(String::as_str).unwrap_or("Experimental destroyed");
            format!("{headline} ({mass_destroyed} mass, {units_destroyed} units)")
        }
        HighlightKind::BigFight => {
            format!("Major battle: {mass_destroyed} mass destroyed ({units_destroyed} units)")
        }
    };

    Highlight {
        rank: 0,
        kind,
        score,
        from_tick,
        to_tick,
        peak_tick,
        action_start_tick,
        action_end_tick,
        focus,
        radius_m,
        mass_destroyed,
        units_destroyed,
        armies_involved: armies.into_iter().collect(),
        notable_deaths: notable,
        summary,
        waypoints,
    }
}

// ---------------------------------------------------------------------------
// Text and JSON formatting
// ---------------------------------------------------------------------------

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn format_highlights_text(report: &HighlightReport, replay_hint: &str, clip_links: Option<&[String]>) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Highlights for {} (duration {}, hash {:016x}, {} combat deaths, {} mass destroyed):\n",
        report.map_id,
        fmt_ticks(report.duration_ticks),
        report.final_hash,
        report.total_deaths,
        report.total_mass_destroyed
    ));
    if report.highlights.is_empty() {
        out.push_str("  No highlights found above threshold.\n");
        return out;
    }
    for (i, h) in report.highlights.iter().enumerate() {
        let fx = h.focus.0 as f64 / SCALE as f64;
        let fz = h.focus.1 as f64 / SCALE as f64;
        out.push_str(&format!(
            "  #{:<2} [{:<9}] {}..{} (peak {}) | {:>6} mass | {:>3} kills | @({:.0},{:.0}) r{}m | {}\n",
            h.rank,
            h.kind.label(),
            fmt_ticks(h.from_tick),
            fmt_ticks(h.to_tick),
            fmt_ticks(h.peak_tick),
            h.mass_destroyed,
            h.units_destroyed,
            fx,
            fz,
            h.radius_m,
            h.summary,
        ));
        if let Some(link) = clip_links.and_then(|l| l.get(i)) {
            out.push_str(&format!("      link: {link}\n"));
        }
    }
    if let Some(top) = report.highlights.first() {
        let from_s = top.from_tick as f64 / TICK_HZ as f64;
        let to_s = top.to_tick as f64 / TICK_HZ as f64;
        out.push_str(&format!(
            "Render #1: farust clip {replay_hint} --from {from_s:.1} --to {to_s:.1} --camera follow-fight --out clip_01\n"
        ));
    }
    out
}

pub fn format_highlights_json(report: &HighlightReport, clip_links: Option<&[String]>) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str(&format!(
        "{{\"schema\":\"{HIGHLIGHTS_SCHEMA}\",\"map_id\":\"{}\",\"duration_ticks\":{},\"final_hash\":\"{:016x}\",\"total_deaths\":{},\"total_mass_destroyed\":{},\"highlights\":[",
        json_escape(&report.map_id),
        report.duration_ticks,
        report.final_hash,
        report.total_deaths,
        report.total_mass_destroyed,
    ));
    for (i, h) in report.highlights.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let armies: String = h.armies_involved.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(",");
        let notable: String =
            h.notable_deaths.iter().map(|s| format!("\"{}\"", json_escape(s))).collect::<Vec<_>>().join(",");
        let link_field = match clip_links.and_then(|l| l.get(i)) {
            Some(l) => format!(",\"clip_link\":\"{}\"", json_escape(l)),
            None => String::new(),
        };
        out.push_str(&format!(
            "{{\"rank\":{},\"kind\":\"{}\",\"score\":{},\"from_tick\":{},\"to_tick\":{},\"from_secs\":{:.1},\"to_secs\":{:.1},\"peak_tick\":{},\"action_start_tick\":{},\"action_end_tick\":{},\"focus_m\":[{:.1},{:.1}],\"radius_m\":{},\"mass_destroyed\":{},\"units_destroyed\":{},\"armies\":[{armies}],\"notable\":[{notable}],\"summary\":\"{}\"{link_field}}}",
            h.rank,
            h.kind.key(),
            h.score,
            h.from_tick,
            h.to_tick,
            h.from_tick as f64 / TICK_HZ as f64,
            h.to_tick as f64 / TICK_HZ as f64,
            h.peak_tick,
            h.action_start_tick,
            h.action_end_tick,
            h.focus.0 as f64 / SCALE as f64,
            h.focus.1 as f64 / SCALE as f64,
            h.radius_m,
            h.mass_destroyed,
            h.units_destroyed,
            json_escape(&h.summary),
        ));
    }
    out.push_str("]}");
    out
}
