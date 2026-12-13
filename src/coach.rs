//! Phase 105: AI coach & post-game analysis.
//!
//! Pure, deterministic post-match analysis of a verified [`Replay`]. Everything here is
//! read-only with respect to the simulation: the replay is re-simulated via
//! [`Replay::resimulate`] (verifying every checkpoint and final hash; legacy-rules and
//! tampered replays are refused cleanly), and an optional Hard AI mirror reference is run
//! on the same map, start spots, factions and seed. Same report on 1 thread and N threads,
//! byte-identical when serialized to JSON.
//!
//! Per-player report contents:
//! - Mass / energy income, spend, storage and army-value curves against the Hard AI
//!   reference (`EcoSample`, `ReferenceMeta`).
//! - Idle factory and idle engineer intervals with unit id, type, world position and exact
//!   `[start_tick, end_tick]` spans.
//! - Resource overflow, unspent-mass float and mass/energy stall intervals.
//! - Army value trades clustered into battlefield engagements with mass lost/killed,
//!   efficiency %, verdict and centroid position.
//! - Build-order timeline and key tech timings (first extractor, first factory, T2, T3,
//!   first experimental) compared with the reference.
//! - Prioritised findings list ("top leaks") ranked by severity and estimated mass impact,
//!   each carrying a timestamp and world coordinate to jump straight into the replay.
//!
//! Thresholds are data-driven (`data/coach/thresholds.ini`, compiled in via `include_str!`
//! and overridable with `--thresholds FILE`). All user-facing wording resolves through
//! [`crate::loc`].

pub mod suite;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::controls::fmt_ticks;
use crate::jobs::WorkerPool;
use crate::replay::Replay;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Catalog, GameResult, MapContext, RULES_VERSION, Role, Skirmish, UnitId, UnitOrder};
use crate::skirmish_ai::{Difficulty, ScriptedAi};
use crate::stats::spent_and_waste;

/// Built-in data-driven thresholds (`data/coach/thresholds.ini`).
pub const DEFAULT_THRESHOLDS_SRC: &str = include_str!("../data/coach/thresholds.ini");

/// JSON schema version for `farust coach --json`.
pub const REPORT_SCHEMA: &str = "farust-coach-1";

// ---------------------------------------------------------------------------
// Data-driven thresholds
// ---------------------------------------------------------------------------

/// All tunable coach detection thresholds, parsed from `data/coach/thresholds.ini`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoachThresholds {
    pub sample_interval_ticks: u64,

    pub idle_factory_min_ticks: u64,
    pub idle_factory_gap_ticks: u64,
    pub idle_factory_high_ticks: u64,

    pub idle_engineer_min_ticks: u64,
    pub idle_engineer_gap_ticks: u64,
    pub idle_engineer_high_ticks: u64,

    pub mass_overflow_min_ticks: u64,
    pub mass_overflow_gap_ticks: u64,
    pub mass_overflow_bridge_pct: i64,
    pub mass_overflow_min_wasted: i64,
    pub mass_overflow_high_ticks: u64,
    pub mass_overflow_high_wasted: i64,

    pub energy_overflow_min_ticks: u64,
    pub energy_overflow_gap_ticks: u64,
    pub energy_overflow_bridge_pct: i64,
    pub energy_overflow_min_wasted: i64,
    pub energy_overflow_high_ticks: u64,

    pub unspent_mass_min_ticks: u64,
    pub unspent_mass_storage_pct: i64,
    pub unspent_mass_min_stored: i64,
    pub unspent_mass_max_spend_pct: i64,

    pub mass_stall_min_ticks: u64,
    pub mass_stall_storage_pct: i64,
    pub mass_stall_demand_pct: i64,
    pub mass_stall_gap_ticks: u64,

    pub energy_stall_min_ticks: u64,
    pub energy_stall_storage_pct: i64,
    pub energy_stall_demand_pct: i64,
    pub energy_stall_gap_ticks: u64,

    pub engagement_gap_ticks: u64,
    pub engagement_radius_m: i64,
    pub engagement_min_mass: i64,
    pub bad_trade_min_loss: i64,
    pub bad_trade_min_deficit: i64,
    pub bad_trade_max_eff_pct: i64,
    pub bad_trade_high_deficit: i64,

    pub eco_behind_start_tick: u64,
    pub eco_behind_min_ticks: u64,
    pub eco_behind_pct: i64,
    pub eco_behind_min_ref_mass_s: i64,

    pub top_leaks_count: usize,
    pub reference_max_ticks: u64,
}

impl Default for CoachThresholds {
    fn default() -> Self {
        Self::parse(DEFAULT_THRESHOLDS_SRC).expect("built-in data/coach/thresholds.ini parses")
    }
}

impl CoachThresholds {
    /// Parses a `key = value` thresholds file (line-numbered errors, rejects unknown keys).
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut t = Self {
            sample_interval_ticks: 50,
            idle_factory_min_ticks: 600,
            idle_factory_gap_ticks: 10,
            idle_factory_high_ticks: 1000,
            idle_engineer_min_ticks: 450,
            idle_engineer_gap_ticks: 10,
            idle_engineer_high_ticks: 1000,
            mass_overflow_min_ticks: 350,
            mass_overflow_gap_ticks: 20,
            mass_overflow_bridge_pct: 95,
            mass_overflow_min_wasted: 150,
            mass_overflow_high_ticks: 550,
            mass_overflow_high_wasted: 400,
            energy_overflow_min_ticks: 1200,
            energy_overflow_gap_ticks: 20,
            energy_overflow_bridge_pct: 95,
            energy_overflow_min_wasted: 40_000,
            energy_overflow_high_ticks: 2400,
            unspent_mass_min_ticks: 600,
            unspent_mass_storage_pct: 80,
            unspent_mass_min_stored: 1000,
            unspent_mass_max_spend_pct: 70,
            mass_stall_min_ticks: 450,
            mass_stall_storage_pct: 2,
            mass_stall_demand_pct: 140,
            mass_stall_gap_ticks: 20,
            energy_stall_min_ticks: 150,
            energy_stall_storage_pct: 5,
            energy_stall_demand_pct: 110,
            energy_stall_gap_ticks: 20,
            engagement_gap_ticks: 150,
            engagement_radius_m: 80,
            engagement_min_mass: 250,
            bad_trade_min_loss: 600,
            bad_trade_min_deficit: 350,
            bad_trade_max_eff_pct: 65,
            bad_trade_high_deficit: 1200,
            eco_behind_start_tick: 1800,
            eco_behind_min_ticks: 1200,
            eco_behind_pct: 65,
            eco_behind_min_ref_mass_s: 6,
            top_leaks_count: 3,
            reference_max_ticks: 36_000,
        };
        let mut seen = BTreeSet::new();
        for (ln, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let err = |msg: String| format!("thresholds line {}: {msg}", ln + 1);
            let Some((k, v)) = line.split_once('=') else {
                return Err(err(format!("expected 'key = value', got '{line}'")));
            };
            let key = k.trim();
            let val = v.trim();
            if !seen.insert(key.to_string()) {
                return Err(err(format!("duplicate key '{key}'")));
            }
            let u = || val.parse::<u64>().map_err(|_| err(format!("invalid integer '{val}' for '{key}'")));
            let i = || val.parse::<i64>().map_err(|_| err(format!("invalid integer '{val}' for '{key}'")));
            match key {
                "sample_interval_ticks" => t.sample_interval_ticks = u()?.max(1),
                "idle_factory_min_ticks" => t.idle_factory_min_ticks = u()?.max(1),
                "idle_factory_gap_ticks" => t.idle_factory_gap_ticks = u()?,
                "idle_factory_high_ticks" => t.idle_factory_high_ticks = u()?.max(1),
                "idle_engineer_min_ticks" => t.idle_engineer_min_ticks = u()?.max(1),
                "idle_engineer_gap_ticks" => t.idle_engineer_gap_ticks = u()?,
                "idle_engineer_high_ticks" => t.idle_engineer_high_ticks = u()?.max(1),
                "mass_overflow_min_ticks" => t.mass_overflow_min_ticks = u()?.max(1),
                "mass_overflow_gap_ticks" => t.mass_overflow_gap_ticks = u()?,
                "mass_overflow_bridge_pct" => t.mass_overflow_bridge_pct = i()?.clamp(0, 100),
                "mass_overflow_min_wasted" => t.mass_overflow_min_wasted = i()?.max(0),
                "mass_overflow_high_ticks" => t.mass_overflow_high_ticks = u()?.max(1),
                "mass_overflow_high_wasted" => t.mass_overflow_high_wasted = i()?.max(0),
                "energy_overflow_min_ticks" => t.energy_overflow_min_ticks = u()?.max(1),
                "energy_overflow_gap_ticks" => t.energy_overflow_gap_ticks = u()?,
                "energy_overflow_bridge_pct" => t.energy_overflow_bridge_pct = i()?.clamp(0, 100),
                "energy_overflow_min_wasted" => t.energy_overflow_min_wasted = i()?.max(0),
                "energy_overflow_high_ticks" => t.energy_overflow_high_ticks = u()?.max(1),
                "unspent_mass_min_ticks" => t.unspent_mass_min_ticks = u()?.max(1),
                "unspent_mass_storage_pct" => t.unspent_mass_storage_pct = i()?.clamp(1, 100),
                "unspent_mass_min_stored" => t.unspent_mass_min_stored = i()?.max(1),
                "unspent_mass_max_spend_pct" => t.unspent_mass_max_spend_pct = i()?.clamp(0, 100),
                "mass_stall_min_ticks" => t.mass_stall_min_ticks = u()?.max(1),
                "mass_stall_storage_pct" => t.mass_stall_storage_pct = i()?.clamp(0, 100),
                "mass_stall_demand_pct" => t.mass_stall_demand_pct = i()?.max(100),
                "mass_stall_gap_ticks" => t.mass_stall_gap_ticks = u()?,
                "energy_stall_min_ticks" => t.energy_stall_min_ticks = u()?.max(1),
                "energy_stall_storage_pct" => t.energy_stall_storage_pct = i()?.clamp(0, 100),
                "energy_stall_demand_pct" => t.energy_stall_demand_pct = i()?.max(100),
                "energy_stall_gap_ticks" => t.energy_stall_gap_ticks = u()?,
                "engagement_gap_ticks" => t.engagement_gap_ticks = u()?.max(1),
                "engagement_radius_m" => t.engagement_radius_m = i()?.max(1),
                "engagement_min_mass" => t.engagement_min_mass = i()?.max(1),
                "bad_trade_min_loss" => t.bad_trade_min_loss = i()?.max(1),
                "bad_trade_min_deficit" => t.bad_trade_min_deficit = i()?.max(1),
                "bad_trade_max_eff_pct" => t.bad_trade_max_eff_pct = i()?.clamp(0, 100),
                "bad_trade_high_deficit" => t.bad_trade_high_deficit = i()?.max(1),
                "eco_behind_start_tick" => t.eco_behind_start_tick = u()?,
                "eco_behind_min_ticks" => t.eco_behind_min_ticks = u()?.max(1),
                "eco_behind_pct" => t.eco_behind_pct = i()?.clamp(1, 100),
                "eco_behind_min_ref_mass_s" => t.eco_behind_min_ref_mass_s = i()?.max(1),
                "top_leaks_count" => t.top_leaks_count = (u()? as usize).clamp(1, 20),
                "reference_max_ticks" => t.reference_max_ticks = u()?.max(1),
                other => return Err(err(format!("unknown threshold key '{other}'"))),
            }
        }
        Ok(t)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        Self::parse(&text)
    }
}

/// Options controlling [`analyze_replay`].
#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    pub thresholds: CoachThresholds,
    /// When true (default), runs the same-map Hard AI mirror reference.
    pub with_reference: bool,
    /// Worker threads for deterministic parallel sim (`1t == Nt` identical report).
    pub threads: usize,
}

impl Default for AnalyzeOptions {
    fn default() -> Self {
        Self { thresholds: CoachThresholds::default(), with_reference: true, threads: 1 }
    }
}

// ---------------------------------------------------------------------------
// Report data model (integer-only, BTree-ordered, deterministic JSON)
// ---------------------------------------------------------------------------

/// One eco / army time-series point (sampled every `sample_interval_ticks`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EcoSample {
    pub tick: u64,
    /// Gross mass income per second in milli-units (`1000` = `1.0 /s`).
    pub mass_income_milli_s: i64,
    /// Average mass spent per second over the sample window in milli-units.
    pub mass_spend_milli_s: i64,
    /// Stored mass (whole mass).
    pub mass_stored: i64,
    /// Mass storage capacity (whole mass).
    pub mass_cap: i64,
    /// Gross energy income per second in milli-units.
    pub energy_income_milli_s: i64,
    /// Average energy spent per second over the sample window in milli-units.
    pub energy_spend_milli_s: i64,
    /// Stored energy (whole energy).
    pub energy_stored: i64,
    /// Energy storage capacity (whole energy).
    pub energy_cap: i64,
    /// Mass cost of alive mobile non-commander units (whole mass).
    pub army_value: i64,
    /// Total alive units of this army.
    pub units: u32,
}

/// Chart metric selector shared by the UI and helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoachSeries {
    MassIncome,
    MassSpend,
    MassStored,
    EnergyIncome,
    EnergySpend,
    ArmyValue,
}

impl CoachSeries {
    pub const ALL: [CoachSeries; 6] = [
        CoachSeries::MassIncome,
        CoachSeries::MassSpend,
        CoachSeries::MassStored,
        CoachSeries::EnergyIncome,
        CoachSeries::EnergySpend,
        CoachSeries::ArmyValue,
    ];

    pub fn loc_key(self) -> &'static str {
        match self {
            Self::MassIncome => "coach.series.mass_income",
            Self::MassSpend => "coach.series.mass_spend",
            Self::MassStored => "coach.series.mass_stored",
            Self::EnergyIncome => "coach.series.energy_income",
            Self::EnergySpend => "coach.series.energy_spend",
            Self::ArmyValue => "coach.series.army_value",
        }
    }

    pub fn default_label(self) -> &'static str {
        match self {
            Self::MassIncome => "MASS /S",
            Self::MassSpend => "MASS SPEND",
            Self::MassStored => "MASS STORED",
            Self::EnergyIncome => "ENERGY /S",
            Self::EnergySpend => "ENERGY SPEND",
            Self::ArmyValue => "ARMY VALUE",
        }
    }

    pub fn label(self) -> String {
        crate::loc::tr(self.loc_key(), self.default_label())
    }

    /// Numeric value in display units (whole mass/energy or mass/energy per second).
    pub fn value_f32(self, s: &EcoSample) -> f32 {
        match self {
            Self::MassIncome => s.mass_income_milli_s as f32 / SCALE as f32,
            Self::MassSpend => s.mass_spend_milli_s as f32 / SCALE as f32,
            Self::MassStored => s.mass_stored as f32,
            Self::EnergyIncome => s.energy_income_milli_s as f32 / SCALE as f32,
            Self::EnergySpend => s.energy_spend_milli_s as f32 / SCALE as f32,
            Self::ArmyValue => s.army_value as f32,
        }
    }
}

/// Description of the reference benchmark shown next to player eco curves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceMeta {
    /// Stable machine key (`"hard_ai_mirror"`, `"hard_ai_mission"`, `"none"`).
    pub kind: String,
    pub enabled: bool,
    pub ticks: u64,
    pub map_id: String,
    pub seed: u64,
}

impl ReferenceMeta {
    /// Localized description displayed in the UI and CLI header.
    /// Phase 176: [`Self::description`] without the map (the analysis legend; the map is
    /// in the screen's subtitle).
    pub fn legend_description(&self) -> String {
        if !self.enabled {
            return crate::loc::tr("coach.ref.none", "Reference disabled");
        }
        let key = match self.kind.as_str() {
            "hard_ai_mission" => ("coach.ref.mission_short", "Hard AI on the same mission (seed {s})"),
            _ => ("coach.ref.mirror_short", "Hard AI mirror (same factions & seed {s})"),
        };
        fmt_loc(&crate::loc::tr(key.0, key.1), &[("s", &self.seed.to_string())])
    }

    pub fn description(&self) -> String {
        if !self.enabled {
            return crate::loc::tr("coach.ref.none", "Reference disabled");
        }
        match self.kind.as_str() {
            "hard_ai_mission" => fmt_loc(
                &crate::loc::tr("coach.ref.mission", "Hard AI on the same mission ({m}, seed {s})"),
                &[("m", &self.map_id), ("s", &self.seed.to_string())],
            ),
            _ => fmt_loc(
                &crate::loc::tr("coach.ref.mirror", "Hard AI mirror on {m} (same factions & seed {s})"),
                &[("m", &self.map_id), ("s", &self.seed.to_string())],
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleUnitInterval {
    pub unit_id: UnitId,
    pub unit_type: String,
    pub unit_name: String,
    pub tier: u8,
    pub start_tick: u64,
    pub end_tick: u64,
    pub pos: (i64, i64),
    /// Estimated mass of production / build power left unused (whole mass).
    pub estimated_mass_missed: i64,
}

impl IdleUnitInterval {
    pub fn duration_ticks(&self) -> u64 {
        self.end_tick.saturating_sub(self.start_tick)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceIssueKind {
    MassOverflow,
    EnergyOverflow,
    UnspentMass,
    MassStall,
    EnergyStall,
}

impl ResourceIssueKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::MassOverflow => "mass_overflow",
            Self::EnergyOverflow => "energy_overflow",
            Self::UnspentMass => "unspent_mass",
            Self::MassStall => "mass_stall",
            Self::EnergyStall => "energy_stall",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceInterval {
    pub kind: ResourceIssueKind,
    pub start_tick: u64,
    pub end_tick: u64,
    /// Whole mass or energy wasted during overflow, average stored mass during unspent float,
    /// or estimated deficit mass during stalls.
    pub amount: i64,
    /// Peak storage fill % (overflow / unspent) or average demand/income % (stalls).
    pub pct: i64,
}

impl ResourceInterval {
    pub fn duration_ticks(&self) -> u64 {
        self.end_tick.saturating_sub(self.start_tick)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TradeVerdict {
    Favorable,
    Even,
    Unfavorable,
}

impl TradeVerdict {
    pub fn key(self) -> &'static str {
        match self {
            Self::Favorable => "favorable",
            Self::Even => "even",
            Self::Unfavorable => "unfavorable",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Favorable => crate::loc::tr("coach.trade.favorable", "FAVORABLE"),
            Self::Even => crate::loc::tr("coach.trade.even", "EVEN"),
            Self::Unfavorable => crate::loc::tr("coach.trade.unfavorable", "UNFAVORABLE"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmyTrade {
    pub start_tick: u64,
    pub end_tick: u64,
    /// Mass-weighted battlefield centroid `(x, z)` in milli-units.
    pub pos: (i64, i64),
    pub units_lost: u32,
    pub units_killed: u32,
    /// Whole mass lost by this player.
    pub mass_lost: i64,
    /// Whole mass of enemy units destroyed by this player.
    pub mass_killed: i64,
    /// `mass_killed - mass_lost`.
    pub net_mass: i64,
    /// Kill/loss mass ratio in percent (`100` = even, `200` = 2:1 in favor; capped at `999`).
    pub efficiency_pct: i64,
    pub verdict: TradeVerdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MilestoneKind {
    FirstExtractor,
    FirstGenerator,
    FirstFactory,
    FirstAirFactory,
    FirstNavalFactory,
    FirstT2,
    FirstT2Factory,
    FirstT3,
    FirstT3Factory,
    FirstExperimental,
}

impl MilestoneKind {
    pub const ALL: [MilestoneKind; 10] = [
        Self::FirstExtractor,
        Self::FirstGenerator,
        Self::FirstFactory,
        Self::FirstAirFactory,
        Self::FirstNavalFactory,
        Self::FirstT2,
        Self::FirstT2Factory,
        Self::FirstT3,
        Self::FirstT3Factory,
        Self::FirstExperimental,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::FirstExtractor => "first_extractor",
            Self::FirstGenerator => "first_generator",
            Self::FirstFactory => "first_factory",
            Self::FirstAirFactory => "first_air_factory",
            Self::FirstNavalFactory => "first_naval_factory",
            Self::FirstT2 => "first_t2",
            Self::FirstT2Factory => "first_t2_factory",
            Self::FirstT3 => "first_t3",
            Self::FirstT3Factory => "first_t3_factory",
            Self::FirstExperimental => "first_experimental",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::FirstExtractor => crate::loc::tr("coach.ms.first_extractor", "First Mass Extractor"),
            Self::FirstGenerator => crate::loc::tr("coach.ms.first_generator", "First Power Generator"),
            Self::FirstFactory => crate::loc::tr("coach.ms.first_factory", "First Factory"),
            Self::FirstAirFactory => crate::loc::tr("coach.ms.first_air_factory", "First Air Factory"),
            Self::FirstNavalFactory => crate::loc::tr("coach.ms.first_naval_factory", "First Naval Factory"),
            Self::FirstT2 => crate::loc::tr("coach.ms.first_t2", "First Tech 2"),
            Self::FirstT2Factory => crate::loc::tr("coach.ms.first_t2_factory", "First T2 Factory"),
            Self::FirstT3 => crate::loc::tr("coach.ms.first_t3", "First Tech 3"),
            Self::FirstT3Factory => crate::loc::tr("coach.ms.first_t3_factory", "First T3 Factory"),
            Self::FirstExperimental => crate::loc::tr("coach.ms.first_experimental", "First Experimental"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Milestone {
    pub kind: MilestoneKind,
    pub player_tick: Option<u64>,
    pub ref_tick: Option<u64>,
    pub unit_type: Option<String>,
    pub pos: Option<(i64, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildStep {
    pub tick: u64,
    pub unit_type: String,
    pub unit_name: String,
    pub tier: u8,
    pub pos: (i64, i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FindingKind {
    IdleFactory,
    MassOverflow,
    EnergyStall,
    BadTrade,
    IdleEngineer,
    UnspentMass,
    MassStall,
    EcoBehind,
    EnergyOverflow,
}

impl FindingKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::IdleFactory => "idle_factory",
            Self::MassOverflow => "mass_overflow",
            Self::EnergyStall => "energy_stall",
            Self::BadTrade => "bad_trade",
            Self::IdleEngineer => "idle_engineer",
            Self::UnspentMass => "unspent_mass",
            Self::MassStall => "mass_stall",
            Self::EcoBehind => "eco_behind",
            Self::EnergyOverflow => "energy_overflow",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Low = 1,
    Medium = 2,
    High = 3,
}

impl Severity {
    pub fn key(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Low => crate::loc::tr("coach.sev.low", "LOW"),
            Self::Medium => crate::loc::tr("coach.sev.medium", "MED"),
            Self::High => crate::loc::tr("coach.sev.high", "HIGH"),
        }
    }
}

/// One actionable finding with a timestamp and optional map position for replay seek.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub id: u32,
    pub kind: FindingKind,
    pub severity: Severity,
    pub start_tick: u64,
    pub end_tick: u64,
    /// Estimated mass lost / wasted / unproduced (whole mass, common ranking currency).
    pub impact_mass: i64,
    /// Composite deterministic sort score.
    pub impact_score: i64,
    pub unit_id: Option<UnitId>,
    pub unit_type: Option<String>,
    pub unit_name: Option<String>,
    pub pos: Option<(i64, i64)>,
    pub metric_primary: i64,
    pub metric_secondary: i64,
}

impl Finding {
    pub fn duration_ticks(&self) -> u64 {
        self.end_tick.saturating_sub(self.start_tick)
    }

    pub fn title(&self) -> String {
        let u = self.unit_name.as_deref().or(self.unit_type.as_deref()).unwrap_or("Factory");
        match self.kind {
            FindingKind::IdleFactory => {
                fmt_loc(&crate::loc::tr("coach.f.idle_factory.t", "Idle factory ({u})"), &[("u", u)])
            }
            FindingKind::IdleEngineer => crate::loc::tr("coach.f.idle_engineer.t", "Idle engineer"),
            FindingKind::MassOverflow => crate::loc::tr("coach.f.mass_overflow.t", "Mass overflow"),
            FindingKind::EnergyOverflow => crate::loc::tr("coach.f.energy_overflow.t", "Energy overflow"),
            FindingKind::UnspentMass => crate::loc::tr("coach.f.unspent_mass.t", "Unspent mass float"),
            FindingKind::MassStall => crate::loc::tr("coach.f.mass_stall.t", "Mass stall"),
            FindingKind::EnergyStall => crate::loc::tr("coach.f.energy_stall.t", "Energy stall"),
            FindingKind::BadTrade => crate::loc::tr("coach.f.bad_trade.t", "Unfavorable army trade"),
            FindingKind::EcoBehind => crate::loc::tr("coach.f.eco_behind.t", "Mass income behind reference"),
        }
    }

    pub fn detail(&self) -> String {
        let a = fmt_ticks(self.start_tick);
        let b = fmt_ticks(self.end_tick);
        let d = fmt_ticks(self.duration_ticks());
        let n = self.metric_primary.to_string();
        let m = self.metric_secondary.to_string();
        let u = self.unit_name.as_deref().or(self.unit_type.as_deref()).unwrap_or("Factory");
        match self.kind {
            FindingKind::IdleFactory => fmt_loc(
                &crate::loc::tr(
                    "coach.f.idle_factory.d",
                    "{u} sat idle for {d} ({a}-{b}), missing about {n} mass of output.",
                ),
                &[("u", u), ("d", &d), ("a", &a), ("b", &b), ("n", &n)],
            ),
            FindingKind::IdleEngineer => fmt_loc(
                &crate::loc::tr("coach.f.idle_engineer.d", "Engineer sat idle for {d} ({a}-{b})."),
                &[("d", &d), ("a", &a), ("b", &b)],
            ),
            FindingKind::MassOverflow => fmt_loc(
                &crate::loc::tr("coach.f.mass_overflow.d", "Mass overflowed for {d} ({a}-{b}), wasting {n} mass."),
                &[("d", &d), ("a", &a), ("b", &b), ("n", &n)],
            ),
            FindingKind::EnergyOverflow => fmt_loc(
                &crate::loc::tr(
                    "coach.f.energy_overflow.d",
                    "Energy overflowed for {d} ({a}-{b}), wasting {n} energy.",
                ),
                &[("d", &d), ("a", &a), ("b", &b), ("n", &n)],
            ),
            FindingKind::UnspentMass => fmt_loc(
                &crate::loc::tr(
                    "coach.f.unspent_mass.d",
                    "Banked {n} mass ({m}% storage) for {d} ({a}-{b}) while spending below income.",
                ),
                &[("n", &n), ("m", &m), ("d", &d), ("a", &a), ("b", &b)],
            ),
            FindingKind::MassStall => fmt_loc(
                &crate::loc::tr(
                    "coach.f.mass_stall.d",
                    "Mass ran dry for {d} ({a}-{b}) with demand at {m}% of income.",
                ),
                &[("d", &d), ("a", &a), ("b", &b), ("m", &m)],
            ),
            FindingKind::EnergyStall => fmt_loc(
                &crate::loc::tr(
                    "coach.f.energy_stall.d",
                    "Energy ran dry for {d} ({a}-{b}), slowing construction and shields.",
                ),
                &[("d", &d), ("a", &a), ("b", &b)],
            ),
            FindingKind::BadTrade => fmt_loc(
                &crate::loc::tr("coach.f.bad_trade.d", "Lost {n} mass for {m} mass killed ({a}-{b})."),
                &[("n", &n), ("m", &m), ("a", &a), ("b", &b)],
            ),
            FindingKind::EcoBehind => fmt_loc(
                &crate::loc::tr(
                    "coach.f.eco_behind.d",
                    "Averaged {n}% of reference mass income ({m} mass behind) from {a} to {b}.",
                ),
                &[("n", &n), ("m", &m), ("a", &a), ("b", &b)],
            ),
        }
    }

    pub fn tip(&self) -> String {
        match self.kind {
            FindingKind::IdleFactory => crate::loc::tr(
                "coach.f.idle_factory.p",
                "Keep active factories queued or switch on repeat-build so build power stays busy.",
            ),
            FindingKind::IdleEngineer => crate::loc::tr(
                "coach.f.idle_engineer.p",
                "Assign idle engineers to claim extractors, reclaim wrecks, or assist a factory.",
            ),
            FindingKind::MassOverflow => crate::loc::tr(
                "coach.f.mass_overflow.p",
                "Add factories, assist existing builders, or start a tech upgrade to spend excess mass.",
            ),
            FindingKind::EnergyOverflow => crate::loc::tr(
                "coach.f.energy_overflow.p",
                "Shift engineer time from extra power generators to factories, upgrades, or intel.",
            ),
            FindingKind::UnspentMass => crate::loc::tr(
                "coach.f.unspent_mass.p",
                "Convert banked mass into mobile units, factory upgrades, or map control.",
            ),
            FindingKind::MassStall => crate::loc::tr(
                "coach.f.mass_stall.p",
                "Pause one heavy upgrade or factory, expand extractors, or reclaim nearby wrecks.",
            ),
            FindingKind::EnergyStall => crate::loc::tr(
                "coach.f.energy_stall.p",
                "Build power generators before starting factory upgrades or heavy shields.",
            ),
            FindingKind::BadTrade => crate::loc::tr(
                "coach.f.bad_trade.p",
                "Scout before committing, mix counter units, and pull damaged squads back to repair.",
            ),
            FindingKind::EcoBehind => crate::loc::tr(
                "coach.f.eco_behind.p",
                "Expand to free mass deposits earlier and upgrade core extractors to Tech 2 when safe.",
            ),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerSummary {
    pub mass_collected: i64,
    pub mass_spent: i64,
    pub mass_wasted: i64,
    pub energy_collected: i64,
    pub energy_spent: i64,
    pub energy_wasted: i64,
    pub peak_mass_income_milli_s: i64,
    pub peak_energy_income_milli_s: i64,
    pub avg_mass_income_milli_s: i64,
    pub ref_avg_mass_income_milli_s: i64,
    /// `player / reference` average mass income in percent (`0` when reference unavailable).
    pub eco_vs_ref_pct: i64,
    pub idle_factory_ticks: u64,
    pub idle_engineer_ticks: u64,
    pub mass_overflow_ticks: u64,
    pub energy_overflow_ticks: u64,
    pub mass_stall_ticks: u64,
    pub energy_stall_ticks: u64,
    pub units_built: u32,
    pub units_lost: u32,
    pub kills: u32,
    pub army_mass_killed: i64,
    pub army_mass_lost: i64,
    pub net_army_trade: i64,
    /// Actions per minute × 10 (e.g. `425` = `42.5` APM).
    pub apm_x10: i64,
    /// Phase 195: resources given to / received from allies through team sharing (whole units).
    pub mass_given: i64,
    pub mass_received: i64,
    pub energy_given: i64,
    pub energy_received: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerReport {
    pub army: ArmyId,
    pub name: String,
    pub faction_index: usize,
    pub faction_key: String,
    pub faction_name: String,
    pub team: u8,
    pub defeated: bool,
    pub won: bool,
    pub summary: PlayerSummary,
    pub eco_curve: Vec<EcoSample>,
    pub reference_curve: Vec<EcoSample>,
    pub idle_factories: Vec<IdleUnitInterval>,
    pub idle_engineers: Vec<IdleUnitInterval>,
    pub resource_intervals: Vec<ResourceInterval>,
    pub engagements: Vec<ArmyTrade>,
    pub milestones: Vec<Milestone>,
    pub build_order: Vec<BuildStep>,
    pub findings: Vec<Finding>,
    /// Indices into `findings` for the highest-priority leaks.
    pub top_leaks: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoachReport {
    pub replay_digest: String,
    pub map_id: String,
    pub map_name: String,
    pub seed: u64,
    pub rules: u32,
    pub final_tick: u64,
    pub final_hash: u64,
    pub winner: Option<ArmyId>,
    pub draw: bool,
    pub selected_player: Option<ArmyId>,
    pub reference: ReferenceMeta,
    pub players: Vec<PlayerReport>,
}

impl CoachReport {
    pub fn player(&self, army: ArmyId) -> Option<&PlayerReport> {
        self.players.iter().find(|p| p.army == army)
    }
}

/// Replaces `{k}` placeholders deterministically without extra dependencies.
pub(crate) fn fmt_loc(template: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (k, v) in pairs {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

// ---------------------------------------------------------------------------
// Per-tick read-only analyzer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct OpenUnitStreak {
    unit_id: UnitId,
    unit_type: String,
    unit_name: String,
    tier: u8,
    build_rate: i64,
    first_tick: u64,
    last_active_tick: u64,
    pos: (i64, i64),
    active_ticks: u64,
}

#[derive(Debug, Clone)]
struct OpenResourceStreak {
    first_tick: u64,
    last_active_tick: u64,
    active_ticks: u64,
    amount_milli: i64,
    peak_pct: i64,
    sum_pct: i64,
}

#[derive(Debug, Clone)]
struct PrevUnit {
    army: ArmyId,
    role: Role,
    pos: (i64, i64),
    cost_mass: i64,
    last_hit_by_unit: Option<UnitId>,
}

#[derive(Debug, Clone)]
struct OpenEngagement {
    start_tick: u64,
    last_tick: u64,
    units_lost: u32,
    units_killed: u32,
    mass_lost_milli: i64,
    mass_killed_milli: i64,
    weighted_x: i128,
    weighted_z: i128,
    weight_sum: i128,
}

impl OpenEngagement {
    fn centroid(&self) -> (i64, i64) {
        if self.weight_sum > 0 {
            ((self.weighted_x / self.weight_sum) as i64, (self.weighted_z / self.weight_sum) as i64)
        } else {
            (0, 0)
        }
    }

    fn add(&mut self, tick: u64, pos: (i64, i64), mass_milli: i64, is_kill: bool) {
        self.last_tick = tick;
        if is_kill {
            self.units_killed += 1;
            self.mass_killed_milli += mass_milli;
        } else {
            self.units_lost += 1;
            self.mass_lost_milli += mass_milli;
        }
        let w = (mass_milli / SCALE).max(1) as i128;
        self.weighted_x += pos.0 as i128 * w;
        self.weighted_z += pos.1 as i128 * w;
        self.weight_sum += w;
    }

    fn into_trade(self) -> ArmyTrade {
        let mass_lost = self.mass_lost_milli / SCALE;
        let mass_killed = self.mass_killed_milli / SCALE;
        let net_mass = mass_killed - mass_lost;
        let efficiency_pct = if mass_lost > 0 {
            ((mass_killed as i128 * 100) / mass_lost as i128).min(999) as i64
        } else if mass_killed > 0 {
            999
        } else {
            100
        };
        let verdict = if efficiency_pct >= 120 {
            TradeVerdict::Favorable
        } else if efficiency_pct >= 80 {
            TradeVerdict::Even
        } else {
            TradeVerdict::Unfavorable
        };
        ArmyTrade {
            start_tick: self.start_tick,
            end_tick: self.last_tick,
            pos: self.centroid(),
            units_lost: self.units_lost,
            units_killed: self.units_killed,
            mass_lost,
            mass_killed,
            net_mass,
            efficiency_pct,
            verdict,
        }
    }
}

#[derive(Debug, Default)]
struct ArmyTracker {
    prev_mass: Option<i64>,
    prev_energy: Option<i64>,
    prev_units_lost: u32,
    prev_kills: u32,
    prev_defeated: bool,

    mass_collected_milli: i64,
    mass_spent_milli: i64,
    mass_wasted_milli: i64,
    energy_collected_milli: i64,
    energy_spent_milli: i64,
    energy_wasted_milli: i64,

    peak_mass_income_milli_s: i64,
    peak_energy_income_milli_s: i64,
    sum_mass_income_milli_s: i128,
    income_ticks: u64,

    window_mass_spent_milli: i64,
    window_energy_spent_milli: i64,
    last_sample_tick: u64,
    eco_curve: Vec<EcoSample>,

    open_idle_factories: BTreeMap<UnitId, OpenUnitStreak>,
    open_idle_engineers: BTreeMap<UnitId, OpenUnitStreak>,
    idle_factories: Vec<IdleUnitInterval>,
    idle_engineers: Vec<IdleUnitInterval>,
    total_idle_factory_ticks: u64,
    total_idle_engineer_ticks: u64,

    open_mass_overflow: Option<OpenResourceStreak>,
    open_energy_overflow: Option<OpenResourceStreak>,
    open_unspent_mass: Option<OpenResourceStreak>,
    open_mass_stall: Option<OpenResourceStreak>,
    open_energy_stall: Option<OpenResourceStreak>,
    resource_intervals: Vec<ResourceInterval>,
    total_mass_overflow_ticks: u64,
    total_energy_overflow_ticks: u64,
    total_mass_stall_ticks: u64,
    total_energy_stall_ticks: u64,

    open_engagements: Vec<OpenEngagement>,
    engagements: Vec<ArmyTrade>,
    army_mass_killed_milli: i64,
    army_mass_lost_milli: i64,

    seen_units: BTreeSet<UnitId>,
    milestones: BTreeMap<MilestoneKind, (u64, String, (i64, i64))>,
    build_order: Vec<BuildStep>,
}

struct MatchObserver {
    thresholds: CoachThresholds,
    armies: Vec<ArmyTracker>,
    prev_units: BTreeMap<UnitId, PrevUnit>,
    last_tick: Option<u64>,
    /// True when collecting only curves + milestones (fast path for the Hard AI reference).
    reference_only: bool,
}

impl MatchObserver {
    fn new(thresholds: CoachThresholds, n_armies: usize, reference_only: bool) -> Self {
        Self {
            thresholds,
            armies: (0..n_armies).map(|_| ArmyTracker::default()).collect(),
            prev_units: BTreeMap::new(),
            last_tick: None,
            reference_only,
        }
    }

    fn unit_display(world: &Skirmish, type_id: &str) -> String {
        let fb = world.catalog().get(type_id).map(|t| t.name.as_str()).filter(|s| !s.is_empty()).unwrap_or(type_id);
        crate::loc::unit_display_name(type_id, fb)
    }

    fn observe(&mut self, world: &Skirmish) {
        let tick = world.tick();
        if self.last_tick == Some(tick) {
            return;
        }
        self.last_tick = Some(tick);

        let n = world.armies().len();
        if self.armies.len() < n {
            self.armies.resize_with(n, ArmyTracker::default);
        }

        // Single pass over live units for per-army aggregates, idle checks, build demand & milestones.
        let mut unit_counts = vec![0u32; n];
        let mut army_values_milli = vec![0i64; n];
        let mut demand_mass = vec![0i64; n];
        let mut demand_energy = vec![0i64; n];
        let mut any_power_stalled = vec![false; n];
        let mut cur_idle_factories: Vec<BTreeSet<UnitId>> = vec![BTreeSet::new(); n];
        let mut cur_idle_engineers: Vec<BTreeSet<UnitId>> = vec![BTreeSet::new(); n];
        let mut next_units: BTreeMap<UnitId, PrevUnit> = BTreeMap::new();

        for u in world.units().filter(|u| u.alive) {
            let ai = usize::from(u.army);
            if ai >= n {
                continue;
            }
            unit_counts[ai] += 1;
            let ut = world.catalog().get(&u.type_id);
            let cost_mass = ut.map_or(0, |t| t.cost_mass);
            if !u.role.is_structure() && u.role != Role::Commander {
                army_values_milli[ai] += cost_mass;
            }

            // Milestones & opening build order.
            let tr = &mut self.armies[ai];
            let is_new = tr.seen_units.insert(u.id);
            let pos = (u.pos.x, u.pos.y);
            let mut record_ms = |kind: MilestoneKind| {
                tr.milestones.entry(kind).or_insert_with(|| (tick, u.type_id.clone(), pos));
            };
            match u.role {
                Role::Extractor => record_ms(MilestoneKind::FirstExtractor),
                Role::Generator | Role::Hydro => record_ms(MilestoneKind::FirstGenerator),
                Role::Factory => record_ms(MilestoneKind::FirstFactory),
                Role::AirFactory => {
                    record_ms(MilestoneKind::FirstFactory);
                    record_ms(MilestoneKind::FirstAirFactory);
                }
                Role::NavalFactory => {
                    record_ms(MilestoneKind::FirstFactory);
                    record_ms(MilestoneKind::FirstNavalFactory);
                }
                Role::Experimental => record_ms(MilestoneKind::FirstExperimental),
                _ => {}
            }
            if u.tier >= 2 && u.role != Role::Commander {
                record_ms(MilestoneKind::FirstT2);
                if u.role.is_factory() {
                    record_ms(MilestoneKind::FirstT2Factory);
                }
            }
            if u.tier >= 3 && u.role != Role::Commander {
                record_ms(MilestoneKind::FirstT3);
                if u.role.is_factory() {
                    record_ms(MilestoneKind::FirstT3Factory);
                }
            }
            if u.tier >= 4 {
                record_ms(MilestoneKind::FirstExperimental);
            }
            if !self.reference_only
                && tick > 0
                && is_new
                && (u.role.is_structure() || u.role == Role::Experimental || u.tier >= 2)
                && u.role != Role::Wall
                && tr.build_order.len() < 16
            {
                tr.build_order.push(BuildStep {
                    tick,
                    unit_type: u.type_id.clone(),
                    unit_name: Self::unit_display(world, &u.type_id),
                    tier: u.tier,
                    pos,
                });
            }

            if self.reference_only {
                continue;
            }

            // Active build demand & shield/enhancement energy stalls.
            if let Some(job) = &u.build
                && !u.build_paused
            {
                let (cm, ce) = job.project.cost_per_step();
                demand_mass[ai] += cm;
                demand_energy[ai] += ce;
            }
            if u.shield_max_hp > 0 && u.shield_on {
                demand_energy[ai] += u.shield_upkeep;
            }
            if u.enh.upkeep_per_tick > 0 {
                demand_energy[ai] += u.enh.upkeep_per_tick;
            }
            if u.enh.stalled || (u.shield_max_hp > 0 && !u.shield_on && u.shield_hp < u.shield_max_hp) {
                any_power_stalled[ai] = true;
            }

            next_units.insert(
                u.id,
                PrevUnit { army: u.army, role: u.role, pos, cost_mass, last_hit_by_unit: u.last_hit_by_unit() },
            );
        }

        // Combat deaths -> engagements (only for tick > 0 and full analysis).
        if !self.reference_only && tick > 0 {
            self.record_deaths(world, tick, &next_units);
        }
        if !self.reference_only {
            self.prev_units = next_units;
        }

        let unit_cap = world.options().unit_cap;
        let sample_iv = self.thresholds.sample_interval_ticks;

        // Per-army economy, overflow/stall, and sampling.
        let mut army_stalling_mass = vec![false; n];
        let mut army_stalling_energy = vec![false; n];

        for (ai, a) in world.armies().iter().enumerate() {
            let tr = &mut self.armies[ai];
            if tick == 0 {
                tr.prev_mass = Some(a.mass);
                tr.prev_energy = Some(a.energy);
                tr.prev_units_lost = a.units_lost;
                tr.prev_kills = a.kills;
                tr.prev_defeated = a.defeated;
                tr.last_sample_tick = 0;
                tr.eco_curve.push(EcoSample {
                    tick: 0,
                    mass_income_milli_s: a.income_mass * TICK_HZ as i64,
                    mass_spend_milli_s: 0,
                    mass_stored: a.mass / SCALE,
                    mass_cap: a.mass_cap / SCALE,
                    energy_income_milli_s: a.income_energy * TICK_HZ as i64,
                    energy_spend_milli_s: 0,
                    energy_stored: a.energy / SCALE,
                    energy_cap: a.energy_cap / SCALE,
                    army_value: army_values_milli[ai] / SCALE,
                    units: unit_counts[ai],
                });
                continue;
            }

            let (pm, pe) = (tr.prev_mass.unwrap_or(a.mass), tr.prev_energy.unwrap_or(a.energy));
            let (sm, wm) = spent_and_waste(pm, a.income_mass, a.mass_cap, a.mass);
            let (se, we) = spent_and_waste(pe, a.income_energy, a.energy_cap, a.energy);
            tr.prev_mass = Some(a.mass);
            tr.prev_energy = Some(a.energy);
            tr.prev_units_lost = a.units_lost;
            tr.prev_kills = a.kills;

            let mass_inc_s = a.income_mass * TICK_HZ as i64;
            let energy_inc_s = a.income_energy * TICK_HZ as i64;
            if !a.defeated {
                tr.mass_collected_milli += a.income_mass;
                tr.mass_spent_milli += sm;
                tr.mass_wasted_milli += wm;
                tr.energy_collected_milli += a.income_energy;
                tr.energy_spent_milli += se;
                tr.energy_wasted_milli += we;
                tr.peak_mass_income_milli_s = tr.peak_mass_income_milli_s.max(mass_inc_s);
                tr.peak_energy_income_milli_s = tr.peak_energy_income_milli_s.max(energy_inc_s);
                tr.sum_mass_income_milli_s += mass_inc_s as i128;
                tr.income_ticks += 1;
            }
            tr.window_mass_spent_milli += sm;
            tr.window_energy_spent_milli += se;

            if tick.is_multiple_of(sample_iv) {
                let dt = (tick - tr.last_sample_tick).max(1) as i64;
                tr.eco_curve.push(EcoSample {
                    tick,
                    mass_income_milli_s: mass_inc_s,
                    mass_spend_milli_s: tr.window_mass_spent_milli * TICK_HZ as i64 / dt,
                    mass_stored: a.mass / SCALE,
                    mass_cap: a.mass_cap / SCALE,
                    energy_income_milli_s: energy_inc_s,
                    energy_spend_milli_s: tr.window_energy_spent_milli * TICK_HZ as i64 / dt,
                    energy_stored: a.energy / SCALE,
                    energy_cap: a.energy_cap / SCALE,
                    army_value: army_values_milli[ai] / SCALE,
                    units: unit_counts[ai],
                });
                tr.window_mass_spent_milli = 0;
                tr.window_energy_spent_milli = 0;
                tr.last_sample_tick = tick;
            }

            if self.reference_only {
                continue;
            }

            if a.defeated {
                let was_defeated = tr.prev_defeated;
                tr.prev_defeated = true;
                if !was_defeated {
                    self.flush_army_open_streaks(ai);
                }
                continue;
            }
            tr.prev_defeated = false;

            let mass_pct = if a.mass_cap > 0 { a.mass * 100 / a.mass_cap } else { 0 };
            let energy_pct = if a.energy_cap > 0 { a.energy * 100 / a.energy_cap } else { 0 };

            // Mass stall & energy stall flags for this tick.
            let m_stall = a.mass_cap > 0
                && mass_pct <= self.thresholds.mass_stall_storage_pct
                && demand_mass[ai] > 0
                && demand_mass[ai] * 100 >= a.income_mass.max(1) * self.thresholds.mass_stall_demand_pct;
            let e_stall = a.energy_cap > 0
                && energy_pct <= self.thresholds.energy_stall_storage_pct
                && (any_power_stalled[ai]
                    || (demand_energy[ai] > 0
                        && demand_energy[ai] * 100
                            >= a.income_energy.max(1) * self.thresholds.energy_stall_demand_pct));
            army_stalling_mass[ai] = m_stall;
            army_stalling_energy[ai] = e_stall;

            // 1. Mass overflow
            let m_over = wm > 0 && a.mass_cap > 0;
            if m_over {
                tr.total_mass_overflow_ticks += 1;
            }
            update_resource_streak(
                &mut tr.open_mass_overflow,
                &mut tr.resource_intervals,
                ResourceIssueKind::MassOverflow,
                tick,
                m_over,
                mass_pct >= self.thresholds.mass_overflow_bridge_pct,
                wm,
                mass_pct,
                self.thresholds.mass_overflow_gap_ticks,
                self.thresholds.mass_overflow_min_ticks,
                self.thresholds.mass_overflow_min_wasted * SCALE,
            );

            // 2. Energy overflow
            let e_over = we > 0 && a.energy_cap > 0;
            if e_over {
                tr.total_energy_overflow_ticks += 1;
            }
            update_resource_streak(
                &mut tr.open_energy_overflow,
                &mut tr.resource_intervals,
                ResourceIssueKind::EnergyOverflow,
                tick,
                e_over,
                energy_pct >= self.thresholds.energy_overflow_bridge_pct,
                we,
                energy_pct,
                self.thresholds.energy_overflow_gap_ticks,
                self.thresholds.energy_overflow_min_ticks,
                self.thresholds.energy_overflow_min_wasted * SCALE,
            );

            // 3. Unspent mass float (high banked mass without overflowing)
            let unspent = !m_over
                && a.mass_cap > 0
                && a.mass >= self.thresholds.unspent_mass_min_stored * SCALE
                && mass_pct >= self.thresholds.unspent_mass_storage_pct
                && a.income_mass > 0
                && sm * 100 <= a.income_mass * self.thresholds.unspent_mass_max_spend_pct;
            update_resource_streak(
                &mut tr.open_unspent_mass,
                &mut tr.resource_intervals,
                ResourceIssueKind::UnspentMass,
                tick,
                unspent,
                mass_pct >= self.thresholds.unspent_mass_storage_pct,
                a.mass,
                mass_pct,
                self.thresholds.mass_overflow_gap_ticks,
                self.thresholds.unspent_mass_min_ticks,
                0,
            );

            // 4. Mass stall
            let m_demand_pct = if a.income_mass > 0 { (demand_mass[ai] * 100 / a.income_mass).min(999) } else { 999 };
            if m_stall {
                tr.total_mass_stall_ticks += 1;
            }
            update_resource_streak(
                &mut tr.open_mass_stall,
                &mut tr.resource_intervals,
                ResourceIssueKind::MassStall,
                tick,
                m_stall,
                // Bridge short blips (up to `mass_stall_gap_ticks`) while storage stays near empty.
                mass_pct <= (self.thresholds.mass_stall_storage_pct * 2).max(5),
                (demand_mass[ai] - a.income_mass).max(0),
                m_demand_pct,
                self.thresholds.mass_stall_gap_ticks,
                self.thresholds.mass_stall_min_ticks,
                0,
            );

            // 5. Energy stall
            let e_demand_pct =
                if a.income_energy > 0 { (demand_energy[ai] * 100 / a.income_energy).min(999) } else { 999 };
            if e_stall {
                tr.total_energy_stall_ticks += 1;
            }
            update_resource_streak(
                &mut tr.open_energy_stall,
                &mut tr.resource_intervals,
                ResourceIssueKind::EnergyStall,
                tick,
                e_stall,
                energy_pct <= (self.thresholds.energy_stall_storage_pct * 2).max(5),
                (demand_energy[ai] - a.income_energy).max(0),
                e_demand_pct,
                self.thresholds.energy_stall_gap_ticks,
                self.thresholds.energy_stall_min_ticks,
                0,
            );
        }

        if self.reference_only || tick == 0 {
            return;
        }

        // Idle factory & idle engineer tracking (skip defeated armies and unit-capped factories).
        for u in world.units().filter(|u| u.alive && u.carried_by.is_none()) {
            let ai = usize::from(u.army);
            if ai >= n || world.armies()[ai].defeated {
                continue;
            }
            let at_cap = unit_cap > 0 && unit_counts[ai] >= unit_cap;
            if u.role.is_factory() && !at_cap {
                let empty = u.build.is_none()
                    && u.production.is_empty()
                    && !matches!(u.orders.front(), Some(UnitOrder::Upgrade(_)));
                let paused_idle = u.build_paused && !army_stalling_mass[ai] && !army_stalling_energy[ai];
                if empty || paused_idle {
                    cur_idle_factories[ai].insert(u.id);
                    let tr = &mut self.armies[ai];
                    tr.total_idle_factory_ticks += 1;
                    let br = world.catalog().get(&u.type_id).map_or(20, |t| t.build_rate.max(1));
                    let name = Self::unit_display(world, &u.type_id);
                    tr.open_idle_factories
                        .entry(u.id)
                        .and_modify(|s| {
                            s.last_active_tick = tick;
                            s.active_ticks += 1;
                            s.pos = (u.pos.x, u.pos.y);
                        })
                        .or_insert_with(|| OpenUnitStreak {
                            unit_id: u.id,
                            unit_type: u.type_id.clone(),
                            unit_name: name,
                            tier: u.tier,
                            build_rate: br,
                            first_tick: tick,
                            last_active_tick: tick,
                            pos: (u.pos.x, u.pos.y),
                            active_ticks: 1,
                        });
                }
            } else if u.role == Role::Engineer && u.drone_of.is_none() && u.orders.is_empty() && u.build.is_none() {
                cur_idle_engineers[ai].insert(u.id);
                let tr = &mut self.armies[ai];
                tr.total_idle_engineer_ticks += 1;
                let br = world.catalog().get(&u.type_id).map_or(5, |t| t.build_rate.max(1));
                let name = Self::unit_display(world, &u.type_id);
                tr.open_idle_engineers
                    .entry(u.id)
                    .and_modify(|s| {
                        s.last_active_tick = tick;
                        s.active_ticks += 1;
                        s.pos = (u.pos.x, u.pos.y);
                    })
                    .or_insert_with(|| OpenUnitStreak {
                        unit_id: u.id,
                        unit_type: u.type_id.clone(),
                        unit_name: name,
                        tier: u.tier,
                        build_rate: br,
                        first_tick: tick,
                        last_active_tick: tick,
                        pos: (u.pos.x, u.pos.y),
                        active_ticks: 1,
                    });
            }
        }

        // Close unit idle streaks whose unit ceased being idle (past gap) or died.
        let idle_fac_gap = self.thresholds.idle_factory_gap_ticks;
        let idle_fac_min = self.thresholds.idle_factory_min_ticks;
        let idle_eng_gap = self.thresholds.idle_engineer_gap_ticks;
        let idle_eng_min = self.thresholds.idle_engineer_min_ticks;
        let eng_gap = self.thresholds.engagement_gap_ticks;
        let eng_min_mass = self.thresholds.engagement_min_mass;
        for ai in 0..n {
            if world.armies()[ai].defeated {
                continue;
            }
            let tr = &mut self.armies[ai];
            close_expired_unit_streaks(
                &mut tr.open_idle_factories,
                &mut tr.idle_factories,
                &cur_idle_factories[ai],
                world,
                tick,
                idle_fac_gap,
                idle_fac_min,
                true,
            );
            close_expired_unit_streaks(
                &mut tr.open_idle_engineers,
                &mut tr.idle_engineers,
                &cur_idle_engineers[ai],
                world,
                tick,
                idle_eng_gap,
                idle_eng_min,
                false,
            );
            // Close engagements that went quiet.
            let mut keep = Vec::new();
            for eng in tr.open_engagements.drain(..) {
                if tick.saturating_sub(eng.last_tick) > eng_gap {
                    let trade = eng.into_trade();
                    if trade.mass_lost + trade.mass_killed >= eng_min_mass {
                        tr.engagements.push(trade);
                    }
                } else {
                    keep.push(eng);
                }
            }
            tr.open_engagements = keep;
        }
    }

    fn record_deaths(&mut self, world: &Skirmish, tick: u64, next_units: &BTreeMap<UnitId, PrevUnit>) {
        let n = world.armies().len();
        let mut kills_delta = vec![0u32; n];
        let mut lost_delta = vec![0u32; n];
        let mut newly_defeated = vec![false; n];
        for (ai, a) in world.armies().iter().enumerate() {
            kills_delta[ai] = a.kills.saturating_sub(self.armies[ai].prev_kills);
            lost_delta[ai] = a.units_lost.saturating_sub(self.armies[ai].prev_units_lost);
            newly_defeated[ai] = a.defeated && !self.armies[ai].prev_defeated;
        }

        let rad = self.thresholds.engagement_radius_m * SCALE;
        let rad_sq = (rad as i128) * (rad as i128);
        let gap = self.thresholds.engagement_gap_ticks;

        // Missing units that died in combat.
        for (&uid, prev) in &self.prev_units {
            if next_units.contains_key(&uid) {
                continue;
            }
            let vi = usize::from(prev.army);
            if vi >= n || lost_delta[vi] == 0 {
                continue;
            }
            // If an army was defeated this tick, skip the auto-destroyed non-commander base wipe.
            if newly_defeated[vi] && prev.role != Role::Commander {
                continue;
            }
            let mass_milli = prev.cost_mass.max(0);
            // Determine killer army via last_hit_by_unit, else enemy with largest kills_delta.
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

            // Record loss for victim army.
            self.armies[vi].army_mass_lost_milli += mass_milli;
            push_engagement_event(
                &mut self.armies[vi].open_engagements,
                tick,
                prev.pos,
                mass_milli,
                false,
                rad_sq,
                gap,
            );

            // Record kill for killer army.
            if let Some(ka) = killer {
                let ki = usize::from(ka);
                if ki < n {
                    self.armies[ki].army_mass_killed_milli += mass_milli;
                    push_engagement_event(
                        &mut self.armies[ki].open_engagements,
                        tick,
                        prev.pos,
                        mass_milli,
                        true,
                        rad_sq,
                        gap,
                    );
                }
            }
        }
    }

    fn flush_army_open_streaks(&mut self, ai: usize) {
        let tr = &mut self.armies[ai];
        for (_, s) in std::mem::take(&mut tr.open_idle_factories) {
            maybe_emit_unit_interval(&mut tr.idle_factories, s, self.thresholds.idle_factory_min_ticks, true);
        }
        for (_, s) in std::mem::take(&mut tr.open_idle_engineers) {
            maybe_emit_unit_interval(&mut tr.idle_engineers, s, self.thresholds.idle_engineer_min_ticks, false);
        }
        if let Some(s) = tr.open_mass_overflow.take() {
            maybe_emit_resource_interval(
                &mut tr.resource_intervals,
                ResourceIssueKind::MassOverflow,
                s,
                self.thresholds.mass_overflow_min_ticks,
                self.thresholds.mass_overflow_min_wasted * SCALE,
            );
        }
        if let Some(s) = tr.open_energy_overflow.take() {
            maybe_emit_resource_interval(
                &mut tr.resource_intervals,
                ResourceIssueKind::EnergyOverflow,
                s,
                self.thresholds.energy_overflow_min_ticks,
                self.thresholds.energy_overflow_min_wasted * SCALE,
            );
        }
        if let Some(s) = tr.open_unspent_mass.take() {
            maybe_emit_resource_interval(
                &mut tr.resource_intervals,
                ResourceIssueKind::UnspentMass,
                s,
                self.thresholds.unspent_mass_min_ticks,
                0,
            );
        }
        if let Some(s) = tr.open_mass_stall.take() {
            maybe_emit_resource_interval(
                &mut tr.resource_intervals,
                ResourceIssueKind::MassStall,
                s,
                self.thresholds.mass_stall_min_ticks,
                0,
            );
        }
        if let Some(s) = tr.open_energy_stall.take() {
            maybe_emit_resource_interval(
                &mut tr.resource_intervals,
                ResourceIssueKind::EnergyStall,
                s,
                self.thresholds.energy_stall_min_ticks,
                0,
            );
        }
        let min_mass = self.thresholds.engagement_min_mass;
        for eng in tr.open_engagements.drain(..) {
            let trade = eng.into_trade();
            if trade.mass_lost + trade.mass_killed >= min_mass {
                tr.engagements.push(trade);
            }
        }
    }

    /// Emits a final eco sample at `world.tick()` if needed and closes all open streaks.
    fn finish(&mut self, world: &Skirmish) {
        let tick = world.tick();
        let n = world.armies().len().min(self.armies.len());
        let mut unit_counts = vec![0u32; n];
        let mut army_values_milli = vec![0i64; n];
        for u in world.units().filter(|u| u.alive) {
            let ai = usize::from(u.army);
            if ai < n {
                unit_counts[ai] += 1;
                if !u.role.is_structure() && u.role != Role::Commander {
                    army_values_milli[ai] += world.catalog().get(&u.type_id).map_or(0, |t| t.cost_mass);
                }
            }
        }
        for (ai, a) in world.armies().iter().enumerate().take(n) {
            let tr = &mut self.armies[ai];
            if tr.eco_curve.last().is_none_or(|s| s.tick != tick) {
                let dt = (tick.saturating_sub(tr.last_sample_tick)).max(1) as i64;
                tr.eco_curve.push(EcoSample {
                    tick,
                    mass_income_milli_s: a.income_mass * TICK_HZ as i64,
                    mass_spend_milli_s: tr.window_mass_spent_milli * TICK_HZ as i64 / dt,
                    mass_stored: a.mass / SCALE,
                    mass_cap: a.mass_cap / SCALE,
                    energy_income_milli_s: a.income_energy * TICK_HZ as i64,
                    energy_spend_milli_s: tr.window_energy_spent_milli * TICK_HZ as i64 / dt,
                    energy_stored: a.energy / SCALE,
                    energy_cap: a.energy_cap / SCALE,
                    army_value: army_values_milli[ai] / SCALE,
                    units: unit_counts[ai],
                });
            }
            if !self.reference_only {
                self.flush_army_open_streaks(ai);
            }
        }
    }
}

fn push_engagement_event(
    open: &mut Vec<OpenEngagement>,
    tick: u64,
    pos: (i64, i64),
    mass_milli: i64,
    is_kill: bool,
    rad_sq: i128,
    gap: u64,
) {
    let mut best: Option<(usize, i128)> = None;
    for (idx, eng) in open.iter().enumerate() {
        if tick.saturating_sub(eng.last_tick) > gap {
            continue;
        }
        let c = eng.centroid();
        let dx = (pos.0 - c.0) as i128;
        let dz = (pos.1 - c.1) as i128;
        let d2 = dx * dx + dz * dz;
        if d2 <= rad_sq && best.is_none_or(|(_, bd)| d2 < bd) {
            best = Some((idx, d2));
        }
    }
    if let Some((idx, _)) = best {
        open[idx].add(tick, pos, mass_milli, is_kill);
    } else {
        let mut eng = OpenEngagement {
            start_tick: tick.saturating_sub(1),
            last_tick: tick,
            units_lost: 0,
            units_killed: 0,
            mass_lost_milli: 0,
            mass_killed_milli: 0,
            weighted_x: 0,
            weighted_z: 0,
            weight_sum: 0,
        };
        eng.add(tick, pos, mass_milli, is_kill);
        open.push(eng);
    }
}

#[allow(clippy::too_many_arguments)]
fn update_resource_streak(
    slot: &mut Option<OpenResourceStreak>,
    out: &mut Vec<ResourceInterval>,
    kind: ResourceIssueKind,
    tick: u64,
    active: bool,
    bridge_ok: bool,
    tick_amount_milli: i64,
    tick_pct: i64,
    gap_ticks: u64,
    min_ticks: u64,
    min_amount_milli: i64,
) {
    if active {
        match slot {
            Some(s) => {
                s.last_active_tick = tick;
                s.active_ticks += 1;
                s.amount_milli += tick_amount_milli;
                s.peak_pct = s.peak_pct.max(tick_pct);
                s.sum_pct += tick_pct;
            }
            None => {
                *slot = Some(OpenResourceStreak {
                    first_tick: tick,
                    last_active_tick: tick,
                    active_ticks: 1,
                    amount_milli: tick_amount_milli,
                    peak_pct: tick_pct,
                    sum_pct: tick_pct,
                });
            }
        }
    } else if let Some(s) = slot.as_ref() {
        let elapsed = tick.saturating_sub(s.last_active_tick);
        if elapsed > gap_ticks || (!bridge_ok && gap_ticks > 0 && elapsed > 2) {
            let s = slot.take().unwrap();
            maybe_emit_resource_interval(out, kind, s, min_ticks, min_amount_milli);
        }
    }
}

fn maybe_emit_resource_interval(
    out: &mut Vec<ResourceInterval>,
    kind: ResourceIssueKind,
    s: OpenResourceStreak,
    min_ticks: u64,
    min_amount_milli: i64,
) {
    let start_tick = s.first_tick.saturating_sub(1);
    let end_tick = s.last_active_tick;
    let dur = end_tick.saturating_sub(start_tick);
    if dur < min_ticks || s.active_ticks * 100 < dur * 80 {
        return;
    }
    if min_amount_milli > 0 && s.amount_milli < min_amount_milli {
        return;
    }
    let (amount, pct) = match kind {
        ResourceIssueKind::UnspentMass => {
            let avg_stored = (s.amount_milli / s.active_ticks.max(1) as i64) / SCALE;
            (avg_stored, s.peak_pct)
        }
        ResourceIssueKind::MassStall | ResourceIssueKind::EnergyStall => {
            let avg_pct = s.sum_pct / s.active_ticks.max(1) as i64;
            (s.amount_milli / SCALE, avg_pct)
        }
        ResourceIssueKind::MassOverflow | ResourceIssueKind::EnergyOverflow => (s.amount_milli / SCALE, s.peak_pct),
    };
    out.push(ResourceInterval { kind, start_tick, end_tick, amount, pct });
}

#[allow(clippy::too_many_arguments)]
fn close_expired_unit_streaks(
    open: &mut BTreeMap<UnitId, OpenUnitStreak>,
    out: &mut Vec<IdleUnitInterval>,
    still_idle: &BTreeSet<UnitId>,
    world: &Skirmish,
    tick: u64,
    gap_ticks: u64,
    min_ticks: u64,
    is_factory: bool,
) {
    let to_close: Vec<UnitId> = open
        .iter()
        .filter_map(|(&uid, s)| {
            if still_idle.contains(&uid) {
                return None;
            }
            let alive = world.unit(uid).is_some_and(|u| u.alive);
            if !alive || tick.saturating_sub(s.last_active_tick) > gap_ticks { Some(uid) } else { None }
        })
        .collect();
    for uid in to_close {
        if let Some(s) = open.remove(&uid) {
            maybe_emit_unit_interval(out, s, min_ticks, is_factory);
        }
    }
}

fn maybe_emit_unit_interval(out: &mut Vec<IdleUnitInterval>, s: OpenUnitStreak, min_ticks: u64, is_factory: bool) {
    let start_tick = s.first_tick.saturating_sub(1);
    let end_tick = s.last_active_tick;
    let dur = end_tick.saturating_sub(start_tick);
    if dur < min_ticks || s.active_ticks * 100 < dur * 85 {
        return;
    }
    // Rough FA build-power mass conversion: ~0.2 mass per build-power-second for factories,
    // ~0.15 for engineers (e.g. T1 factory build_rate=20 -> 4 mass/s -> 480 mass over 2 min).
    let secs = dur as i64 / TICK_HZ as i64;
    let factor = if is_factory { 20 } else { 15 };
    let estimated_mass_missed = (s.build_rate.max(1) * secs * factor / 100).max(1);
    out.push(IdleUnitInterval {
        unit_id: s.unit_id,
        unit_type: s.unit_type,
        unit_name: s.unit_name,
        tier: s.tier,
        start_tick,
        end_tick,
        pos: s.pos,
        estimated_mass_missed,
    });
}

// ---------------------------------------------------------------------------
// Reference runner & full analysis entry point
// ---------------------------------------------------------------------------

fn run_reference(
    rep: &Replay,
    catalog: Catalog,
    map: &MapContext,
    thresholds: &CoachThresholds,
    pool: Option<Arc<WorkerPool>>,
) -> Result<(Vec<ArmyTracker>, ReferenceMeta), String> {
    let max_ticks = rep.final_tick.min(thresholds.reference_max_ticks);
    let mut world = rep.header.build_world(catalog, map, "reference run")?;
    if pool.is_some() {
        world.set_worker_pool(pool);
    }
    let (mut ais, kind) = if let Some(src) = &rep.header.mission {
        let m = crate::mission::Mission::parse(src)?;
        (crate::mission::ai_armies(&m, Some("hard"))?, "hard_ai_mission".to_string())
    } else {
        let ais: Vec<ScriptedAi> =
            world.armies().iter().map(|a| ScriptedAi::with_difficulty(a.id, Difficulty::Hard)).collect();
        (ais, "hard_ai_mirror".to_string())
    };
    let mut obs = MatchObserver::new(thresholds.clone(), world.armies().len(), true);
    obs.observe(&world);
    while world.tick() < max_ticks && world.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut world);
        }
        world.step();
        obs.observe(&world);
    }
    obs.finish(&world);
    let meta = ReferenceMeta {
        kind,
        enabled: true,
        ticks: world.tick(),
        map_id: rep.header.map_id.clone(),
        seed: rep.header.seed,
    };
    Ok((obs.armies, meta))
}

/// Pure, deterministic post-game analysis of `rep`.
///
/// Re-simulates `rep` via [`Replay::resimulate`] (verifying all checkpoints and the final
/// hash) and, when `opts.with_reference` is set, runs the same-map Hard AI mirror reference.
/// Produces an identical report on 1 thread and N threads.
pub fn analyze_replay(
    rep: &Replay,
    catalog: Catalog,
    map: &MapContext,
    opts: &AnalyzeOptions,
) -> Result<CoachReport, String> {
    if rep.header.rules != RULES_VERSION {
        return Err(crate::legacy::refusal(Path::new("this replay"), rep.header.rules)
            .unwrap_or_else(|| format!("replay uses rules v{} (this build is v{RULES_VERSION})", rep.header.rules)));
    }
    let pool = (opts.threads > 1).then(|| Arc::new(WorkerPool::new(opts.threads)));
    let ref_catalog = opts.with_reference.then(|| catalog.clone());

    // Pre-count commands per army for APM.
    let n_armies = rep.header.setups.len();
    let mut cmd_counts = vec![0u64; n_armies];
    for c in rep.commands.iter().filter(|c| c.tick < rep.final_tick) {
        if let Some(slot) = cmd_counts.get_mut(usize::from(c.army)) {
            *slot += 1;
        }
    }

    let mut obs = MatchObserver::new(opts.thresholds.clone(), n_armies, false);
    let (final_world, verify) = rep.resimulate(catalog, map, pool.clone(), &mut |w| obs.observe(w))?;
    obs.finish(&final_world);

    let (ref_armies, ref_meta) = if let Some(rcat) = ref_catalog {
        run_reference(rep, rcat, map, &opts.thresholds, pool)?
    } else {
        (
            Vec::new(),
            ReferenceMeta {
                kind: "none".to_string(),
                enabled: false,
                ticks: 0,
                map_id: rep.header.map_id.clone(),
                seed: rep.header.seed,
            },
        )
    };

    let result = final_world.result();
    let winner = match result {
        Some(GameResult::Victory(a)) => Some(a),
        _ => None,
    };
    let draw = result == Some(GameResult::Draw);
    let selected_player = crate::achievements::perspective_of(rep);
    let minutes_x10 = ((verify.ticks * 10) / (60 * TICK_HZ)).max(1);

    let mut players = Vec::with_capacity(final_world.armies().len());
    for (ai, a) in final_world.armies().iter().enumerate() {
        let mut tr = std::mem::take(&mut obs.armies[ai]);
        let ref_tr = ref_armies.get(ai);
        let ref_curve = ref_tr.map(|r| r.eco_curve.clone()).unwrap_or_default();

        // Sort intervals deterministically.
        tr.idle_factories.sort_by_key(|x| (x.start_tick, x.end_tick, x.unit_id));
        tr.idle_engineers.sort_by_key(|x| (x.start_tick, x.end_tick, x.unit_id));
        tr.resource_intervals.sort_by_key(|x| (x.start_tick, x.end_tick, x.kind));
        tr.engagements.sort_by_key(|x| (x.start_tick, x.end_tick));

        // Average mass income over overlapping period with reference (apples-to-apples).
        let tick_avg_mass_milli_s =
            if tr.income_ticks > 0 { (tr.sum_mass_income_milli_s / tr.income_ticks as i128) as i64 } else { 0 };
        let (avg_mass_milli_s, ref_avg_milli_s, eco_vs_ref_pct) =
            compute_eco_vs_ref(&tr.eco_curve, &ref_curve, tick_avg_mass_milli_s);

        // Build milestones list comparing player vs reference.
        let milestones: Vec<Milestone> = MilestoneKind::ALL
            .into_iter()
            .filter_map(|mk| {
                let p = tr.milestones.get(&mk);
                let r = ref_tr.and_then(|rt| rt.milestones.get(&mk));
                if p.is_none() && r.is_none() {
                    return None;
                }
                Some(Milestone {
                    kind: mk,
                    player_tick: p.map(|(t, _, _)| *t),
                    ref_tick: r.map(|(t, _, _)| *t),
                    unit_type: p.map(|(_, ut, _)| ut.clone()),
                    pos: p.map(|(_, _, pos)| *pos),
                })
            })
            .collect();

        // Build prioritised findings list.
        let mut findings = build_findings(
            &opts.thresholds,
            a.start,
            &tr.idle_factories,
            &tr.idle_engineers,
            &tr.resource_intervals,
            &tr.engagements,
            &tr.eco_curve,
            &ref_curve,
        );
        findings.sort_by(|x, y| {
            y.severity
                .cmp(&x.severity)
                .then_with(|| y.impact_score.cmp(&x.impact_score))
                .then_with(|| x.start_tick.cmp(&y.start_tick))
                .then_with(|| x.kind.cmp(&y.kind))
                .then_with(|| x.unit_id.cmp(&y.unit_id))
        });
        for (idx, f) in findings.iter_mut().enumerate() {
            f.id = (idx + 1) as u32;
        }
        let top_leaks: Vec<usize> = (0..findings.len().min(opts.thresholds.top_leaks_count)).collect();

        let won = winner.is_some_and(|w| w == a.id || final_world.are_allies(w, a.id));
        let faction_key = final_world
            .catalog()
            .factions
            .get(a.faction)
            .map(|f| f.key.clone())
            .unwrap_or_else(|| format!("faction{}", a.faction));
        let faction_name = crate::vault::sim_faction_label(a.faction);
        let army_mass_killed = tr.army_mass_killed_milli / SCALE;
        let army_mass_lost = tr.army_mass_lost_milli / SCALE;
        // apm_x10 = actions * 100 / minutes_x10 (since minutes_x10 = minutes * 10)
        let apm_x10 = ((cmd_counts.get(ai).copied().unwrap_or(0) as i128 * 100) / minutes_x10 as i128) as i64;

        players.push(PlayerReport {
            army: a.id,
            name: a.name.clone(),
            faction_index: a.faction,
            faction_key,
            faction_name,
            team: a.team,
            defeated: a.defeated,
            won,
            summary: PlayerSummary {
                mass_collected: tr.mass_collected_milli / SCALE,
                mass_spent: tr.mass_spent_milli / SCALE,
                mass_wasted: tr.mass_wasted_milli / SCALE,
                energy_collected: tr.energy_collected_milli / SCALE,
                energy_spent: tr.energy_spent_milli / SCALE,
                energy_wasted: tr.energy_wasted_milli / SCALE,
                peak_mass_income_milli_s: tr.peak_mass_income_milli_s,
                peak_energy_income_milli_s: tr.peak_energy_income_milli_s,
                avg_mass_income_milli_s: avg_mass_milli_s,
                ref_avg_mass_income_milli_s: ref_avg_milli_s,
                eco_vs_ref_pct,
                idle_factory_ticks: tr.total_idle_factory_ticks,
                idle_engineer_ticks: tr.total_idle_engineer_ticks,
                mass_overflow_ticks: tr.total_mass_overflow_ticks,
                energy_overflow_ticks: tr.total_energy_overflow_ticks,
                mass_stall_ticks: tr.total_mass_stall_ticks,
                energy_stall_ticks: tr.total_energy_stall_ticks,
                units_built: a.units_built,
                units_lost: a.units_lost,
                kills: a.kills,
                army_mass_killed,
                army_mass_lost,
                net_army_trade: army_mass_killed - army_mass_lost,
                apm_x10,
                mass_given: final_world.team_shares().totals(a.id, crate::skirmish::team_share::SHARE_MASS).0 / SCALE,
                mass_received: final_world.team_shares().totals(a.id, crate::skirmish::team_share::SHARE_MASS).1
                    / SCALE,
                energy_given: final_world.team_shares().totals(a.id, crate::skirmish::team_share::SHARE_ENERGY).0
                    / SCALE,
                energy_received: final_world.team_shares().totals(a.id, crate::skirmish::team_share::SHARE_ENERGY).1
                    / SCALE,
            },
            eco_curve: tr.eco_curve,
            reference_curve: ref_curve,
            idle_factories: tr.idle_factories,
            idle_engineers: tr.idle_engineers,
            resource_intervals: tr.resource_intervals,
            engagements: tr.engagements,
            milestones,
            build_order: tr.build_order,
            findings,
            top_leaks,
        });
    }

    Ok(CoachReport {
        replay_digest: crate::achievements::replay_digest(rep),
        map_id: rep.header.map_id.clone(),
        map_name: map.map_name.clone(),
        seed: rep.header.seed,
        rules: rep.header.rules,
        final_tick: verify.ticks,
        final_hash: verify.final_hash,
        winner,
        draw,
        selected_player,
        reference: ref_meta,
        players,
    })
}

fn compute_eco_vs_ref(player: &[EcoSample], reference: &[EcoSample], fallback_avg: i64) -> (i64, i64, i64) {
    if player.is_empty() || reference.is_empty() {
        return (fallback_avg, 0, 0);
    }
    let mut sum_p: i128 = 0;
    let mut sum_r: i128 = 0;
    let mut count: i128 = 0;
    let mut ri = 0usize;
    for ps in player {
        while ri + 1 < reference.len() && reference[ri].tick < ps.tick {
            ri += 1;
        }
        if let Some(rs) = reference.get(ri)
            && rs.tick == ps.tick
        {
            sum_p += ps.mass_income_milli_s as i128;
            sum_r += rs.mass_income_milli_s as i128;
            count += 1;
        }
    }
    if count == 0 || sum_r <= 0 {
        return (fallback_avg, 0, 0);
    }
    let player_avg = (sum_p / count) as i64;
    let ref_avg = (sum_r / count) as i64;
    let pct = ((sum_p * 100) / sum_r).min(999) as i64;
    (player_avg, ref_avg, pct)
}

#[allow(clippy::too_many_arguments)]
fn build_findings(
    th: &CoachThresholds,
    base_pos: (i64, i64),
    idle_factories: &[IdleUnitInterval],
    idle_engineers: &[IdleUnitInterval],
    resources: &[ResourceInterval],
    engagements: &[ArmyTrade],
    eco_curve: &[EcoSample],
    ref_curve: &[EcoSample],
) -> Vec<Finding> {
    let mut out = Vec::new();

    for f in idle_factories {
        let dur = f.duration_ticks();
        let sev = if dur >= th.idle_factory_high_ticks { Severity::High } else { Severity::Medium };
        out.push(Finding {
            id: 0,
            kind: FindingKind::IdleFactory,
            severity: sev,
            start_tick: f.start_tick,
            end_tick: f.end_tick,
            impact_mass: f.estimated_mass_missed,
            impact_score: f.estimated_mass_missed + (dur as i64 / 2),
            unit_id: (f.unit_id != 0).then_some(f.unit_id),
            unit_type: Some(f.unit_type.clone()),
            unit_name: Some(f.unit_name.clone()),
            pos: Some(f.pos),
            metric_primary: f.estimated_mass_missed,
            metric_secondary: (dur / TICK_HZ) as i64,
        });
    }

    for e in idle_engineers {
        let dur = e.duration_ticks();
        let sev = if dur >= th.idle_engineer_high_ticks { Severity::Medium } else { Severity::Low };
        out.push(Finding {
            id: 0,
            kind: FindingKind::IdleEngineer,
            severity: sev,
            start_tick: e.start_tick,
            end_tick: e.end_tick,
            impact_mass: e.estimated_mass_missed,
            impact_score: e.estimated_mass_missed,
            unit_id: (e.unit_id != 0).then_some(e.unit_id),
            unit_type: Some(e.unit_type.clone()),
            unit_name: Some(e.unit_name.clone()),
            pos: Some(e.pos),
            metric_primary: e.estimated_mass_missed,
            metric_secondary: (dur / TICK_HZ) as i64,
        });
    }

    for r in resources {
        let dur = r.duration_ticks();
        let (kind, sev, impact_mass, score, m1, m2) = match r.kind {
            ResourceIssueKind::MassOverflow => {
                let sev = if dur >= th.mass_overflow_high_ticks || r.amount >= th.mass_overflow_high_wasted {
                    Severity::High
                } else {
                    Severity::Medium
                };
                (FindingKind::MassOverflow, sev, r.amount, r.amount + (dur as i64), r.amount, r.pct)
            }
            ResourceIssueKind::EnergyOverflow => {
                let sev = if dur >= th.energy_overflow_high_ticks { Severity::Medium } else { Severity::Low };
                let eq = r.amount / 100;
                (FindingKind::EnergyOverflow, sev, eq, eq / 2, r.amount, r.pct)
            }
            ResourceIssueKind::UnspentMass => {
                let sev = if r.amount >= th.unspent_mass_min_stored * 2 { Severity::Medium } else { Severity::Low };
                (FindingKind::UnspentMass, sev, r.amount / 2, r.amount / 2, r.amount, r.pct)
            }
            ResourceIssueKind::MassStall => {
                let sev = if dur >= th.mass_stall_min_ticks * 2 { Severity::Medium } else { Severity::Low };
                (FindingKind::MassStall, sev, r.amount, r.amount / 2 + dur as i64 / 4, r.amount, r.pct)
            }
            ResourceIssueKind::EnergyStall => {
                let sev = if dur >= th.energy_stall_min_ticks * 2 { Severity::High } else { Severity::Medium };
                let eq = (dur as i64 / TICK_HZ as i64) * 10;
                (FindingKind::EnergyStall, sev, eq, eq * 2, r.amount, r.pct)
            }
        };
        out.push(Finding {
            id: 0,
            kind,
            severity: sev,
            start_tick: r.start_tick,
            end_tick: r.end_tick,
            impact_mass,
            impact_score: score,
            unit_id: None,
            unit_type: None,
            unit_name: None,
            pos: Some(base_pos),
            metric_primary: m1,
            metric_secondary: m2,
        });
    }

    for tr in engagements {
        let deficit = tr.mass_lost - tr.mass_killed;
        if tr.mass_lost >= th.bad_trade_min_loss
            && deficit >= th.bad_trade_min_deficit
            && tr.efficiency_pct <= th.bad_trade_max_eff_pct
        {
            let sev = if deficit >= th.bad_trade_high_deficit { Severity::High } else { Severity::Medium };
            out.push(Finding {
                id: 0,
                kind: FindingKind::BadTrade,
                severity: sev,
                start_tick: tr.start_tick,
                end_tick: tr.end_tick,
                impact_mass: deficit,
                impact_score: deficit,
                unit_id: None,
                unit_type: None,
                unit_name: None,
                pos: Some(tr.pos),
                metric_primary: tr.mass_lost,
                metric_secondary: tr.mass_killed,
            });
        }
    }

    // Eco lag vs Hard AI reference (sustained window after eco_behind_start_tick).
    if !eco_curve.is_empty() && !ref_curve.is_empty() {
        let mut start: Option<u64> = None;
        let mut last: u64 = 0;
        let mut sum_p: i128 = 0;
        let mut sum_r: i128 = 0;
        let mut samples: u64 = 0;
        let mut ri = 0usize;
        let min_ref = th.eco_behind_min_ref_mass_s * SCALE;

        let flush = |out: &mut Vec<Finding>, start: &mut Option<u64>, last: u64, sp: i128, sr: i128, cnt: u64| {
            let Some(st) = start.take() else { return };
            let dur = last.saturating_sub(st);
            if dur < th.eco_behind_min_ticks || cnt == 0 || sr <= 0 {
                return;
            }
            let pct = ((sp * 100) / sr) as i64;
            let avg_gap_milli_s = ((sr - sp) / cnt as i128).max(0) as i64;
            let shortfall_mass = (avg_gap_milli_s as i128 * (dur / TICK_HZ) as i128 / SCALE as i128) as i64;
            let sev = if pct <= 50 && shortfall_mass >= 800 { Severity::High } else { Severity::Medium };
            out.push(Finding {
                id: 0,
                kind: FindingKind::EcoBehind,
                severity: sev,
                start_tick: st,
                end_tick: last,
                impact_mass: shortfall_mass,
                impact_score: shortfall_mass / 2,
                unit_id: None,
                unit_type: None,
                unit_name: None,
                pos: Some(base_pos),
                metric_primary: pct,
                metric_secondary: shortfall_mass,
            });
        };

        for ps in eco_curve {
            if ps.tick < th.eco_behind_start_tick {
                continue;
            }
            while ri + 1 < ref_curve.len() && ref_curve[ri].tick < ps.tick {
                ri += 1;
            }
            let Some(rs) = ref_curve.get(ri) else { break };
            if rs.tick != ps.tick {
                continue;
            }
            let behind = rs.mass_income_milli_s >= min_ref
                && ps.mass_income_milli_s * 100 < rs.mass_income_milli_s * th.eco_behind_pct;
            if behind {
                if start.is_none() {
                    start = Some(ps.tick);
                    sum_p = 0;
                    sum_r = 0;
                    samples = 0;
                }
                last = ps.tick;
                sum_p += ps.mass_income_milli_s as i128;
                sum_r += rs.mass_income_milli_s as i128;
                samples += 1;
            } else {
                flush(&mut out, &mut start, last, sum_p, sum_r, samples);
            }
        }
        flush(&mut out, &mut start, last, sum_p, sum_r, samples);
    }

    out
}

// ---------------------------------------------------------------------------
// Canonical deterministic JSON & plain-text formatting
// ---------------------------------------------------------------------------

fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_eco_curve_json(out: &mut String, curve: &[EcoSample]) {
    out.push('[');
    for (i, s) in curve.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"tick\":{},\"mass_income_milli_s\":{},\"mass_spend_milli_s\":{},\"mass_stored\":{},\"mass_cap\":{},\"energy_income_milli_s\":{},\"energy_spend_milli_s\":{},\"energy_stored\":{},\"energy_cap\":{},\"army_value\":{},\"units\":{}}}",
            s.tick,
            s.mass_income_milli_s,
            s.mass_spend_milli_s,
            s.mass_stored,
            s.mass_cap,
            s.energy_income_milli_s,
            s.energy_spend_milli_s,
            s.energy_stored,
            s.energy_cap,
            s.army_value,
            s.units,
        ));
    }
    out.push(']');
}

fn push_opt_pos_json(out: &mut String, pos: Option<(i64, i64)>) {
    match pos {
        Some((x, z)) => out.push_str(&format!("[{x},{z}]")),
        None => out.push_str("null"),
    }
}

impl CoachReport {
    /// Canonical, byte-identical JSON representation. When `only_player` is `Some(p)`,
    /// only that player's section is emitted in `players`.
    pub fn to_json(&self, only_player: Option<ArmyId>) -> String {
        let mut o = String::with_capacity(8192);
        o.push_str("{\"schema\":");
        json_str(&mut o, REPORT_SCHEMA);
        o.push_str(",\"replay_digest\":");
        json_str(&mut o, &self.replay_digest);
        o.push_str(",\"map_id\":");
        json_str(&mut o, &self.map_id);
        o.push_str(",\"map_name\":");
        json_str(&mut o, &self.map_name);
        o.push_str(&format!(
            ",\"seed\":{},\"rules\":{},\"final_tick\":{},\"final_hash\":\"{:016x}\",\"winner\":{},\"draw\":{},\"selected_player\":{},",
            self.seed,
            self.rules,
            self.final_tick,
            self.final_hash,
            self.winner.map_or_else(|| "null".into(), |w| w.to_string()),
            self.draw,
            only_player.or(self.selected_player).map_or_else(|| "null".into(), |p| p.to_string()),
        ));
        o.push_str("\"reference\":{\"kind\":");
        json_str(&mut o, &self.reference.kind);
        o.push_str(",\"label\":");
        json_str(&mut o, &self.reference.description());
        o.push_str(&format!(
            ",\"enabled\":{},\"ticks\":{}}},\"players\":[",
            self.reference.enabled, self.reference.ticks
        ));

        let mut first_p = true;
        for p in &self.players {
            if only_player.is_some_and(|want| p.army != want) {
                continue;
            }
            if !first_p {
                o.push(',');
            }
            first_p = false;
            o.push_str(&format!("{{\"army\":{},\"name\":", p.army));
            json_str(&mut o, &p.name);
            o.push_str(&format!(",\"faction_index\":{},\"faction_key\":", p.faction_index));
            json_str(&mut o, &p.faction_key);
            o.push_str(",\"faction_name\":");
            json_str(&mut o, &p.faction_name);
            o.push_str(&format!(",\"team\":{},\"defeated\":{},\"won\":{},", p.team, p.defeated, p.won));
            let s = &p.summary;
            o.push_str(&format!(
                "\"summary\":{{\"mass_collected\":{},\"mass_spent\":{},\"mass_wasted\":{},\"energy_collected\":{},\"energy_spent\":{},\"energy_wasted\":{},\"peak_mass_income_milli_s\":{},\"peak_energy_income_milli_s\":{},\"avg_mass_income_milli_s\":{},\"ref_avg_mass_income_milli_s\":{},\"eco_vs_ref_pct\":{},\"idle_factory_ticks\":{},\"idle_engineer_ticks\":{},\"mass_overflow_ticks\":{},\"energy_overflow_ticks\":{},\"mass_stall_ticks\":{},\"energy_stall_ticks\":{},\"units_built\":{},\"units_lost\":{},\"kills\":{},\"army_mass_killed\":{},\"army_mass_lost\":{},\"net_army_trade\":{},\"apm_x10\":{},\"mass_given\":{},\"mass_received\":{},\"energy_given\":{},\"energy_received\":{}}},",
                s.mass_collected,
                s.mass_spent,
                s.mass_wasted,
                s.energy_collected,
                s.energy_spent,
                s.energy_wasted,
                s.peak_mass_income_milli_s,
                s.peak_energy_income_milli_s,
                s.avg_mass_income_milli_s,
                s.ref_avg_mass_income_milli_s,
                s.eco_vs_ref_pct,
                s.idle_factory_ticks,
                s.idle_engineer_ticks,
                s.mass_overflow_ticks,
                s.energy_overflow_ticks,
                s.mass_stall_ticks,
                s.energy_stall_ticks,
                s.units_built,
                s.units_lost,
                s.kills,
                s.army_mass_killed,
                s.army_mass_lost,
                s.net_army_trade,
                s.apm_x10,
                s.mass_given,
                s.mass_received,
                s.energy_given,
                s.energy_received,
            ));
            o.push_str("\"eco_curve\":");
            push_eco_curve_json(&mut o, &p.eco_curve);
            o.push_str(",\"reference_curve\":");
            push_eco_curve_json(&mut o, &p.reference_curve);

            o.push_str(",\"idle_factories\":[");
            for (i, x) in p.idle_factories.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(&format!("{{\"unit_id\":{},\"unit_type\":", x.unit_id));
                json_str(&mut o, &x.unit_type);
                o.push_str(",\"unit_name\":");
                json_str(&mut o, &x.unit_name);
                o.push_str(&format!(
                    ",\"tier\":{},\"start_tick\":{},\"end_tick\":{},\"pos\":[{},{}],\"estimated_mass_missed\":{}}}",
                    x.tier, x.start_tick, x.end_tick, x.pos.0, x.pos.1, x.estimated_mass_missed
                ));
            }
            o.push_str("],\"idle_engineers\":[");
            for (i, x) in p.idle_engineers.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(&format!("{{\"unit_id\":{},\"unit_type\":", x.unit_id));
                json_str(&mut o, &x.unit_type);
                o.push_str(",\"unit_name\":");
                json_str(&mut o, &x.unit_name);
                o.push_str(&format!(
                    ",\"tier\":{},\"start_tick\":{},\"end_tick\":{},\"pos\":[{},{}],\"estimated_mass_missed\":{}}}",
                    x.tier, x.start_tick, x.end_tick, x.pos.0, x.pos.1, x.estimated_mass_missed
                ));
            }
            o.push_str("],\"resource_intervals\":[");
            for (i, r) in p.resource_intervals.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str("{\"kind\":");
                json_str(&mut o, r.kind.key());
                o.push_str(&format!(
                    ",\"start_tick\":{},\"end_tick\":{},\"amount\":{},\"pct\":{}}}",
                    r.start_tick, r.end_tick, r.amount, r.pct
                ));
            }
            o.push_str("],\"engagements\":[");
            for (i, e) in p.engagements.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(&format!(
                    "{{\"start_tick\":{},\"end_tick\":{},\"pos\":[{},{}],\"units_lost\":{},\"units_killed\":{},\"mass_lost\":{},\"mass_killed\":{},\"net_mass\":{},\"efficiency_pct\":{},\"verdict\":",
                    e.start_tick,
                    e.end_tick,
                    e.pos.0,
                    e.pos.1,
                    e.units_lost,
                    e.units_killed,
                    e.mass_lost,
                    e.mass_killed,
                    e.net_mass,
                    e.efficiency_pct
                ));
                json_str(&mut o, e.verdict.key());
                o.push('}');
            }
            o.push_str("],\"milestones\":[");
            for (i, m) in p.milestones.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str("{\"kind\":");
                json_str(&mut o, m.kind.key());
                o.push_str(&format!(
                    ",\"player_tick\":{},\"ref_tick\":{},\"unit_type\":",
                    m.player_tick.map_or_else(|| "null".into(), |v| v.to_string()),
                    m.ref_tick.map_or_else(|| "null".into(), |v| v.to_string()),
                ));
                match &m.unit_type {
                    Some(ut) => json_str(&mut o, ut),
                    None => o.push_str("null"),
                }
                o.push_str(",\"pos\":");
                push_opt_pos_json(&mut o, m.pos);
                o.push('}');
            }
            o.push_str("],\"build_order\":[");
            for (i, b) in p.build_order.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(&format!("{{\"tick\":{},\"unit_type\":", b.tick));
                json_str(&mut o, &b.unit_type);
                o.push_str(",\"unit_name\":");
                json_str(&mut o, &b.unit_name);
                o.push_str(&format!(",\"tier\":{},\"pos\":[{},{}]}}", b.tier, b.pos.0, b.pos.1));
            }
            o.push_str("],\"top_leaks\":[");
            for (i, idx) in p.top_leaks.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(&p.findings[*idx].id.to_string());
            }
            o.push_str("],\"findings\":[");
            for (i, f) in p.findings.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                o.push_str(&format!("{{\"id\":{},\"kind\":", f.id));
                json_str(&mut o, f.kind.key());
                o.push_str(",\"severity\":");
                json_str(&mut o, f.severity.key());
                o.push_str(&format!(",\"start_tick\":{},\"end_tick\":{},\"start_time\":", f.start_tick, f.end_tick));
                json_str(&mut o, &fmt_ticks(f.start_tick));
                o.push_str(",\"end_time\":");
                json_str(&mut o, &fmt_ticks(f.end_tick));
                o.push_str(&format!(
                    ",\"impact_mass\":{},\"impact_score\":{},\"unit_id\":{},\"unit_type\":",
                    f.impact_mass,
                    f.impact_score,
                    f.unit_id.map_or_else(|| "null".into(), |v| v.to_string()),
                ));
                match &f.unit_type {
                    Some(ut) => json_str(&mut o, ut),
                    None => o.push_str("null"),
                }
                o.push_str(",\"pos\":");
                push_opt_pos_json(&mut o, f.pos);
                o.push_str(&format!(
                    ",\"metric_primary\":{},\"metric_secondary\":{},\"title\":",
                    f.metric_primary, f.metric_secondary
                ));
                json_str(&mut o, &f.title());
                o.push_str(",\"detail\":");
                json_str(&mut o, &f.detail());
                o.push_str(",\"tip\":");
                json_str(&mut o, &f.tip());
                o.push('}');
            }
            o.push_str("]}");
        }
        o.push_str("]}");
        o
    }

    /// Plain-text report for headless `farust coach <replay>`.
    pub fn format_text(&self, only_player: Option<ArmyId>) -> String {
        let mut out = String::new();
        out.push_str(&format!("=== {} ===\n", crate::loc::tr("ui.analysis", "MATCH ANALYSIS")));
        out.push_str(&format!(
            "map:       {} ({})  seed={}  duration={} ({} ticks)  hash={:016x}\n",
            self.map_id,
            self.map_name,
            self.seed,
            fmt_ticks(self.final_tick),
            self.final_tick,
            self.final_hash
        ));
        out.push_str(&format!("reference: {}\n", self.reference.description()));

        for p in &self.players {
            if only_player.is_some_and(|want| p.army != want) {
                continue;
            }
            let status = if p.won {
                "WIN"
            } else if self.draw {
                "DRAW"
            } else if p.defeated {
                "LOSS"
            } else {
                "UNFINISHED"
            };
            out.push_str(&format!(
                "\n--- Army {}: {} ({}) [team {}, {}] ---\n",
                p.army, p.name, p.faction_name, p.team, status
            ));
            let s = &p.summary;
            out.push_str(&format!(
                "  economy: mass +{} / spent {} / wasted {}  |  avg {:.1}/s (ref {:.1}/s, {}%)  |  peak {:.1} m/s, {:.0} e/s\n",
                s.mass_collected,
                s.mass_spent,
                s.mass_wasted,
                s.avg_mass_income_milli_s as f64 / SCALE as f64,
                s.ref_avg_mass_income_milli_s as f64 / SCALE as f64,
                s.eco_vs_ref_pct,
                s.peak_mass_income_milli_s as f64 / SCALE as f64,
                s.peak_energy_income_milli_s as f64 / SCALE as f64,
            ));
            out.push_str(&format!(
                "  idle:    factories {}  |  engineers {}  |  overflow: mass {}, energy {}  |  stalls: mass {}, energy {}\n",
                fmt_ticks(s.idle_factory_ticks),
                fmt_ticks(s.idle_engineer_ticks),
                fmt_ticks(s.mass_overflow_ticks),
                fmt_ticks(s.energy_overflow_ticks),
                fmt_ticks(s.mass_stall_ticks),
                fmt_ticks(s.energy_stall_ticks),
            ));
            out.push_str(&format!(
                "  combat:  built {} / lost {} / kills {}  |  army mass killed {} vs lost {} (net {:+})  |  APM {:.1}\n",
                s.units_built,
                s.units_lost,
                s.kills,
                s.army_mass_killed,
                s.army_mass_lost,
                s.net_army_trade,
                s.apm_x10 as f64 / 10.0,
            ));
            if s.mass_given + s.mass_received + s.energy_given + s.energy_received > 0 {
                out.push_str(&format!(
                    "  sharing: gave mass {} / energy {}  |  received mass {} / energy {}\n",
                    s.mass_given, s.energy_given, s.mass_received, s.energy_received,
                ));
            }

            if p.findings.is_empty() {
                out.push_str(&format!("  leaks:   {}\n", crate::loc::tr("coach.no_leaks", "No major leaks detected.")));
            } else {
                out.push_str(&format!(
                    "  {} ({} total):\n",
                    crate::loc::tr("coach.top_leaks", "TOP LEAKS"),
                    p.findings.len()
                ));
                for &idx in &p.top_leaks {
                    let f = &p.findings[idx];
                    out.push_str(&format!(
                        "    #{} [{}] {} ({}-{}) — {}\n       -> {}\n",
                        f.id,
                        f.severity.label(),
                        f.title(),
                        fmt_ticks(f.start_tick),
                        fmt_ticks(f.end_tick),
                        f.detail(),
                        f.tip(),
                    ));
                }
                if p.findings.len() > p.top_leaks.len() {
                    out.push_str("  all findings:\n");
                    for f in p.findings.iter().skip(p.top_leaks.len()) {
                        out.push_str(&format!(
                            "    #{} [{}] {} ({}-{}) — {}\n",
                            f.id,
                            f.severity.label(),
                            f.title(),
                            fmt_ticks(f.start_tick),
                            fmt_ticks(f.end_tick),
                            f.detail(),
                        ));
                    }
                }
            }

            if !p.milestones.is_empty() {
                out.push_str("  timings:\n");
                for m in &p.milestones {
                    let pt = m.player_tick.map(fmt_ticks).unwrap_or_else(|| "-".into());
                    let rt = m.ref_tick.map(fmt_ticks).unwrap_or_else(|| "-".into());
                    out.push_str(&format!("    {:<22} player {:>5}   ref {:>5}\n", m.kind.label(), pt, rt));
                }
            }

            if !p.engagements.is_empty() {
                out.push_str("  engagements:\n");
                for e in &p.engagements {
                    out.push_str(&format!(
                        "    {}-{}  lost {:>5}  killed {:>5}  net {:>+6}  ({:>3}% {})\n",
                        fmt_ticks(e.start_tick),
                        fmt_ticks(e.end_tick),
                        e.mass_lost,
                        e.mass_killed,
                        e.net_mass,
                        e.efficiency_pct,
                        e.verdict.label(),
                    ));
                }
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// CLI: `farust coach <replay> | suite`
// ---------------------------------------------------------------------------

pub fn cmd_coach(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust coach <REPLAY> [GAME_DIR] [--player N] [--threads N] [--no-reference] [--thresholds FILE] [--json]\n\
         \x20      farust coach suite [GAME_DIR] [--threads N] [--synthetic] [--json]";
    let Some(first) = args.get(2).map(String::as_str) else {
        return Err(USAGE.into());
    };
    if first == "suite" {
        return suite::cmd_coach_suite(args);
    }

    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    let json = has("--json");
    let no_ref = has("--no-reference");
    let player: Option<ArmyId> =
        flag("--player").map(|s| s.parse::<ArmyId>().map_err(|_| "bad --player (expected army index)")).transpose()?;
    let threads: usize =
        flag("--threads").map(|s| s.parse::<usize>().map_err(|_| "bad --threads")).transpose()?.unwrap_or(1).max(1);
    let thresholds = match flag("--thresholds") {
        Some(p) => CoachThresholds::load(Path::new(&p))?,
        None => CoachThresholds::default(),
    };

    // Positional args: REPLAY [GAME_DIR]
    let mut pos = Vec::new();
    let mut i = 2;
    while i < args.len() {
        let a = &args[i];
        if matches!(a.as_str(), "--json" | "--no-reference") {
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            i += 2;
            continue;
        }
        pos.push(a.as_str());
        i += 1;
    }
    let replay_path = Path::new(pos.first().copied().ok_or(USAGE)?);
    let game_dir = pos.get(1).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);

    let rep = Replay::load(replay_path)?;
    if let Some(msg) = crate::legacy::refusal(replay_path, rep.header.rules) {
        return Err(msg);
    }
    if let Some(p) = player
        && usize::from(p) >= rep.header.setups.len()
    {
        return Err(format!("army {p} is not in this replay (0..{})", rep.header.setups.len()));
    }
    let (catalog, map) = crate::achievements::load_for_replay(&rep, &game_dir)?;
    let opts = AnalyzeOptions { thresholds, with_reference: !no_ref, threads };
    let report = analyze_replay(&rep, catalog, &map, &opts)?;
    let focus = player.or(report.selected_player);
    if json {
        println!("{}", report.to_json(player));
    } else {
        print!("{}", report.format_text(focus));
    }
    Ok(())
}
