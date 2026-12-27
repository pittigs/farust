//! Phases 6, 8, 10, 12 & 16 multi-army deterministic skirmish world.
//!
//! Fixed-tick (10 Hz) integer-only RTS core reading unit stats directly from
//! original `*_unit.bp` files:
//! - Multi-army & team-based economies (mass/energy stockpiles, storage caps, income/drain,
//!   Hydrocarbon plants, Mass/Energy Storage, and adjacency bonuses)
//! - Commanders, T1/T2/T3 Engineers (build, repair, assist, wreck reclaim, Overcharge)
//! - Full Tech 1->2->3 factory/extractor/shield upgrade chains & T4 Experimentals
//! - Multi-domain units & movement (`Land`, `Naval`, `Amphibious`, `Air`)
//! - Energy-draining bubble shields, Tactical & Strategic Missiles + TMD/SMD defense,
//!   and unit veterancy
//! - Deterministic `SpatialGrid`, bounded `FlowFieldCache` group routing, and parallel
//!   deterministic target acquisition with bit-identical `1t == Nt` state hashes.
//!
//! Reading guide: [`Skirmish`] is the world; [`Skirmish::step`] advances one tick in a fixed
//! system order (commands → economy → fields → construction → layers → movement → intel →
//! weapons → projectiles → cleanup → mission / mode / map script); every external input is
//! a [`Command`] queued with [`Skirmish::issue`] or applied by lockstep / replay with
//! [`Skirmish::apply_command_direct`]; [`Skirmish::state_hash`] is the hash peers, replays
//! and golden tests compare. [`Catalog`] (unit types from blueprints) and [`MapContext`]
//! (grids, mass points, terrain) are built once per match. A change to what this module
//! computes is a rules change: bump [`RULES_VERSION`] (see CONTRIBUTING.md). Content-faction
//! mechanics and their tests live in `skirmish/`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use crate::blueprint::{self, Value};
use crate::combat;
use crate::economy::ConstructionProject;
use crate::flowfield::{self, FlowFieldCache, NavDomain, NavLayer};
use crate::formation::{self, Formation};
use crate::hpath::{self, NavHierarchy};
use crate::jobs::WorkerPool;
use crate::lua_vm::CatExpr;
use crate::mods;
use crate::pathfinding::{PathGrid, PathRequest};
use crate::roster;
use crate::scd;
use crate::scenario;
use crate::scmap::ScMap;
use crate::sim::{SCALE, TICK_HZ, Vec2};
use crate::spatial::{SPATIAL_CELL_MILLI, SpatialGrid};
use crate::terrain::HeightField;

#[cfg(test)]
mod aa52_tests;
mod abilities;
#[cfg(test)]
mod ability_tests;
pub mod adjacency;
#[cfg(test)]
mod adjacency_tests;
#[cfg(test)]
mod arty193_tests;
#[cfg(test)]
mod enhancement_audit_tests;
#[cfg(test)]
mod field_tests;
pub mod fields;
mod intel_gate;
#[cfg(test)]
mod intel_gate_tests;
#[cfg(test)]
mod layer_tests;
pub mod layers;
#[cfg(test)]
mod movement_tests;
#[cfg(test)]
mod parity152_tests;
#[cfg(test)]
mod pathing190_tests;
mod props;
#[cfg(test)]
mod reach57_tests;
pub mod salvage;
#[cfg(test)]
mod salvage_tests;
#[cfg(test)]
mod smooth52_tests;
mod state_dump;
pub mod team_share;
#[cfg(test)]
mod team_share_tests;
#[cfg(test)]
mod unfinished213_tests;
mod unit_map;
pub use abilities::{
    ActiveBuff, AuraSpec, BuffAffect, BuffDef, BuffMod, BuffRef, BuffStacks, MissileSpec, ShieldSpec, ShieldTiming,
    TeleportSpec, buff_calc,
};
pub use adjacency::{
    ADJ_PPM, AdjAffect, AdjLink, AdjState, AdjacencyTable, is_adjacency_pair_in, preview_adjacency_links,
    unit_adjacency_links,
};
pub use layers::{EnhLayers, LayerSpec, LayerState, UnitLayers};
pub use salvage::{DeployMode, EnhSalvage, SalvageSpec, UnitSalvage};
#[cfg(test)]
pub use state_dump::DebugPerturb;
pub use state_dump::{FieldDiff, StateDump};
use unit_map::UnitMap;

pub type ArmyId = u8;
pub type UnitId = u32;

/// Hash header; updated for Phase 12/16 state.
pub const SKIRMISH_HASH_MAGIC: &[u8] = b"FARUSTSKM3";
/// Default headless game length cap: 60 minutes of game time.
pub const DEFAULT_MAX_TICKS: u64 = 36_000;
/// Path grid resolution in heightmap samples per cell.
pub const GRID_STEP: u32 = 4;
/// Steepest walkable rise between adjacent grid samples (milli-units).
pub const GRID_MAX_SLOPE_MILLI: i64 = 3_600;
/// Extra acquisition radius beyond weapon range for attack-move (milli).
pub const ACQUIRE_BONUS: i64 = 10 * SCALE;
/// Phase 151 (rules 28): ticks an idle mobile turret holds its aim after the unit's last shot
/// before it returns to rest.
pub const TURRET_REST_HOLD_TICKS: u64 = 40;
/// Spacing between units in a formation (milli).
pub const FORMATION_SPACING: i64 = 3 * SCALE;
/// Phase 152 (rules 34): a formation's anchor paces only for members within this many spacings
/// of their slot (and within the block's longer side + 4 spacings)...
pub const FORMATION_PACE_REACH_SPACINGS: i64 = 12;
/// ... and only while it still has at least this many spacings of route ahead.
pub const FORMATION_PACE_ROUTE_SPACINGS: i64 = 10;
/// Phase 190 (rules 35): ground units keep their centre at least `min(radius, this)` outside
/// a structure's or construction site's FA `Footprint` box.
pub const FOOTPRINT_CLEARANCE: i64 = SCALE / 2;
/// Phase 190 (rules 35): a builder at most this far outside build reach walks straight in when
/// the line is clear ([`Skirmish::build_shortcut`]): two 4 m path cells.
pub const BUILD_SHORTCUT: i64 = 8 * SCALE;
/// Snap radius for placing an extractor onto a mass marker or hydro onto hydro marker (milli).
pub const MASS_SNAP: i64 = 8 * SCALE;
/// Energy cost of one ACU Overcharge shot (5000 energy in FA).
pub const OVERCHARGE_ENERGY_COST: i64 = 5_000 * SCALE;
/// Damage of an ACU Overcharge shot.
pub const OVERCHARGE_DAMAGE: i64 = 12_000 * SCALE;
/// Splash radius of an ACU Overcharge shot.
pub const OVERCHARGE_SPLASH: i64 = 2_500;
/// ACU Overcharge range.
pub const OVERCHARGE_RANGE: i64 = 22 * SCALE;

/// Phase 152: an `OverCharge` weapon from the blueprint (all four FA ACUs: `Damage = 12000`,
/// `DamageRadius = 2.5`, `DamageType = 'Overcharge'`, `EnergyRequired = 5000`,
/// SEB-9: FA remote viewing — a targetable satellite granting plain vision
/// (`lua/RemoteViewing.lua`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteViewingSpec {
    /// Satellite vision radius (milli).
    pub radius: i64,
    /// Instant energy cost of (re)targeting (milli).
    pub initial_drain: i64,
}

/// `EnergyDrainPerSecond = 5000`, `EnergyChargeForFirstShot = false`, `MaxRadius = 22`,
/// `MuzzleVelocity = 25`, `RateOfFire = 0.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverchargeSpec {
    pub damage: i64,
    pub splash: i64,
    pub range: i64,
    /// Milli-units per tick.
    pub speed: i64,
    /// `EnergyRequired`, drained *after* each shot (`defaultweapons.lua` `StartEconomyDrain`
    /// runs from `RackSalvoFiringState` once the shot is out; the first shot is free of
    /// charge time because `EnergyChargeForFirstShot = false`).
    pub energy: i64,
    /// `EnergyDrainPerSecond` per tick; the next shot waits until the drain is paid
    /// (`RackSalvoFireReadyState` `WaitFor(self.EconDrain)`).
    pub drain_per_tick: i64,
    /// `1 / RateOfFire` in ticks: `UEL0001_script.lua` `PauseOvercharge` keeps Overcharge
    /// paused that long after every shot.
    pub pause_ticks: u32,
}

impl OverchargeSpec {
    pub const FA_ACU: OverchargeSpec = OverchargeSpec {
        damage: OVERCHARGE_DAMAGE,
        splash: OVERCHARGE_SPLASH,
        range: OVERCHARGE_RANGE,
        speed: 25 * SCALE / TICK_HZ as i64,
        energy: OVERCHARGE_ENERGY_COST,
        drain_per_tick: OVERCHARGE_ENERGY_COST / TICK_HZ as i64,
        pause_ticks: 33,
    };

    fn from_weapon(w: &Value) -> Self {
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let d = Self::FA_ACU;
        let rof = w.get_f64("RateOfFire").filter(|r| *r > 0.0).unwrap_or(0.3);
        let energy = w.get_f64("EnergyRequired").map(q).unwrap_or(d.energy).max(0);
        OverchargeSpec {
            damage: w.get_f64("Damage").map(q).unwrap_or(d.damage),
            splash: w.get_f64("DamageRadius").map(q).unwrap_or(d.splash),
            range: w.get_f64("MaxRadius").map(q).unwrap_or(d.range),
            speed: w.get_f64("MuzzleVelocity").map(|v| q(v) / TICK_HZ as i64).unwrap_or(d.speed).max(1),
            energy,
            drain_per_tick: w
                .get_f64("EnergyDrainPerSecond")
                .map(|v| q(v) / TICK_HZ as i64)
                .unwrap_or(d.drain_per_tick)
                .max(1),
            pause_ticks: (TICK_HZ as f64 / rof).round().max(1.0) as u32,
        }
    }
}
/// Phase 18: Forged Alliance default per-army unit cap.
pub const DEFAULT_UNIT_CAP: u32 = 1000;
/// Phase 18: anti-nuke interceptor cost (projectile blueprint `TIMMissileIntercerptor01`).
pub const ANTI_NUKE_COST_MASS: i64 = 3_600 * SCALE;
pub const ANTI_NUKE_COST_ENERGY: i64 = 360_000 * SCALE;
/// Phase 18: extra reach (beyond both footprints) at which a unit boards a transport.
pub const TRANSPORT_PICKUP_REACH: i64 = 4 * SCALE;
/// Phase 18: jammer false blips re-roll their positions every this many ticks.
pub const JAMMER_BLIP_PERIOD: u64 = 50;

/// Phase 18 victory condition (FA lobby option).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum VictoryCondition {
    /// An army is defeated when its Commander dies (FA default).
    #[default]
    Assassination,
    /// Defeated when every structure and engineer (incl. the Commander) is dead.
    Supremacy,
    /// Defeated when every unit is dead.
    Annihilation,
    /// Nobody is ever defeated; the game runs until the tick limit.
    Sandbox,
}

impl VictoryCondition {
    pub const ALL: [VictoryCondition; 4] = [
        VictoryCondition::Assassination,
        VictoryCondition::Supremacy,
        VictoryCondition::Annihilation,
        VictoryCondition::Sandbox,
    ];
    pub fn code(self) -> u8 {
        match self {
            VictoryCondition::Assassination => 0,
            VictoryCondition::Supremacy => 1,
            VictoryCondition::Annihilation => 2,
            VictoryCondition::Sandbox => 3,
        }
    }
    pub fn from_code(c: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.code() == c)
    }
    pub fn label(self) -> &'static str {
        match self {
            VictoryCondition::Assassination => "assassination",
            VictoryCondition::Supremacy => "supremacy",
            VictoryCondition::Annihilation => "annihilation",
            VictoryCondition::Sandbox => "sandbox",
        }
    }
    /// Parses a CLI / lobby name (case-insensitive, `demoralization` = assassination).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        if s == "demoralization" {
            return Some(VictoryCondition::Assassination);
        }
        Self::ALL.into_iter().find(|v| v.label() == s)
    }
}

/// Phase 103 share condition (FA lobby option `Share`): what happens to a defeated army's
/// units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ShareCondition {
    /// They are destroyed with the army (the pre-Phase-103 rule).
    #[default]
    Destroy,
    /// FA "Full Share": they transfer to the strongest surviving ally (most units, then the
    /// lowest army id); destroyed when no ally is left.
    FullShare,
    /// FA "Share Until Death": destroyed, and every unit the army gave to allies dies too.
    UntilDeath,
    /// They are given to the army that defeated it (the killer of its last unit / Commander);
    /// destroyed when that is unknown or already defeated.
    ToKiller,
}

impl ShareCondition {
    pub const ALL: [ShareCondition; 4] =
        [ShareCondition::Destroy, ShareCondition::FullShare, ShareCondition::UntilDeath, ShareCondition::ToKiller];
    pub fn code(self) -> u8 {
        match self {
            ShareCondition::Destroy => 0,
            ShareCondition::FullShare => 1,
            ShareCondition::UntilDeath => 2,
            ShareCondition::ToKiller => 3,
        }
    }
    pub fn from_code(c: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.code() == c)
    }
    pub fn label(self) -> &'static str {
        match self {
            ShareCondition::Destroy => "destroy",
            ShareCondition::FullShare => "full-share",
            ShareCondition::UntilDeath => "until-death",
            ShareCondition::ToKiller => "to-killer",
        }
    }
    /// Parses a CLI / lobby name (case-insensitive; FA keys `FullShare` / `ShareUntilDeath`).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase().replace('_', "-");
        match s.as_str() {
            "fullshare" | "full" => Some(ShareCondition::FullShare),
            "shareuntildeath" | "share-until-death" => Some(ShareCondition::UntilDeath),
            "killer" => Some(ShareCondition::ToKiller),
            _ => Self::ALL.into_iter().find(|v| v.label() == s),
        }
    }
}

/// Phase 18 game options. Stored in the replay header; `Default` reproduces the
/// pre-Phase-18 rules exactly (assassination, FA unit cap 1000).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GameOptions {
    pub victory: VictoryCondition,
    /// Max live units (+ started constructions) per army; `0` = unlimited.
    pub unit_cap: u32,
    /// Phase 103: what happens to a defeated army's units.
    pub share: ShareCondition,
    /// Phase 197: economy buildings rank up by output (+5 % production per rank, 5 ranks).
    /// A farust-only rule (not in FA). The lobby defaults it on; `Default` (headless
    /// tools, tests, replays of older versions) keeps it off, which reproduces the
    /// original rules bit-exactly.
    pub eco_ranks: bool,
    /// Phase 277: whole-number multiplier (1..=4) on every army's mass production
    /// (extractors, fabricators, Resource Allocation, mission base income). `1` = off.
    pub mass_income_mult: u8,
    /// Phase 277: same for energy production (generators, commander, Resource Allocation).
    pub energy_income_mult: u8,
}

/// Phase 277: income multiplier range (`GameOptions::mass_income_mult` / `energy_income_mult`).
pub const INCOME_MULT_MIN: u8 = 1;
pub const INCOME_MULT_MAX: u8 = 4;

impl Default for GameOptions {
    fn default() -> Self {
        Self {
            victory: VictoryCondition::Assassination,
            unit_cap: DEFAULT_UNIT_CAP,
            share: ShareCondition::Destroy,
            eco_ranks: false,
            mass_income_mult: 1,
            energy_income_mult: 1,
        }
    }
}

/// Phase 197: production bonus (percent) at `rank` (`+5 %` per rank, `+25 %` at rank 5).
pub fn eco_rank_bonus_pct(rank: u8) -> i64 {
    ECO_RANK_PCT * i64::from(rank.min(ECO_RANK_MAX))
}

/// Phase 197: milli-resource of base production (counted before adjacency and before
/// the rank bonus itself) a type with per-tick base rate `rate_per_tick` must produce
/// to advance from `rank` to `rank + 1`; `None` at the top rank. Progress resets at
/// each rank, so the span is the *delta* between cumulative marks (240, 300, 360,
/// 420, 480 s), which puts rank-ups at 4, 9, 15, 22 and 30 minutes of production.
/// Integer only, so no rounding drift accumulates.
pub fn eco_rank_threshold(rate_per_tick: i64, rank: u8) -> Option<i64> {
    if rank >= ECO_RANK_MAX || rate_per_tick <= 0 {
        return None;
    }
    let span = ECO_RANK_CUM_SECS[rank as usize] - if rank == 0 { 0 } else { ECO_RANK_CUM_SECS[(rank - 1) as usize] };
    Some(rate_per_tick * TICK_HZ as i64 * span)
}

/// Phase 197: scales adjacency-scaled production by the rank bonus, integer only.
fn eco_rank_scale(scaled: i64, rank: u8) -> i64 {
    if rank == 0 || scaled <= 0 {
        scaled
    } else {
        ((scaled as i128 * (100 + ECO_RANK_PCT * i64::from(rank)) as i128) / 100) as i64
    }
}

/// Phase 197: highest economy rank.
pub const ECO_RANK_MAX: u8 = 5;
/// Phase 197: production bonus per economy rank, in percent.
pub const ECO_RANK_PCT: i64 = 5;
/// Phase 197: cumulative minutes of full-rate base production at which ranks 1..=5 are
/// reached (deltas 4, 5, 6, 7, 8 minutes). The threshold of a building is this table
/// scaled by its own blueprint production, so every tier and faction follows one rule.
pub const ECO_RANK_CUM_SECS: [i64; 5] = [240, 540, 900, 1320, 1800];

/// Phase 18 blueprint `Intel` block (stealth, cloak, omni, jammer).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IntelSpec {
    pub radar_stealth: bool,
    pub cloak: bool,
    /// `RadarStealthFieldRadius` (milli): grants radar stealth to own units inside.
    pub stealth_field_radius: i64,
    /// `CloakFieldRadius` (milli): grants cloak to own units inside.
    pub cloak_field_radius: i64,
    pub omni_radius: i64,
    /// `JammerBlips` false radar contacts within `JamRadius` (min, max) milli.
    pub jammer_blips: u32,
    pub jam_radius: (i64, i64),
    /// `StealthWaitTime`: stealth/cloak only after standing still this long (Selen).
    pub stealth_wait_ticks: u32,
    /// Flags only come from enhancements (Commanders/SCUs ship them disabled).
    pub gated: bool,
    /// Phase 152: `Intel.ReactivateTime` (default 10 s) — how long intel stays off after an
    /// energy shortfall (`Unit.lua` `IntelWatchThread`).
    pub reactivate_ticks: u32,
}

/// Phase 18 air-transport capacity (attach points counted from the `.scm` skeleton).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TransportSpec {
    /// Small / medium / large attach points.
    pub small: u8,
    pub medium: u8,
    pub large: u8,
    /// Small slots taken by one class-2 / class-3 passenger (`Class2AttachSize` / `Class3AttachSize`).
    pub class2_size: u8,
    pub class3_size: u8,
    /// `CANTRANSPORTCOMMANDER` category.
    pub carries_commander: bool,
}

impl TransportSpec {
    /// Whether a passenger of `class` fits next to `cargo_classes` already aboard.
    pub fn fits(&self, cargo_classes: &[u8], class: u8) -> bool {
        if !(1..=3).contains(&class) {
            return false;
        }
        let cost = |c: u8| match c {
            1 => 1u32,
            2 => self.class2_size.max(1) as u32,
            _ => self.class3_size.max(1) as u32,
        };
        let used: u32 = cargo_classes.iter().map(|&c| cost(c)).sum();
        let mediums = cargo_classes.iter().filter(|&&c| c == 2).count() as u32;
        let larges = cargo_classes.iter().filter(|&&c| c == 3).count() as u32;
        used + cost(class) <= self.small as u32
            && (class != 2 || mediums < self.medium as u32)
            && (class != 3 || larges < self.large as u32)
    }
    /// Total small-slot capacity.
    pub fn slots(&self) -> u32 {
        self.small as u32
    }
}

/// Phase 18 ACU/SCU enhancement from blueprint `Enhancements`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EnhancementSpec {
    /// Blueprint key, e.g. `AdvancedEngineering`.
    pub name: String,
    /// Display name with the `<LOC ..>` tag stripped.
    pub display: String,
    /// `LCH`, `RCH` or `Back`.
    pub slot: String,
    pub prerequisite: Option<String>,
    /// `RemoveEnhancements`: non-empty marks a removal enhancement.
    pub removes: Vec<String>,
    pub cost_mass: i64,
    pub cost_energy: i64,
    pub build_work: i64,
    /// Engineering tech level granted (`BuildableCategoryAdds` TIER2 / TIER3).
    pub engineering_tier: u8,
    /// Phase 89: buffs while installed — FA enhancement keys (`NewHealth`, `NewRegenRate`,
    /// `NewBuildRate`, `NewMaxRadius`, `NewRateOfFire`, `ZephyrDamageMod`, `NewVisionRadius`,
    /// `ProductionPerSecond*`, ...) translated to one inline buff, plus the farust `Buffs` list.
    pub buffs: Vec<BuffRef>,
    /// Energy upkeep per tick of a maintained non-shield effect (stealth, cloak, jammer,
    /// fields, or `MaintenanceActive = true`); FA's teleporter has none.
    pub upkeep_per_tick: i64,
    /// Phase 89: shield installed by this enhancement (personal or bubble, FA timing keys).
    pub shield: Option<ShieldSpec>,
    pub radar_stealth: bool,
    pub cloak: bool,
    pub jammer_radius: i64,
    /// Phase 89: stealth / cloak field around the unit (`RadarStealthFieldRadius` /
    /// `CloakFieldRadius`), milli.
    pub stealth_field_radius: i64,
    pub cloak_field_radius: i64,
    /// Phase 89: grants `RULEUCC_Teleport` (FA `Teleporter`, or `CommandCaps`).
    pub teleport: bool,
    /// Phase 89: periodic area buffs (FA Restoration Field, farust `Aura` / `Auras`).
    pub auras: Vec<AuraSpec>,
    /// Phase 124: root reach / biomass / spore cloud / build range granted.
    pub layer: EnhLayers,
    /// Phase 125: salvage hold capacity / reclaim rate granted.
    pub salv: EnhSalvage,
}

impl EnhancementSpec {
    pub fn is_removal(&self) -> bool {
        !self.removes.is_empty()
    }
}

/// Phase 18 blueprint data beyond the core stats.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnitTypeExt {
    pub intel: IntelSpec,
    /// Present for air transports.
    pub transport: Option<TransportSpec>,
    /// `Transport.TransportClass` of a land unit (1..=3); 0 = cannot be carried.
    pub transport_class: u8,
    pub enhancements: Vec<EnhancementSpec>,
    /// Missile defense: intercepts tactical (TMD) and/or strategic (SMD) missiles.
    pub intercept_tactical: bool,
    pub intercept_strategic: bool,
    /// SEB-9: torpedo defense (`Defense` weapon with `TargetRestrictOnlyAllow = 'TORPEDO'`).
    pub intercept_torpedo: bool,
    /// SEB-9: torpedo engagement envelope (`MaxRadius` / `MinRadius` over its mounts).
    pub intercept_torp_radius: i64,
    pub intercept_torp_min: i64,
    /// Ticks between two interceptions.
    pub intercept_reset: u32,
    /// Interceptor missile storage (`MaxProjectileStorage`, SMD); 0 = no ammo needed.
    pub ammo_cap: u32,
    /// Phase 24: structure can only be placed on water (`Physics.BuildOnLayerCaps`).
    pub water_only: bool,
    /// Phase 30: flight time on a full tank (`Physics.FuelUseTime`, ticks); 0 = unlimited.
    pub fuel_ticks: u32,
    /// Phase 30: `Physics.FuelRechargeRate` (fuel seconds regained per second, milli).
    pub fuel_recharge_milli: i64,
    /// Phase 30: present on air staging platforms.
    pub staging: Option<StagingSpec>,
    /// Phase 31: pod drones an engineering station keeps alive (`Economy.EngineeringPods`
    /// `PodUnitID`, upper-case); empty = the station works itself (Cybran Hive).
    pub pods: Vec<String>,
    /// Phase 32: unit this structure turns into the moment it is finished
    /// (`Economy.BuildUnit`, e.g. Megalith crab eggs).
    pub hatch: Option<String>,
    /// Phase 32: non-structure that produces units (Fatboy, carriers, CZAR, Tempest).
    pub mobile_factory: bool,
    /// Phase 32: non-engineer that places structures (Megalith laying eggs).
    pub mobile_builder: bool,
    /// Phase 33: death weapon (`DeathWeapon` / `DeathImpact` / `WeaponCategory = 'Death'`):
    /// damage and radius dealt to every unit around the wreck ("Volatile").
    pub death_damage: i64,
    pub death_radius: i64,
    /// Phase 152: the death weapon's outer ring `(NukeOuterRingDamage, NukeOuterRingRadius)`,
    /// dealt on top of the inner ring (FA's nuke controllers run both `DamageArea` calls,
    /// e.g. `UEFNukeEffectController01_script.lua` `InnerRingDamage` / `OuterRingDamage`).
    pub death_outer: (i64, i64),
    /// Phase 152: the death weapon's `DamageType` (ACUs: `Deathnuke`).
    pub death_kind: DamageKind,
    /// Phase 197: air-crash damage (`DeathImpact` label): dealt only when the unit
    /// dies airborne and falls to the ground (FA `AirUnit.OnImpact`), never for the
    /// `DeathWeapon` above and never when a landed aircraft dies.
    pub crash_damage: i64,
    pub crash_radius: i64,
    pub crash_kind: DamageKind,
    /// Phase 152: a strategic missile's outer ring `(NukeOuterRingDamage, NukeOuterRingRadius)`.
    pub missile_outer: (i64, i64),
    /// Phase 152: `Defense.ArmorType` (FA `lua/armordefinition.lua`).
    pub armor: ArmorClass,
    /// Phase 152: the blueprint's `OverCharge` weapon (`None`: commanders use
    /// [`OverchargeSpec::FA_ACU`]).
    pub overcharge: Option<OverchargeSpec>,
    /// Phase 33: `Buffs.Stun` — (ticks, radius, on EMP impact, on death).
    pub stun: Option<(u32, i64, bool, bool)>,
    /// Phase 33: `UNTARGETABLE` category (orbital satellites).
    pub untargetable: bool,
    /// Phase 33: satellite an orbital launch centre keeps in orbit (resolved by the catalog).
    pub satellite: Option<String>,
    /// SEB-9: remote-viewing scry (`Intel.RemoteViewingRadius` +
    /// `Economy.InitialRemoteViewingEnergyDrain`, `Abilities.TargetLocation` active).
    pub remote_viewing: Option<RemoteViewingSpec>,
    /// Phase 89: blueprint categories (upper-case), for aura filters.
    pub categories: Vec<String>,
    /// Phase 89: `Defense.RegenRate` (milli-health per second).
    pub regen_per_sec: i64,
    /// Phase 89: blueprint shield timing (`Defense.Shield`).
    pub shield_timing: ShieldTiming,
    /// Phase 89: teleport costs (`Economy.Teleport*Mod`) and whether the blueprint itself
    /// allows it (`General.CommandCaps.RULEUCC_Teleport`).
    pub teleport: TeleportSpec,
    pub teleport_cap: bool,
    /// Phase 89: auras of the unit itself (farust `Aura` / `Auras`).
    pub auras: Vec<AuraSpec>,
    /// Phase 89: weapons switched on by an installed enhancement, `(enhancement, weapon)`:
    /// `EnabledByEnhancement`, or a `ManualFire` weapon labelled like an enhancement (FA's
    /// Seraphim `Missile`, enabled from the unit script).
    pub enh_weapons: Vec<(String, WeaponType)>,
    /// Phase 89: enhancement-enabled manual-fire missile launchers, `(enhancement, launcher)`;
    /// they fire on `Command::LaunchMissile` only.
    pub enh_missiles: Vec<(String, MissileSpec)>,
    /// Phase 89: `(weapon label, projectile blueprint path)` of launchers whose missile cost
    /// is read from the projectile's `Economy` when the catalog loads.
    pub missile_projectiles: Vec<(String, String)>,
    /// Phase 124: faction-layer data (`FactionLayers`, `Mutation`).
    pub layer: LayerSpec,
    /// Phase 125: salvage economy, deployable, hardpoint and scrapyard specs.
    pub salv: SalvageSpec,
    /// Phase 124: content-package art unit (`Display.ContentUnit`), e.g. `bloom_thornback`.
    pub content_art: Option<String>,
    /// Phase 179: presentation-only structure idle motion / ambient effects
    /// (`Display.IdleLife`); never read by the simulation.
    pub idle_life: Option<std::sync::Arc<crate::structure_idle::IdleLife>>,
    /// Phase 124: rollover help of content units (blueprint `Help`, localized as `<id>_help`).
    pub help: Option<String>,
    /// FA `Adjacency` buff-set name from the unit blueprint (e.g. `T1PowerGeneratorAdjacencyBuffs`).
    pub adjacency: Option<String>,
    /// True when `Economy.BuildableCategory` is non-empty (FA `EnergyBuildBuffCheck`/`MassBuildBuffCheck`).
    pub has_buildable_category: bool,
    /// Non-shield structure energy upkeep per tick (`Economy.MaintenanceConsumptionPerSecondEnergy`).
    pub maint_energy_per_tick: i64,
    /// Structure mass upkeep per tick (`Economy.MaintenanceConsumptionPerSecondMass`).
    pub maint_mass_per_tick: i64,
    /// SEB-56 (Phase 100 leftover): `General.ToggleCaps.RULEUTC_ProductionToggle`
    /// (FA mass extractors / fabricators / Hives; the Paragon sets it `false`).
    /// Only these units accept `Command::ToggleProduction`.
    pub production_toggle: bool,
    /// SEB-7 (Phase 31 leftover): `General.CommandCaps.RULEUCC_Capture` (FA
    /// engineers, ACUs, SCUs, Hives and Kennel drones — all but `URA0001`).
    /// Only these units accept `Command::Capture`.
    pub can_capture: bool,
    /// SEB-8 (Phase 32 leftover): `CANNOTUSEAIRSTAGING` (FA transports, the Mercy
    /// missile, CZAR, Soul Ripper and Ahwassa). These aircraft can neither dock
    /// at staging nor enter carrier hangars.
    pub no_air_staging: bool,
}

/// Phase 30: air staging platform data (`Transport.DockingSlots`, `AI.Refueling*`,
/// `Transport.RepairRate`, `AI.RepairConsume*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StagingSpec {
    pub slots: u8,
    /// Docked refuel speed = `FuelRechargeRate × multiplier`.
    pub refuel_multiplier: i64,
    /// Repair per second in ‰ of max health.
    pub repair_permille: i64,
    /// Resource cost per second of repairing (milli).
    pub repair_energy: i64,
    pub repair_mass: i64,
    /// Auto-refuel search radius (`AI.StagingPlatformScanRadius`, milli).
    pub scan_radius: i64,
}

/// Runtime enhancement state of one unit (effects already folded in).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EnhancementState {
    /// Installed `(slot, enhancement)` pairs, sorted by slot.
    pub installed: Vec<(String, String)>,
    /// Build rate override (0 = blueprint).
    pub build_rate: i64,
    /// Engineering tech level granted (0/1 = T1).
    pub engineering_tier: u8,
    /// Health regenerated per tick (blueprint `Defense.RegenRate` plus buffs).
    pub regen_per_tick: i64,
    pub mass_per_tick: i64,
    pub energy_per_tick: i64,
    /// Non-shield maintenance (stealth, cloak, jammer, fields) per tick.
    pub upkeep_per_tick: i64,
    pub radar_stealth: bool,
    pub cloak: bool,
    pub jammer_radius: i64,
    /// Max-HP bonus currently applied (so replacing an enhancement applies the delta).
    pub health_bonus: i64,
    /// Upkeep could not be paid this tick: intel effects are offline.
    pub stalled: bool,
    /// Phase 89: fields, teleport, missile launcher and auras from installed enhancements.
    pub stealth_field_radius: i64,
    pub cloak_field_radius: i64,
    pub teleport: bool,
    pub missile: Option<MissileSpec>,
    pub auras: Vec<AuraSpec>,
    /// Phase 124: layer values of the installed enhancements.
    pub layer: EnhLayers,
    /// Phase 125: salvage values of the installed enhancements.
    pub salv: EnhSalvage,
}

/// Strips a `<LOC key>` prefix from a blueprint display string.
fn strip_loc(s: &str) -> String {
    match s.find('>') {
        Some(i) if s.starts_with("<LOC") => s[i + 1..].to_string(),
        _ => s.to_string(),
    }
}

/// Weapons skipped during standard weapon extraction (Overcharge/missiles/death use explicit paths).
const EXCLUDED_WEAPONS: &[&str] =
    &["OverCharge", "AutoOverCharge", "DeathWeapon", "DeathImpact", "ChronoDampener", "MLG", "AntiTorpedo"];

/// Weapons that FA only switches on once an ACU/SCU enhancement is installed
/// (`EnabledByEnhancement`, e.g. Cybran `Torpedo` / `NMissile` / `MLG`, UEF `TacMissile`).
/// They are not auto weapons of the type; Phase 89 lists them in `UnitTypeExt::enh_weapons`
/// / `enh_missiles` and switches them on with the enhancement.
fn weapon_enhancement_gated(w: &Value) -> bool {
    w.get_str("EnabledByEnhancement").is_some_and(|e| !e.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Commander,
    Factory,
    Extractor,
    Generator,
    PointDefense,
    Radar,
    Engineer,
    Mobile,
    AirFactory,
    NavalFactory,
    Hydro,
    MassStorage,
    EnergyStorage,
    Shield,
    AntiAir,
    MissileSilo,
    MissileDefense,
    Experimental,
    /// Phase 28: wall section — an inert structure that blocks land/amphibious pathing.
    Wall,
    /// Phase 30: air staging platform — docks, refuels and repairs aircraft.
    AirStaging,
    /// Phase 31: engineering station (UEF Kennel, Cybran Hive) — automatically assists and
    /// repairs allied work in its radius, itself or through its pod drones.
    EngStation,
    /// Phase 33: orbital launch centre (Novax) — keeps its satellite in orbit.
    Orbital,
    /// Phase 124: network node — a cheap structure whose job is to extend a faction layer
    /// (the Verdant Bloom Root Node; blueprint category `NETWORKNODE`).
    NetworkNode,
}

impl Role {
    pub fn is_structure(self) -> bool {
        matches!(
            self,
            Role::Factory
                | Role::AirFactory
                | Role::NavalFactory
                | Role::Extractor
                | Role::Generator
                | Role::Hydro
                | Role::MassStorage
                | Role::EnergyStorage
                | Role::PointDefense
                | Role::Radar
                | Role::Shield
                | Role::AntiAir
                | Role::MissileSilo
                | Role::MissileDefense
                | Role::Wall
                | Role::AirStaging
                | Role::EngStation
                | Role::Orbital
                | Role::NetworkNode
        )
    }
    pub fn is_factory(self) -> bool {
        matches!(self, Role::Factory | Role::AirFactory | Role::NavalFactory)
    }
    pub fn is_builder(self) -> bool {
        matches!(self, Role::Commander | Role::Engineer)
    }
    pub fn code(self) -> u8 {
        match self {
            Role::Commander => 0,
            Role::Factory => 1,
            Role::Extractor => 2,
            Role::Generator => 3,
            Role::PointDefense => 4,
            Role::Radar => 5,
            Role::Engineer => 6,
            Role::Mobile => 7,
            Role::AirFactory => 8,
            Role::NavalFactory => 9,
            Role::Hydro => 10,
            Role::MassStorage => 11,
            Role::EnergyStorage => 12,
            Role::Shield => 13,
            Role::AntiAir => 14,
            Role::MissileSilo => 15,
            Role::MissileDefense => 16,
            Role::Experimental => 17,
            Role::Wall => 18,
            Role::AirStaging => 19,
            Role::EngStation => 20,
            Role::Orbital => 21,
            Role::NetworkNode => 22,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntelVisibility {
    Visible,
    RadarBlip,
    Hidden,
}

/// Phase 97: one FA fire cycle on 0.1 s ticks — `racks` racks fired `rack_interval` ticks
/// apart (one rack when `RackFireTogether`), each firing `events` muzzle events
/// `event_delay` ticks apart, `event_shots` projectiles per event. The whole cycle lasts
/// the weapon's `reset` ticks (FAF unit-view cycle rule, see `balance_parity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Burst {
    pub racks: u16,
    pub events: u16,
    pub event_shots: u16,
    pub event_delay: u16,
    pub rack_interval: u16,
}

impl Burst {
    /// One projectile per cycle.
    pub const SINGLE: Burst = Burst { racks: 1, events: 1, event_shots: 1, event_delay: 0, rack_interval: 0 };

    /// Fire events per cycle.
    pub fn total_events(&self) -> u32 {
        u32::from(self.racks.max(1)) * u32::from(self.events.max(1))
    }

    /// Projectiles per cycle (damage per cycle = `damage × shots()`).
    pub fn shots(&self) -> i64 {
        i64::from(self.total_events()) * i64::from(self.event_shots.max(1))
    }

    /// Tick offset of fire event `e` from the start of the cycle.
    pub fn offset(&self, e: u32) -> u32 {
        let ev = u32::from(self.events.max(1));
        (e / ev) * u32::from(self.rack_interval) + (e % ev) * u32::from(self.event_delay)
    }

    /// Offset of the last event of the cycle.
    pub fn last_offset(&self) -> u32 {
        self.offset(self.total_events() - 1)
    }

    /// The FA fire cycle of a blueprint weapon: `(burst, cycle ticks)` for `rof` shots / s.
    pub fn from_blueprint(t: &Value, rof: f64) -> (Self, u32) {
        let iround = |x: f64| (x + 0.5).floor() as i64;
        let ticks = |k: &str| {
            let v = t.get_f64(k).unwrap_or(0.0);
            if v > 0.0 { iround(v * TICK_HZ as f64).max(1) as u32 } else { 0 }
        };
        let fc = iround(TICK_HZ as f64 / rof).max(1) as u32;
        let ct = ticks("RackSalvoChargeTime");
        let rt = ticks("RackSalvoReloadTime");
        let msd_raw = t.get_f64("MuzzleSalvoDelay").unwrap_or(0.0);
        let md = ticks("MuzzleSalvoDelay") + ticks("MuzzleChargeDelay");
        let together = t.get_bool("RackFireTogether").unwrap_or(false);
        let salvo = t.get_f64("MuzzleSalvoSize").unwrap_or(1.0).max(1.0).round() as u32;
        let mut racks: Vec<u32> = t
            .get("RackBones")
            .map(Value::table_list)
            .unwrap_or_default()
            .iter()
            .map(|r| {
                if msd_raw == 0.0 {
                    (r.get("MuzzleBones").map(|m| m.string_list().len()).unwrap_or(1) as u32).max(1)
                } else {
                    salvo
                }
            })
            .collect();
        if racks.is_empty() {
            racks.push(if msd_raw == 0.0 { 1 } else { salvo });
        }
        let n = racks.len() as u32;
        let (mut cycle, mut sub, mut rack_step) = (0u32, 0u32, 0u32);
        for (i, &mc) in racks.iter().enumerate() {
            sub += mc * md;
            if !together && i + 1 != racks.len() {
                let step = if fc <= sub + ct { sub + ct + 1 } else { fc };
                rack_step = rack_step.max(step);
                cycle += step;
                sub = 0;
            }
        }
        cycle += if fc <= sub + ct + rt { sub + ct + rt + 1 } else { fc };
        let mc = racks.iter().copied().max().unwrap_or(1);
        let total: u32 = racks.iter().sum();
        let clamp = |v: u32| v.min(u32::from(u16::MAX)) as u16;
        let burst = if together || n == 1 {
            // All racks fire their k-th muzzle together.
            if md == 0 {
                Burst { racks: 1, events: 1, event_shots: clamp(total), event_delay: 0, rack_interval: 0 }
            } else {
                Burst { racks: 1, events: clamp(mc), event_shots: clamp(n), event_delay: clamp(md), rack_interval: 0 }
            }
        } else if md == 0 {
            Burst {
                racks: clamp(n),
                events: 1,
                event_shots: clamp(mc),
                event_delay: 0,
                rack_interval: clamp(rack_step),
            }
        } else {
            Burst {
                racks: clamp(n),
                events: clamp(mc),
                event_shots: 1,
                event_delay: clamp(md),
                rack_interval: clamp(rack_step),
            }
        };
        (burst, cycle.max(burst.last_offset() + 1))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeaponType {
    pub label: String,
    pub damage: i64,
    pub range: i64,
    pub reset: u32,
    pub splash_radius: i64,
    pub muzzle_velocity: i64,
    pub anti_air: bool,
    pub anti_surface: bool,
    pub turret_yaw_bone: Option<String>,
    pub turret_pitch_bone: Option<String>,
    /// Phase 29: turret slew rate (milliradians per tick); 0 = fixed / instant aim.
    pub turret_yaw_speed: i64,
    /// Phase 29: fire only when the turret is within this angle of the target (mrad).
    pub firing_tolerance: i64,
    /// Phase 29: instant beam / hitscan weapon (no projectile; terrain-checked line of fire).
    pub beam: bool,
    /// Phase 29: aim ahead of moving targets (`LeadTarget`).
    pub lead_target: bool,
    /// Phase 33: `DamageType = 'EMP'` — applies the unit's `Buffs.Stun` on impact.
    pub emp: bool,
    /// SEB-46: enhancement that unlocks the weapon stun (script `ReEnableBuff`); the
    /// stun stays off until it is installed.
    pub stun_gated_by: Option<String>,
    /// Phase 33: `WeaponCategory = 'Kamikaze'` — detonates the unit on firing.
    pub kamikaze: bool,
    /// Phase 33: weapon `Buffs` STUN applied on impact (ticks, radius).
    pub stun: Option<(u32, i64)>,
    /// Phase 59: forward firing cone half-angle (mrad) for winged aircraft weapons; 0 = 360°.
    pub forward_arc_mrad: i64,
    /// SEB-5: turret arc centre (mrad, `TurretYaw`, bone-bind-relative) and half-range
    /// (`TurretYawRange`; 0 = unrestricted: absent, 0, or >= 180 in the blueprint, or a
    /// fixed weapon, which FA gives no aim controller). The sim reads the centre in the
    /// body frame (bind faces forward for symmetric turrets); when the weapon also has a
    /// heading arc, that centre is used instead.
    pub turret_center_mrad: i64,
    pub turret_range_mrad: i64,
    /// SEB-5: `SlavedToBody` — the body must face the target to fire.
    pub slave_to_body: bool,
    /// SEB-5: `SlavedToBodyArcRange` half-angle (mrad); 0 = absent, i.e. the body must face
    /// the target exactly (within `firing_tolerance`).
    pub slave_arc_mrad: i64,
    /// SEB-5: `HeadingArcCenter` / `HeadingArcRange` (mrad, body-relative): what the weapon
    /// may target. `heading_range_mrad` 0 = unrestricted (absent, 0, or >= 180).
    pub heading_center_mrad: i64,
    pub heading_range_mrad: i64,
    /// SEB-11: blueprint `TargetPriorities` (empty = none): category classes, best first.
    pub target_priorities: Vec<CatExpr>,
    /// Phase 89: blueprint `RateOfFire` (milli shots/s), for rate-of-fire buffs.
    pub rof_milli: i64,
    /// Phase 89: only fires at naval units (target layers without `Land` / `Air`, e.g. the
    /// Cybran ACU torpedo). SEB-9: also set from `WeaponCategory = 'Anti Navy'`, which
    /// covers table-less torpedoes (the Phase 89 "base torpedo weapons still hit surface
    /// units" leftover: no `Anti Navy` weapon lists `Land` in FA data).
    pub naval_only: bool,
    /// Phase 97: only fires at submarines (`SUBMERSIBLE` naval units; depth charges).
    pub sub_only: bool,
    /// SEB-9: the weapon fires a `TORPEDO`-category projectile (resolved from
    /// `projectiles.scd` at catalog load, heuristic below otherwise), so torpedo
    /// defenses can intercept it. Depth charges and cluster shells are not torpedoes.
    pub torpedo: bool,
    /// SEB-9: blueprint `ProjectileId` (empty when none), retained so the catalog can
    /// resolve the projectile's categories.
    pub projectile_id: String,
    /// Phase 97: FA fire cycle (salvos, racks); `damage` is per projectile.
    pub burst: Burst,
    /// FA `EnergyRequired` (milli-energy per shot; 0 = no energy charge).
    pub energy_required: i64,
    /// FA `EnergyDrainPerSecond` (milli-energy per tick).
    pub energy_drain_per_tick: i64,
    /// The weapon charges before its first salvo (FA default; `EnergyChargeForFirstShot = false`
    /// clears it).
    pub energy_charge_first: bool,
    /// Phase 193: minimum range, ballistic / missile flight, unpacking and stun filters.
    pub fire: FireModel,
    /// Phase 208 (presentation record, never read by the sim): index of this weapon in the
    /// blueprint's `Weapon` list ([`NO_BP_SLOT`] for hand-made / content weapons), so the
    /// renderer draws the FA effects of the weapon that fired.
    pub bp_slot: u8,
}

/// Phase 208: [`WeaponType::bp_slot`] of a weapon with no FA blueprint slot.
pub const NO_BP_SLOT: u8 = u8::MAX;

/// Phase 193 (rules 35): the parts of FA's fire model beyond the Phase 29 / 97 fire cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FireModel {
    /// `MinRadius` (milli): the weapon neither picks nor fires at targets closer than this.
    pub min_range: i64,
    /// A ballistic artillery shell (`WeaponCategory = 'Artillery'` with a `BallisticArc`).
    pub arty: Option<ArtySpec>,
    /// A tracking tactical missile (`WeaponCategory = 'Missile'` auto weapon; flight from
    /// the projectile blueprint's `Physics`).
    pub missile: Option<MissileFlight>,
    /// `WeaponUnpacks`: ticks the unpack animation takes before the first shot (FA
    /// `defaultweapons.lua` `WeaponUnpackingState`: animation length / `WeaponUnpackAnimationRate`).
    pub unpack_ticks: u32,
    pub unpacks: bool,
    /// `WeaponUnpackLocksMotion`: the unit is immobile from the moment the weapon starts to
    /// unpack until it has packed up again.
    pub unpack_locks_motion: bool,
    /// `WeaponRepackTimeout` (ticks) before packing up once the target is gone.
    pub repack_wait: u32,
    /// The weapon's stun buff `TargetAllow` as a tier mask (bit 1–3 = `TECH1`–`TECH3`, bit 4
    /// = `EXPERIMENTAL`, bit 5 = `COMMAND`); 0 = every mobile unit.
    pub stun_tiers: u8,
    /// SEB-46: the stun buff's `TargetDisallow` as the same mask (0 = nothing refused).
    pub stun_disallow: u8,
    /// SEB-46: an `OnFire` stun buff (the Chrono Dampener): `(ticks, radius)` applied
    /// around the firer when the weapon fires, instead of at the impact.
    pub stun_on_fire: Option<(u32, i64)>,
    /// Phase 259 (rules 44): an FA free-fall bomb.
    pub bomb: Option<BombSpec>,
    /// Rules 52: speed profile and `TrackTarget` of an anti-air weapon's projectile
    /// (`projectiles.scd` `Physics`); `None` = a plain bullet flying at `MuzzleVelocity`.
    pub aa_flight: Option<MissileFlight>,
    /// Rules 52: the projectile's `TurnRate` (mrad per tick) while it tracks its target.
    pub aa_turn_mrad: i64,
}

/// Phase 259 (rules 44): an FA bomb (`NeedToComputeBombDrop` or `WeaponCategory = 'Bomb'`,
/// `MuzzleVelocity = 0`, on a winged aircraft). It leaves the bomber with the bomber's ground
/// velocity and falls under FA's engine gravity ([`BOMB_GRAVITY`]), so it lands
/// `velocity × fall time` ahead of the release point. The weapon releases a string when the
/// point where the string's middle bomb will land is within `threshold` (+ the target's
/// radius) of where the target will be then; the rest of the string follows on the weapon's
/// salvo timing whether or not the target is still there (FA drops the whole salvo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BombSpec {
    /// `BombDropThreshold` (milli); [`BOMB_DEFAULT_THRESHOLD`] when the blueprint has none.
    pub threshold: i64,
}

/// Phase 259: a bomb about to leave: where it lands, its fall time and drop height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BombDrop {
    pub land: (i64, i64),
    pub fall: u32,
    pub height: i64,
}

/// Phase 259: FA's engine gravity, 4.9 m/s², in milli per tick² at [`TICK_HZ`] = 10.
pub const BOMB_GRAVITY: i64 = 49;

/// Phase 259: release tolerance of a bomb blueprint without `BombDropThreshold` (the content
/// package's bombers): 3 m, FA's T1 bomber value.
pub const BOMB_DEFAULT_THRESHOLD: i64 = 3 * SCALE;

/// Phase 259: ticks a bomb takes to fall `h` (milli) from level flight: `sqrt(2h / g)`,
/// rounded to whole ticks, at least one.
pub fn bomb_fall_ticks(h: i64) -> u32 {
    let h = i128::from(h.max(0));
    let t100 = isqrt(2 * h * 10_000 / i128::from(BOMB_GRAVITY));
    ((t100 + 50) / 100).clamp(1, 600) as u32
}

/// Phase 259: ground reach (milli) of a bomb string released from `elevation` at
/// `speed_per_tick`: where its middle bomb lands, plus the release tolerance. Bomb weapons
/// acquire targets out to at least this distance (FA's engine releases by the computed
/// drop, not by `MaxRadius`: the Notha's drop distance is 40.7 m against a `MaxRadius` 40).
pub fn bomb_reach(speed_per_tick: i64, elevation: i64, burst: &Burst, threshold: i64) -> i64 {
    let ticks = i64::from(bomb_fall_ticks(elevation)) + i64::from(burst.last_offset() / 2);
    speed_per_tick.max(0) * ticks + threshold
}

/// Phase 193: FA engine ballistics of an artillery shell (`RULEUBA_HighArc` / `LowArc`).
/// Gravity is FA's 4.9 m/s² (FAF `Projectile.lua`: "default is -4.9, which is expected by
/// the engine's weapon targeting").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtySpec {
    pub high_arc: bool,
    /// `MuzzleVelocity` (milli / s).
    pub velocity: i64,
    /// `MuzzleVelocityReduceDistance` (milli): closer targets are shot with a reduced muzzle
    /// velocity `v · sqrt(d / reduce)` that keeps the launch angle of that distance.
    pub reduce_dist: i64,
    /// `FiringRandomness` (milli): shells land uniformly inside a disc of radius
    /// `FiringRandomness · d / 12` around the aim point (the distance scaling FAF documents
    /// for `FixedSpreadRadius`: `randomness = 12 · radius / distance`).
    pub randomness_milli: i64,
    /// Sub-munitions the shell splits into just above the ground (FA projectile scripts);
    /// each deals the full weapon damage in the weapon's `DamageRadius`.
    pub fragments: u8,
    /// One fragment continues straight to the aim point; the others land on the ring.
    pub fragment_center: bool,
    /// Ring radius (milli) of the dispersed fragments around the aim point.
    pub fragment_ring: i64,
}

/// Phase 193: speed profile of a tactical missile (`Physics.InitialSpeed`, `Acceleration`,
/// `MaxSpeed`, milli / s and milli / s²) and whether it follows its target (`TrackTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissileFlight {
    pub v0: i64,
    pub accel: i64,
    pub vmax: i64,
    pub tracking: bool,
}

/// FA gravity (milli / s²).
pub const FA_GRAVITY_MILLI: i64 = 4_900;

/// Phase 193: shells that split into fragments, transcribed from the FA projectile scripts
/// (`OnImpact` creating `CreateChildProjectile` copies that each `PassDamageData`):
/// `(ProjectileId, fragments, one straight fragment, ring radius milli)`. The ring radius is
/// where the dispersed fragments land around the parent's impact point after the split at
/// `DetonateBelowHeight = 3` (Lobo: 4 children at +0.5 / tick lateral velocity renormalised to
/// 6 m/s → about 1 m; Zthuee: 5 children at +0.15 / tick renormalised to 18 m/s → about
/// 0.35 m).
pub const FA_FRAGMENTING_SHELLS: &[(&str, u8, bool, i64)] = &[
    ("/projectiles/tiffragmentationsensorshell01/tiffragmentationsensorshell01_proj.bp", 5, true, 1_000),
    ("/projectiles/sifthunthoartilleryshell01/sifthunthoartilleryshell01_proj.bp", 5, false, 350),
];

/// Phase 193: the fragment entry of a weapon's `ProjectileId` (case-insensitive).
pub fn fragmenting_shell(projectile_id: &str) -> Option<(u8, bool, i64)> {
    let p = projectile_id.to_ascii_lowercase();
    FA_FRAGMENTING_SHELLS.iter().find(|e| e.0 == p).map(|e| (e.1, e.2, e.3))
}

/// Phase 193: `TargetAllow` categories as the [`FireModel::stun_tiers`] mask (0 = no filter or
/// an unknown category).
fn stun_tier_mask(allow: Option<&str>) -> u8 {
    let Some(a) = allow else { return 0 };
    let mut m = 0u8;
    for c in a.split([',', ' ']).map(str::trim).filter(|c| !c.is_empty()) {
        m |= match c.to_ascii_uppercase().as_str() {
            "TECH1" => 1 << 1,
            "TECH2" => 1 << 2,
            "TECH3" => 1 << 3,
            "EXPERIMENTAL" => 1 << 4,
            "COMMAND" => 1 << 5,
            _ => return 0,
        };
    }
    m
}

/// SEB-46: `TargetDisallow` categories as a [`FireModel::stun_disallow`] mask (unknown
/// categories are skipped: the sim only refuses what it understands).
fn stun_disallow_mask(disallow: Option<&str>) -> u8 {
    let Some(a) = disallow else { return 0 };
    let mut m = 0u8;
    for c in a.split([',', ' ']).map(str::trim).filter(|c| !c.is_empty()) {
        m |= match c.to_ascii_uppercase().as_str() {
            "TECH1" => 1 << 1,
            "TECH2" => 1 << 2,
            "TECH3" => 1 << 3,
            "EXPERIMENTAL" => 1 << 4,
            "COMMAND" => 1 << 5,
            _ => 0,
        };
    }
    m
}

/// Phase 193: flight of an artillery shell over horizontal distance `d` (milli) with height
/// difference `dh` (target minus muzzle, milli): `(ticks, apex above the higher end, milli)`.
/// FA engine ballistics at gravity 4.9 m/s²: launch angle `tan θ = (v² ± sqrt(v⁴ − g(g d² +
/// 2 dh v²))) / (g d)` (high arc `+`), flight time `sqrt(N² + (g d)²) / (g v)` with `N` the
/// numerator, apex `v² sin² θ / 2g`. A target out of reach is shot at 45° (the discriminant is
/// clamped at 0). Integer maths only.
pub fn artillery_flight(a: &ArtySpec, d: i64, dh: i64) -> (u32, i64) {
    let d = d.max(1);
    let g = FA_GRAVITY_MILLI as i128;
    let mut v = a.velocity.max(1) as i128;
    if a.reduce_dist > 0 && d < a.reduce_dist {
        v = isqrt(v * v * d as i128 / a.reduce_dist as i128).max(1) as i128;
    }
    let v2 = v * v;
    let dd = d as i128;
    let disc = v2 * v2 - g * (g * dd * dd + 2 * dh as i128 * v2);
    let s = if disc > 0 { isqrt(disc) as i128 } else { 0 };
    let n = if a.high_arc { v2 + s } else { (v2 - s).max(0) };
    let den = g * dd;
    let hyp2 = n * n + den * den;
    let hyp = isqrt(hyp2) as i128;
    // ticks = 10 · hyp / (g · v), rounded.
    let ticks = ((TICK_HZ as i128 * hyp * 2 + g * v) / (2 * g * v)).clamp(1, 600) as u32;
    let apex = (v2 * n / hyp.max(1)) * n / hyp.max(1) / (2 * g);
    (ticks, apex.max(0) as i64 + dh.max(0))
}

/// Phase 193: flight ticks of a tactical missile over path length `len` (milli): accelerates
/// from `v0` at `accel` to `vmax`, then cruises.
pub fn missile_flight_ticks(m: &MissileFlight, len: i64) -> u32 {
    let (v0, a, vmax) = (m.v0.max(1) as i128, m.accel.max(1) as i128, m.vmax.max(m.v0).max(1) as i128);
    let len = len.max(1) as i128;
    if m.accel <= 0 {
        return ((len * TICK_HZ as i128 + vmax / 2) / vmax).clamp(1, 400) as u32;
    }
    // Accelerating phase length (milli): (vmax² - v0²) / 2a.
    let acc_len = (vmax * vmax - v0 * v0) / (2 * a);
    // Time in ms: below acc_len solve len = v0 t + a t²/2.
    let t_ms = if len <= acc_len {
        let root = isqrt(v0 * v0 + 2 * a * len) as i128;
        (root - v0) * 1000 / a
    } else {
        (vmax - v0) * 1000 / a + (len - acc_len) * 1000 / vmax
    };
    ((t_ms * TICK_HZ as i128 + 500) / 1000).clamp(1, 400) as u32
}

/// Phase 33: the first `BuffType = 'STUN'` entry of a weapon's `Buffs` list that applies
/// on impact, as (ticks, radius milli).
fn weapon_stun(w: &Value) -> Option<(u32, i64)> {
    weapon_stun_parts(w, false).map(|(ticks, radius, _, _)| (ticks, radius))
}

/// SEB-46: the weapon's STUN buff for `on_fire` (`Add.OnFire`) or impact (`Add.OnImpact`,
/// defaulting to impact unless the buff is explicitly `OnFire`-only):
/// `(ticks, radius, allow-tiers, disallow-tiers)`.
fn weapon_stun_parts(w: &Value, on_fire: bool) -> Option<(u32, i64, u8, u8)> {
    w.get("Buffs")?
        .table_list()
        .into_iter()
        .find_map(|b| {
            let add = b.get("Add");
            let fire = add.and_then(|a| a.get_bool("OnFire")).unwrap_or(false);
            let impact = add.and_then(|a| a.get_bool("OnImpact")).unwrap_or(!fire);
            let wanted = if on_fire { fire } else { impact };
            (b.get_str("BuffType") == Some("STUN") && wanted).then(|| {
                let ticks = (b.get_f64("Duration").unwrap_or(0.0).max(0.0) * TICK_HZ as f64).round() as u32;
                let radius = (b.get_f64("Radius").unwrap_or(0.0).max(0.0) * SCALE as f64).round() as i64;
                let tiers = stun_tier_mask(b.get_str("TargetAllow"));
                let disallow = stun_disallow_mask(b.get_str("TargetDisallow"));
                (ticks, radius, tiers, disallow)
            })
        })
        .filter(|s| s.0 > 0)
}

/// SEB-46: the weapon's STUN buff for `on_fire` (`Add.OnFire`) or impact.
fn weapon_stun_flagged(w: &Value, on_fire: bool) -> Option<(u32, i64)> {
    weapon_stun_parts(w, on_fire).map(|(ticks, radius, _, _)| (ticks, radius))
}

/// Phase 33: a death effect to resolve after cleanup: (army, position, death damage, death
/// radius, on-death stun).
/// Phase 152: plus the outer ring `(damage, radius)` and the damage type.
struct DeathFx {
    army: ArmyId,
    pos: (i64, i64),
    damage: i64,
    radius: i64,
    outer: (i64, i64),
    kind: DamageKind,
    stun: Option<(u32, i64)>,
    /// Phase 197: `DeathImpact` crash `(damage, radius, kind)`, applied only when the
    /// unit died airborne (`altitude` above the splash threshold at death).
    crash: (i64, i64, DamageKind),
    airborne: bool,
}

/// Phase 29: least spatial reach (beyond half a shell's per-tick segment) searched for units the
/// shell passes through; rules 57 widens it to the largest unit on the map.
const DIRECT_HIT_REACH: i64 = 5 * SCALE;
/// Rules 52: how far past an anti-air shot's segment aircraft are looked up (the spatial grid
/// is a tick old and fighters cover several metres a tick); at least the largest airframe.
const AA_HIT_REACH: i64 = 12 * SCALE;
/// Rules 52: smallest hit sphere (milli) of an airframe.
const AA_HIT_MIN: i64 = SCALE;

/// Phase 29: a line of fire may graze the terrain by this much (milli) before it is blocked.
pub const LOF_CLEARANCE: i64 = SCALE / 4;

/// Phase 29: sim rules generation. Replays / saves record it and refuse to re-simulate
/// under different rules (1 = Phases ≤ 28; 2 = Phase 29 ballistics, turrets and structure
/// footprints blocking pathing).
/// 3 = Phase 30 air fuel & staging; 4 = Phase 31 engineering stations & pod drones;
/// 5 = Phase 32 mobile factories, mobile staging & hatching eggs; 6 = Phase 33 Novax
/// satellite, EMP stun, death explosions & kamikaze weapons; 7 = Phase 34 prop reclaim;
/// 8 = Phase 35 fire states, ground fire, guard & build pause; 9 = Phase 36 ferries;
/// 10 = Phase 53 pings as sim commands (allied AIs react);
/// 11 = Phase 59 air speeds, blueprint acceleration/turn rates & aircraft flight model;
/// 12 = Phase 60 rectangular structure boxes & grid snapping;
/// 13 = Phase 70 lend units to allies (`Command::GiveUnits`) and up to 16 armies (co-op);
/// 14 = Phase 71 campaign AI base managers (rebuild, factory waves, base defence, base economy).
/// 15 = `ManualFire` / `EnabledByEnhancement` weapons never auto-fire (Seraphim ACU/SCU
///      Laanse missile, Cybran ACU torpedo, Cybran SCU nanite missile).
/// 16 = Phase 89 data-driven abilities: buffs (FA `BuffCalculate`) from enhancements and
///      auras, blueprint `Defense.RegenRate`, enhancement weapons and missile launchers,
///      teleport (`Command::Teleport`), enhancement stealth / cloak fields, FA shield timing
///      (recharge / drain recharge / regen start, full refill, no overkill pass-through) and
///      no continuous teleporter upkeep.
/// 17 = Phase 97 balance parity: FA fire cycles on 0.1 s ticks (muzzle salvos, racks,
///      charge / reload, beam and DoT pulses), weapons fire every `reset` ticks (was
///      `reset + 1`), torpedoes / depth charges only hit naval / submarine targets,
///      `TargetRestrict*` AIR honoured, `Defense` / `Death` weapons never fire at units.
/// 18 = Phase 98 pathing & formations II: hierarchical A* (clusters / regions / portals) with
///      unreachable goals snapped to the nearest reachable cell, FA-style formations for group
///      moves (speed matching, role-ordered rotated slots, trail-following, attack-move pause),
///      hover units path over the water surface, separation never pushes into blocked cells
///      and lets idle units yield / head-on movers sidestep, factory roll-offs spread around
///      the rally point.
/// 19 = Phase 103 game modes: data-driven mode rules stepped after the mission (king of the
///      hill scoring, survival waves; scripted wave armies skip the supremacy / annihilation
///      check) and share conditions on defeat (full share, share until death, to the killer).
///      Default options without a mode simulate exactly as rules 18.
/// 20 = Phase 101 campaign polish: co-op scaling of enemy script spawns and base-manager
///      waves / income by difficulty, base managers garrison scripted units they do not build,
///      `order` may name a commander by type (old co-op campaign replays would diverge).
/// 21 = Phase 101b campaign retune: an attack-moving / patrolling unit whose direct line of
///      fire to the target it acquired is soaked by the terrain keeps closing in instead of
///      stopping in range (flat maps and lobbed weapons simulate exactly as rules 20).
/// 22 = Phase 99 map script compatibility subset: custom maps with a non-trivial `_script.lua`
///      run through a sandboxed deterministic Lua 5.0 interpreter stepped after the game mode
///      (alliances, build restrictions, dynamic resources, script spawns/hooks). Unscripted
///      stock maps and built-in missions simulate identically to rules 21.
/// 23 = Phase 124 faction sim layers (Verdant Bloom): root network gating construction and
///      severing structures, biomass regeneration / enemy slow, mutation (`Command::Mutate`)
///      and spore clouds. Games without layered factions or units simulate as rules 22.
/// 24 = Phase 125 salvage economy & deployables (Rustborn Salvage Fleets): mobile crawler
///      anchoring, deployable turrets/power/radar (`Command::Deploy`), modular hardpoints
///      (`Command::SwapHardpoint`), on-the-spot scrapping (`Command::ScrapUnit`), salvage
///      holds/haulers/refineries and moving scrapyard rebuilding. Games without salvage
///      factions or units simulate as rules 23.
/// 25 = Phase 126 control-field sim layer (The Lattice): node control fields, out-of-field
///      drone stop / decay, supply capacity, residual failover, Phase Gates
///      (`Command::GateTransit`), Lattice Wells, Conduit network tether (`Command::TetherNode`).
///      FA-only, Bloom-only and Rustborn-only games simulate identically to rules 24.
/// 26 = FA structure adjacency parity: buff sets / values from the install's
///      `lua/sim/AdjacencyBuffs.lua` (build cost, upkeep, production, weapon energy, rate of
///      fire) on real edge contact, FA structure maintenance upkeep
///      (`MaintenanceConsumptionPerSecond*`, unpowered intel / fabricators shut off) and
///      `EnergyRequired` weapon charging. Changes every game.
/// 27 = Phase 127 cross-faction balance: content factions' own adjacency sets (faction file
///      `Adjacency`), AI adjacency filling, AI profile knobs / reactions and counter-battery
///      curves for content factions, retuned content data. FA-vs-FA games simulate identically
///      to rules 26.
/// 28 = Phase 151 motion feel, where FA's motion data was ignored: a unit turns from its spawn
///      facing at its turn rate on its first move (it snapped), brakes into a move's
///      destination and into corners sharper than 60° with `MaxBrake` (it halted from full
///      speed in one tick), keeps its momentum along its hull heading while braking into an
///      on-the-spot turn (hover / VTOL aircraft brake into their landing point or the end of
///      a move too), and an idle mobile turret returns to rest at `TurretYawSpeed` 4 s
///      after the last shot (it kept a stale world heading); crowd pushes never carry a moving
///      unit past its `MaxSpeed` (no forward push, sideways at most 0.3 x its speed). Changes
///      every game; Phase 152 bumps again for its own items.
/// 29 = Phase 155 AI that plays like an opponent: AI-only decision changes (the sim
///      itself is untouched — a rules-28 game without AI armies simulates bit-identically;
///      bumped because lockstep peers and savegame shadow-AI resume re-run the AI).
///      `normal` / `hard` gain reactive opponent play (`react`: `Ai.ReactArty`
///      counter-battery curve, reactive shields, expansion raid defence, commander caution,
///      refreshing scout routes, stall re-targeting, working single-unit raids, expansion
///      stall discipline) and teching when the income affords it (`tech_afford`). The frozen
///      benchmarks (`hard19`, `hard52`, the Phase 82 stand-ins, the adaptive floor) and
///      `easy` play exactly as under rules 28.
/// 30 = Phase 131 strategy portfolio: AI-only decision changes (the sim itself is
///      untouched — a rules-29 game without AI armies, or with AI armies that carry no
///      forced plan, simulates bit-identically; bumped because lockstep peers and
///      savegame shadow-AI resume re-run the AI, and a forced `--ai-plan` template now
///      replaces the difficulty profile). The net handshake's AI profile digest also
///      covers the portfolio (protocol unchanged).
/// 31 = Phase 152 gameplay parity leftovers: the ACU death nuke's outer ring (both rings
///      stack) and strategic missiles' outer ring; FA armour types (`armordefinition.lua`:
///      `Overcharge` / `Deathnuke` scaled against `Commander` / `Structure`); manual
///      Overcharge from the blueprint with the 3.3 s pause and the 5000 E drain after the
///      shot; proportional stalls (every consumer gets the same `GetResourceConsumed()`
///      fraction, intel off for `ReactivateTime`, shields drop after two starved ticks and
///      recharge at the fraction); ground units coast to a halt with `MaxBrake`. Changes
///      every game.
/// 32 = Phase 152 movement leftover: hover / VTOL aircraft (transports, gunships cruising,
///      CZAR-style hover attackers, pod drones) steer their ground velocity instead of moving
///      straight at the point while only the hull turns — the velocity changes by at most the
///      craft's acceleration per tick, so a queued corner is flown as a turn, not a sideways
///      slide (FA `Air.KMove` / `KMoveDamping` horizontal-motion controller); a craft hovering
///      over its attack target brakes onto it. Games with such aircraft change; land and naval
///      movement and the formation code are untouched.
/// 33 = Phase 182 deterministic Lua maths: the Lua VM's `math.sin/cos/tan/atan/atan2/log/exp/
///      pow` and the `^` operator use the vendored `det_math` (FreeBSD msun / musl algorithms,
///      pure Rust) instead of the platform C library, so map scripts get the same bits on every
///      OS, C library and CPU. Results can move by about an ulp against a given host libm;
///      only games whose map script feeds such a value into the game change.
/// 34 = Phase 152 formation catch-up (farust design; FA's engine rule is not in the install's
///      data): the anchor paces for members behind their slot (in the open, within the
///      block's reach) so each can close at `min(d / 10, braking speed to its slot with its
///      MaxBrake)` above the slot's speed, never below half the formation speed and not in a
///      choke; members match the anchor's actual pace instead of the formation's top speed,
///      and a member ahead of its slot keeps driving along the route, slower, instead of
///      turning back or standing (a full spacing ahead it still waits). Changes every game
///      that moves surface units as a group.
/// 35 = Phase 198 enhancement audit: a negative enhancement `NewRegenRate` applies (Rustborn
///      Foreman Overclock: -5 hp/s, as documented; total regen still clamped at 0) and FA's
///      `NewDamageRadiusMod` widens the primary weapon's blast (Aeon SCU Stability
///      Suppressant: +4). Only games that install one of those two enhancements change.
/// 36 = Phase 193 artillery parity (FA weapon / projectile rules that were ignored): artillery
///      shells (`WeaponCategory = 'Artillery'` with a `BallisticArc`) fly FA's ballistic arc at
///      gravity 4.9 m/s² with `MuzzleVelocityReduceDistance`, lead moving targets by that
///      flight time, land uniformly inside a `FiringRandomness · d / 12` disc and the Lobo /
///      Zthuee shells split into 5 full-damage fragments; weapons neither pick nor fire at
///      targets inside `MinRadius`; `WeaponUnpacks` weapons unpack (animation length) before
///      firing and `WeaponUnpackLocksMotion` holds the unit still while unpacked; auto-fire
///      tactical missiles (`WeaponCategory = 'Missile'`) fly their projectile's speed
///      profile, track their target and can be intercepted by tactical missile defence; stun
///      buffs respect `TargetAllow` (Medusa: `TECH1,TECH2`). Changes games with artillery,
///      mobile missile launchers, minimum-range weapons or EMP stun weapons.
/// 37 = Phase 195 team resource sharing: `Command::SetShare` sets, per allied army and
///      resource, a percentage of the army's gross production that flows to that ally every
///      economy tick (integer, order independent, never destroying resources; see
///      [`team_share`]); the hard / normal AI shares a sustained surplus with a stalling
///      teammate (profile knob `team_share`). Games without shares (every 1v1, every team
///      game where nobody shares) simulate exactly as rules 36.
/// 38 = Phase 197:
///      economy ranks (lobby option, on in the lobby, off by default in headless tools —
///      with it off the sim is bit-identical to rules 37) and the death-explosion audit
///      (air `DeathImpact` crash damage only when the unit dies airborne, split from the
///      `DeathWeapon` fields). Changes every game with the rank option on, and games
///      where a landed aircraft dies, under either setting.
/// 39 = Phase 190 commander pathing and construction sites: a construction site blocks once
///      its builder starts it (FA), every structure blocks the 4 m cell under its centre and
///      the cells whose centre lies within its FA `Footprint` + 0.5 m (1 x 1 / 2 x 2 buildings
///      used to block nothing), ground units keep their centre `min(radius, 0.5 m)` outside
///      every footprint (pushed to the nearest free face, steered along faces instead of
///      walking in; crowd pushes never shove them in), builders step off the site they stand
///      on before starting (FA; mobile builders' eggs excepted) and walk the last <= 8 m
///      straight to a site when that line is clear, units whose target stands on a blocked
///      cell close the rest straight, the Phase 28 goal rewrite applies to walls only, a group
///      move re-issued to where the block already stands keeps the block's facing (it flipped
///      180° each time) and every member on the slot it holds, slots moved off a building
///      avoid the other slots' cells, and a factory never rolls a unit off into a pocket its
///      base's buildings seal off from the map. Changes every game with structures.
/// 40 = Phase 203 builders build only what their blueprint allows: `Command::Build` accepts a
///      structure only if the builder's own `Economy.BuildableCategory` (plus its
///      engineering-suite enhancements, commanders up to the suite's tier) lists it
///      ([`Catalog::may_build_type`]); the faction's slot table used to let any constructor
///      place any slot structure (a T1 engineer a T2 shield, T3 generator, missile site or
///      experimental). Blueprints without build options (engineering drones) build nothing;
///      hand-made builders outside the roster keep the slot table up to their tier. Every
///      AI level, the campaign base managers and the legacy AI pick a builder that may start
///      the job and produce an engineer of the needed tier first. Changes AI games (FA and
///      content factions) and any game whose orders used the hole.
/// 41 = Phase 204 AI power (AI only, no sim rule changed): the menu levels (easy, normal,
///      hard and what builds on it: Nemesis, Fortress) site every generator flush against a
///      land / air factory side while one is free, then in compact rows against their other
///      generators, never in a factory's roll-off lane (`power_site`); `normal` stops adding
///      T1 generators at 20 once T2 / T3 power stands (`power_t1_cap`); an idle T1 engineer
///      reclaims a T1 generator that touches no adjacency partner once T2 / T3 power carries
///      the drain; in a mass stall no more T1 generators are under way at once than the mass
///      income feeds. Changes every game with one of those AIs.
/// 42 = Phase 205 AI air war (AI only, no sim rule changed): `normal` (`air_war` 10) and the
///      tuned hard and what builds on it (Nemesis, Fortress; `air_war` 20) fight in the air on
///      every map: the first air factory once the land army reaches two thirds of attack
///      strength (or the enemy flies, or 12 minutes pass), ahead of further expansion; more
///      air factories with income; an air scout; interceptors only while the enemy flies;
///      bombers and gunships within a share of the army's mobile mass, bombers in pairs on
///      engineers, extractors and isolated structures their wing outguns the anti-air of (at
///      the target and on the way), else on remembered eco; mobile anti-air in the land army
///      while the enemy flies; T2 / T3 air factory upgrades. Changes every game with one of
///      those AIs.
/// 43 = Phase 260 team sharing by need: `Command::Gift` moves stored mass / energy to an ally
///      now (clamped to what is stored and to the ally's room, never destroying resources),
///      `Command::Ask` opens an army's request for a resource, answered once allies gave the
///      amount (shares and gifts count; open asks are hashed while any is open); the hard /
///      normal AI (and what builds on them) shares by need: every think it gives each ally
///      the part of its shortfall its own spare covers, and asks while it is short and an
///      ally has spare (profile knob `team_need`; Phase 195's percentage rule otherwise).
///      Games without allies, and team games where nobody gifts or asks, simulate exactly
///      as rules 42.
/// 44 = Phase 259 bombs fall like bombs: a winged bomber's bomb weapon (`MuzzleVelocity` 0,
///      not kamikaze) is released at the tick its string's middle comes closest to the target
///      (within `BombDropThreshold` plus the target radius) after the fall time from the
///      bomber's altitude at FA gravity (4.9 m/s²); the bomb inherits the bomber's velocity and
///      lands where the bomber would have been that much later, strings of `MuzzleSalvoSize`
///      bombs fall one by one along the flight line; bomb weapons reach their drop distance;
///      bomber runs lead by the fall time and break off by reach plus a turn. Changes every
///      game in which a bomber drops a bomb.
/// 45 = Phase 206 scouting and reactions, Fortress second pass (AI only, no sim rule
///      changed): from `normal` up (`intel` 1 / 2 / 3 for normal / hard and Nemesis / Fortress)
///      the AI builds its faction's real land scouts and keeps land and air scouts out, with a
///      production budget and replacement delays per level; land scouts and the extra air
///      scouts work an interest list (enemy starts, seen enemy structures, stale radar blips,
///      expansions) by staleness, weight and distance, avoid places scouts died at, known
///      defences and flak, and explore the stalest cells when nothing is due; the first air
///      scout keeps its rules-44 route; radar upgrades with income (and shields, Fortress only);
///      anti-air answers seen enemy aircraft and TMD a seen launcher; the Fortress adds react
///      slots (anti-air, shore torpedo defence and sonar, shields and artillery against
///      artillery, TMD against launchers, point defence against experimentals) and gives a new
///      firebase's guns their own build lane. Phase 206b turtles the Fortress (perimeter first,
///      answers by scouted threat, no T1 artillery bonus once enemy defences are seen, endgame
///      by scouting). Changes every game with one of those AIs.
/// 46 = Phase 250 need model (AI only, no sim rule changed): normal, hard, Nemesis and the
///      Fortress split their mass income across land, air, anti-air, static defence, siege,
///      navy, economy and tech by need (enemy mass seen, fading; the returns of their own
///      spending; the map; the income) instead of fixed shares, caps and income or minute
///      gates; factory counts, unit choice and static wants follow the split; a seeded
///      leaning per army; factories go up in order of how far each kind is below its want.
///      Easy, the benchmarks, stand-ins, the adaptive floor and Legacy are unchanged.
///      Changes every game with one of those AIs.
/// 47 = Phase 255 economy under stall (AI only, no sim rule changed): normal, hard, Nemesis
///      and the Fortress pause the projects that return least for their drain while the
///      requests run short and resume them in reverse order; extractor upgrades start by
///      payback (several at once when that pays), the power target follows the army's own
///      requests, assisting engineers move to what brings the short resource forward.
///      Changes every game with one of those AIs.
/// 48 = Phase 251 air and land that follow the game (AI only, no sim rule changed): for
///      normal, hard, Nemesis and the Fortress the air need grows while strike aircraft pay
///      back (enemy mass killed per mass lost) and shrinks below break-even; strike aircraft
///      are bought only while a wing would find a target that pays (expected return against
///      the flak and fighters seen) and the class has paid back where land reaches the
///      enemy; bombers or gunships by their own returns; land factories give way while air
///      or navy leads or an experimental is built; air factory tiers follow the air budget.
///      Changes every game with one of those AIs.
/// 49 = Phase 258 defence for every level (AI only, no sim rule changed): for normal, hard,
///      Nemesis and the Fortress the places where enemy units met the base or an extractor
///      become approaches, weighed by the enemy mass met there against the own mass standing
///      there (the defence, anti-air, economy and push-hold weights on them ship at 0); a
///      commander the enemy outweighs no longer charges an intruder, and a hurt one falls
///      back to where its own side is stronger. Changes every game with one of those AIs.
/// 50 = SEB-3 flak bursts are air-only: the blast of a splash shell fired at an air target
///      (T2 flak and every other area weapon while it shoots at aircraft; nukes excepted)
///      damages only air units, never surface units or structures under the burst. Changes
///      every game in which such a shell bursts within reach of an enemy surface unit.
/// 51 = sim-leftovers batch (SEB-5/7/8/9/10/11/33/46/54/56/60): turret yaw limits and
///      hull-facing fixed weapons gate firing in the sim; blueprint target priorities order
///      acquisition; stop-and-shoot holds still tanks; winged air dives and hovers per FA
///      data; mass-fabricator production toggles (sim-side, unwired); proportional stall for
///      every consumer; engineering-station reclaim and capture; carrier aircraft storage and
///      launch; weapons destroy props; torpedo interception, sonar blips, the deflector,
///      Chrono Dampener OnFire stun, the EMP-charge stun gate, shoulder-pod drones and Eye of
///      Rhianne remote viewing; 0 hp is dead (regen, repair, staging, refresh and veterancy
///      no longer resurrect); KOTH takes several and rotating hills; co-op partners share the
///      scripted starting mobiles. Changes any game in which one of these mechanics fires
///      (single-hill KOTH, single-player missions and games without the touched units or
///      abilities simulate exactly as rules 50).
/// 52 = SEB-134 / SEB-55 smooth movement and the anti-air projectile: ground paths are
///      string-pulled after A* (a unit turns only at real corners, not at every cell step), a
///      unit rounds a corner of up to 120° at the turning radius of its speed instead of
///      braking into the waypoint and pivoting above 60°, and a corner costs speed by its
///      angle (a third at 60°, a sixth at 120°) instead of stopping the unit; anti-air
///      bullets and missiles (every non-beam anti-air weapon without area damage, and tracking
///      missiles with it) are real projectiles flying at the weapon's muzzle velocity to a led
///      aim point: they can miss an aircraft that turns, and a projectile with `TrackTarget`
///      homes on its target at the blueprint's `TurnRate`; flak (area damage) still bursts at
///      its aim point and beams stay instant. Changes every game with ground units moving
///      through anything but open straight lines and every game in which aircraft are shot at.
/// 53 = veterancy from area weapons: the blast of a landing shell (artillery, missiles,
///      nukes, bombs, torpedoes, overcharge) credits the unit that fired it, so kills by
///      area weapons raise `vet_kills` and the veterancy level like direct hits always did
///      (before, only direct fire and hitscan levelled a unit up, which left almost every T2,
///      T3 and experimental unit at level 0). Changes every game in which a shell with a
///      damage radius kills a unit.
/// 54 = intel-gated targeting (SEB-139) and the Seraphim SCU Overcharge (SEB-46): a weapon
///      acquires on its own (fire at will, return fire, attack-move, patrol, guard) only
///      enemies its army or an ally sees or holds as a radar / sonar blip, as in FA;
///      explicit attack, ground fire and missile launches are unchanged. A non-commander
///      with an `OverCharge` weapon (the Seraphim SCU) may Overcharge once its `Overcharge`
///      enhancement is installed. Changes every game in which a weapon outranges its
///      army's intel.
/// Rules 55 (SEB-143, AI only): the AIs with the Phase 206 intel layer gather intel on
///      purpose. A push whose units outrange their own sight takes a land scout along as
///      its eyes; in supremacy / annihilation the army attacks only what it knows of,
///      splits into detachments once it outguns everything remembered of the enemy, sweeps
///      the cells it has seen least lately, and builds amphibious units when only water
///      leads to what is left. Changes AI games on FA data; the test-catalog `ai.*` pins
///      (no real scouts, assassination) are unchanged.
/// Rules 56 (issue #47, AI only): the supremacy / annihilation hunt finishes games. A
///      radar blip inside the army's full sight (a cloaked unit) is a target: a radar steps
///      to omni when the energy surplus carries it, and an own mobile omni carrier goes to
///      it; ships hunt too, and units that can reach what land units cannot go there first;
///      a place a group gets no closer to for a map crossing is left to other domains; the
///      hunt leaves waiting factories their orders; at the unit cap, when only amphibious
///      units reach what is left, engineers reclaim the cheapest land units for room.
/// Rules 57: large units are found wherever they stand (issue #61): blasts, direct shells,
///      crowd separation, "the goal is taken" and picking a unit under the cursor look as far
///      as the largest body on the map reaches, not a fixed margin, so a battleship or carrier
///      no longer dodges a hit depending on its place in the spatial grid. The AI's threat
///      memory carries the fractions its decay used to round away (issue #54), so small
///      remembered values fade. Air and naval factories offer the engineers their blueprint
///      lists. Changes games with units over 3 m radius and every AI game.
/// Rules 58 (issue #44): group orders form FA's two surface blocks. A move travels in a compact
///      block, an attack-move advances in a wide line, with FA's columns per group size; each
///      unit stands by its role (armour in front, shields and anti-air spread through the
///      block, artillery at the back; frigates, destroyers, capital ships, carriers at sea).
///      The formation waits for stragglers within its longer side, not only its depth. Changes
///      every game with a group order.
pub const RULES_VERSION: u32 = 58;

/// Rules 52: a unit turns on the spot (and stops at the corner) only when the path turns by more
/// than this (120°); shallower corners are rounded at the speed [`Skirmish::turn_speed`] gives.
const CORNER_PIVOT_MRAD: i64 = 2_094;

/// Phase 99: a unit death captured during `step_cleanup` for active map scripts.
#[derive(Debug, Clone)]
pub struct ScriptUnitDeath {
    pub id: UnitId,
    pub army: ArmyId,
    pub type_id: String,
    pub is_commander: bool,
    pub killer_unit: Option<UnitId>,
}

/// Phase 99: pairwise diplomatic relation stored in `Skirmish::alliances`.
pub const ALLIANCE_DEFAULT: u8 = 0;
pub const ALLIANCE_ALLY: u8 = 1;
pub const ALLIANCE_ENEMY: u8 = 2;
pub const ALLIANCE_NEUTRAL: u8 = 3;

#[inline]
fn is_enemy_with_matrix(
    alliances: Option<&[[u8; MAX_ARMIES]; MAX_ARMIES]>,
    a_army: ArmyId,
    a_team: u8,
    b_army: ArmyId,
    b_team: u8,
) -> bool {
    if a_army == b_army {
        return false;
    }
    if let Some(mat) = alliances
        && (a_army as usize) < MAX_ARMIES
        && (b_army as usize) < MAX_ARMIES
    {
        match mat[a_army as usize][b_army as usize] {
            ALLIANCE_ENEMY => return true,
            ALLIANCE_ALLY | ALLIANCE_NEUTRAL => return false,
            _ => {}
        }
    }
    a_team != b_team
}

/// Phase 70: most armies in one world (8 map armies plus co-op partners in campaign
/// operations that already declare 8 armies).
pub const MAX_ARMIES: usize = 16;

/// Phase 190: borrowed view of the structure / construction-site footprint boxes
/// (disjoint from `Skirmish::units`, so movement can query it while it moves a unit).
#[derive(Clone, Copy)]
struct ObstacleView<'a> {
    boxes: &'a [RectBox],
    cells: &'a BTreeMap<u32, Vec<u32>>,
    grid: &'a PathGrid,
    size: (i64, i64),
}

impl<'a> ObstacleView<'a> {
    /// The obstacle boxes (grown by `clearance`) containing `p` strictly, by index.
    fn at(self, p: (i64, i64), clearance: i64) -> impl Iterator<Item = usize> + 'a {
        let g = self.grid;
        let key = if p.0 < 0 || p.1 < 0 || p.0 > self.size.0 || p.1 > self.size.1 {
            None
        } else {
            let (cx, cz) = g.world_to_cell(p.0, p.1);
            Some(cz * g.width + cx)
        };
        let boxes = self.boxes;
        key.and_then(|k| self.cells.get(&k))
            .into_iter()
            .flatten()
            .map(|&i| i as usize)
            .filter(move |&i| boxes[i].expanded(clearance).strictly_contains(p.0, p.1))
    }

    /// Steering around a footprint box. `None` when the step `from -> to` enters no box (or the
    /// mover already stands inside one: [`Skirmish::resolve_footprints`] moves it out).
    /// Otherwise `Some((q, goal_inside))`: `q` is the same-length step along the box's face
    /// toward the next corner on the shorter way round the box to `wp` (or `from` when that
    /// is blocked too), and `goal_inside` says `wp` itself lies in the box.
    ///
    /// The 4 m path grid blocks only the cell under a small building's centre (FA paths on a
    /// 1 m grid), so a leg through an open neighbour cell may clip the building's body; without
    /// this the mover walked in, got pushed back out, and stalled there for minutes.
    fn slide(self, from: (i64, i64), to: (i64, i64), wp: (i64, i64), c: i64) -> Option<((i64, i64), bool)> {
        let i = self.at(to, c).next()?;
        if self.at(from, c).next().is_some() {
            return None;
        }
        let e = self.boxes[i].expanded(c);
        if e.strictly_contains(wp.0, wp.1) {
            return Some((from, true));
        }
        // Corners counter-clockwise; walk the perimeter both ways from where the mover stands
        // to the first corner with a clear line to `wp`, and take the shorter way round (a
        // "nearest corner" rule flipped back and forth in the gap between two buildings).
        let k = [(e.x0, e.z0), (e.x1, e.z0), (e.x1, e.z1), (e.x0, e.z1)];
        // A line from corner `i` to `wp` runs through the box iff it heads inward on both axes.
        let clear = |i: usize| {
            let (dx, dz) = (wp.0 - k[i].0, wp.1 - k[i].1);
            let in_x = if k[i].0 == e.x0 { dx > 0 } else { dx < 0 };
            let in_z = if k[i].1 == e.z0 { dz > 0 } else { dz < 0 };
            !(in_x && in_z)
        };
        let (west, east, south, north) = (from.0 <= e.x0, from.0 >= e.x1, from.1 <= e.z0, from.1 >= e.z1);
        // (first corner counter-clockwise, first corner clockwise) from the mover's spot.
        let (ccw0, cw0) = match (west, east, south, north) {
            (true, _, true, _) => (0, 0),
            (_, true, true, _) => (1, 1),
            (_, true, _, true) => (2, 2),
            (true, _, _, true) => (3, 3),
            (_, _, true, _) => (1, 0),
            (_, true, _, _) => (2, 1),
            (_, _, _, true) => (3, 2),
            _ => (0, 3),
        };
        let way = |first: usize, step: usize| {
            let mut at = from;
            let mut cost = 0i64;
            let mut i = first;
            for _ in 0..4 {
                if k[i] != at {
                    cost += isqrt(dist_sq(at, k[i]));
                    at = k[i];
                }
                if clear(i) {
                    return cost + isqrt(dist_sq(k[i], wp));
                }
                i = (i + step) % 4;
            }
            i64::MAX
        };
        // At a corner itself the first corner each way is the next one round.
        let (a, b) = if ccw0 == cw0 && k[ccw0] == from { ((ccw0 + 1) % 4, (cw0 + 3) % 4) } else { (ccw0, cw0) };
        let (ca, cb) = (way(a, 1), way(b, 3));
        let corner = if ca == i64::MAX && cb == i64::MAX {
            None
        } else if ca <= cb {
            Some(k[a])
        } else {
            Some(k[b])
        };
        let Some(corner) = corner else { return Some((from, false)) };
        let mut q = Vec2 { x: from.0, y: from.1 };
        Skirmish::approach(&mut q, corner, isqrt(dist_sq(from, to)).max(1));
        let q = (q.x, q.y);
        let ok = q.0 >= 0 && q.1 >= 0 && q.0 <= self.size.0 && q.1 <= self.size.1 && self.at(q, c).next().is_none();
        Some((if ok { q } else { from }, false))
    }
}

/// Phase 60: axis-aligned rectangular structure box in milli-units (`[x0, x1] × [z0, z1]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectBox {
    pub x0: i64,
    pub z0: i64,
    pub x1: i64,
    pub z1: i64,
}

impl RectBox {
    pub const fn from_center(x: i64, z: i64, half: (i64, i64)) -> Self {
        Self { x0: x - half.0, z0: z - half.1, x1: x + half.0, z1: z + half.1 }
    }

    /// True iff the two boxes have positive-area intersection (strictly overlapping).
    /// Boxes that merely touch along an edge or corner return `false`.
    pub const fn overlaps(&self, other: &Self) -> bool {
        self.x0 < other.x1 && self.x1 > other.x0 && self.z0 < other.z1 && self.z1 > other.z0
    }

    /// True iff the two boxes share a positive-length edge without overlapping.
    pub const fn touches_edge(&self, other: &Self) -> bool {
        let touch_x = (self.x1 == other.x0 || self.x0 == other.x1) && self.z0 < other.z1 && self.z1 > other.z0;
        let touch_z = (self.z1 == other.z0 || self.z0 == other.z1) && self.x0 < other.x1 && self.x1 > other.x0;
        touch_x || touch_z
    }

    /// True if `(x, z)` lies inside or on the boundary of this box.
    pub const fn contains_point(&self, x: i64, z: i64) -> bool {
        x >= self.x0 && x <= self.x1 && z >= self.z0 && z <= self.z1
    }

    /// Phase 190: true if `(x, z)` lies strictly inside this box (not on its boundary).
    pub const fn strictly_contains(&self, x: i64, z: i64) -> bool {
        x > self.x0 && x < self.x1 && z > self.z0 && z < self.z1
    }

    /// Phase 190: this box grown by `d` on every side.
    pub const fn expanded(&self, d: i64) -> Self {
        Self { x0: self.x0 - d, z0: self.z0 - d, x1: self.x1 + d, z1: self.z1 + d }
    }

    /// True if the closed line segment from `a` to `b` intersects this box (UI helper).
    pub fn intersects_segment(&self, a: (i64, i64), b: (i64, i64)) -> bool {
        if self.contains_point(a.0, a.1) || self.contains_point(b.0, b.1) {
            return true;
        }
        let dx = (b.0 - a.0) as f64;
        let dz = (b.1 - a.1) as f64;
        let mut tmin = 0.0f64;
        let mut tmax = 1.0f64;
        let clip = |p: f64, q: f64, tmin: &mut f64, tmax: &mut f64| -> bool {
            if p == 0.0 {
                return q >= 0.0;
            }
            let r = q / p;
            if p < 0.0 {
                if r > *tmax {
                    return false;
                }
                if r > *tmin {
                    *tmin = r;
                }
            } else {
                if r < *tmin {
                    return false;
                }
                if r < *tmax {
                    *tmax = r;
                }
            }
            true
        };
        clip(-dx, (a.0 - self.x0) as f64, &mut tmin, &mut tmax)
            && clip(dx, (self.x1 - a.0) as f64, &mut tmin, &mut tmax)
            && clip(-dz, (a.1 - self.z0) as f64, &mut tmin, &mut tmax)
            && clip(dz, (self.z1 - a.1) as f64, &mut tmin, &mut tmax)
            && tmin <= tmax
    }
}

/// Phase 60: per-cell build-site availability grid for one candidate structure placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteCellGrid {
    pub rect: RectBox,
    pub nx: u32,
    pub nz: u32,
    /// Row-major `iz * nx + ix`: `true` = cell is free (green), `false` = blocked (red).
    pub cells: Vec<bool>,
}

impl SiteCellGrid {
    pub fn cell_free(&self, ix: u32, iz: u32) -> bool {
        self.cells.get((iz as usize) * (self.nx as usize) + ix as usize).copied().unwrap_or(false)
    }

    pub fn all_free(&self) -> bool {
        !self.cells.is_empty() && self.cells.iter().all(|&ok| ok)
    }
}

/// Phase 60: snaps one coordinate (milli-units) to FA's 1 m build grid:
/// odd cell counts snap to cell centres (`k * SCALE + SCALE / 2`), even cell counts to
/// cell corners (`k * SCALE`).
pub fn snap_grid_axis(coord: i64, cells: u32) -> i64 {
    if cells & 1 == 1 {
        coord.div_euclid(SCALE) * SCALE + SCALE / 2
    } else {
        (coord + SCALE / 2).div_euclid(SCALE) * SCALE
    }
}

/// Phase 60: flush, mutually non-overlapping candidate centers of size `2 * build_half`
/// ringing all four edges of `anchor` in clockwise order (North, East, South, West).
/// When the placed building is wider than the anchor edge (e.g. an 8×8 T3 pgen around a
/// 6×6 T3 mass fabricator), slots align in FA's pinwheel arrangement so corners never clash.
pub fn ring_slots_around_box(anchor: RectBox, build_half: (i64, i64)) -> Vec<(i64, i64)> {
    let bhx = build_half.0.max(SCALE / 2);
    let bhz = build_half.1.max(SCALE / 2);
    let bw = 2 * bhx;
    let bh = 2 * bhz;
    let ax = (anchor.x1 - anchor.x0).max(SCALE);
    let az = (anchor.z1 - anchor.z0).max(SCALE);
    let mut raw: Vec<(i64, i64)> = Vec::new();

    // North edge (building's south edge touches anchor.z0)
    let nz = anchor.z0 - bhz;
    if bw <= ax {
        let count = (ax / bw).max(1);
        let pad = ((ax - count * bw) / SCALE / 2) * SCALE;
        for i in 0..count {
            raw.push((anchor.x0 + pad + i * bw + bhx, nz));
        }
    } else {
        raw.push((anchor.x1 - bhx, nz));
    }

    // East edge (building's west edge touches anchor.x1)
    let ex = anchor.x1 + bhx;
    if bh <= az {
        let count = (az / bh).max(1);
        let pad = ((az - count * bh) / SCALE / 2) * SCALE;
        for i in 0..count {
            raw.push((ex, anchor.z0 + pad + i * bh + bhz));
        }
    } else {
        raw.push((ex, anchor.z1 - bhz));
    }

    // South edge (building's north edge touches anchor.z1), right-to-left (clockwise)
    let sz = anchor.z1 + bhz;
    if bw <= ax {
        let count = (ax / bw).max(1);
        let pad = ((ax - count * bw) / SCALE / 2) * SCALE;
        for i in (0..count).rev() {
            raw.push((anchor.x0 + pad + i * bw + bhx, sz));
        }
    } else {
        raw.push((anchor.x0 + bhx, sz));
    }

    // West edge (building's east edge touches anchor.x0), bottom-to-top (clockwise)
    let wx = anchor.x0 - bhx;
    if bh <= az {
        let count = (az / bh).max(1);
        let pad = ((az - count * bh) / SCALE / 2) * SCALE;
        for i in (0..count).rev() {
            raw.push((wx, anchor.z0 + pad + i * bh + bhz));
        }
    } else {
        raw.push((wx, anchor.z0 + bhz));
    }

    let mut out: Vec<(i64, i64)> = Vec::with_capacity(raw.len());
    let mut boxes: Vec<RectBox> = Vec::with_capacity(raw.len());
    for (cx, cz) in raw {
        let b = RectBox::from_center(cx, cz, (bhx, bhz));
        if !boxes.iter().any(|prev| prev.overlaps(&b)) {
            boxes.push(b);
            out.push((cx, cz));
        }
    }
    out
}

/// Phase 29: milliradians per degree, scaled by 1000 (17.453 mrad / deg).
const MRAD_PER_DEG_MILLI: i64 = 17_453;

/// Phase 59: high-level motion class from blueprint `Physics.MotionType` + transport/air data,
/// used by the flight model and `farust roster --speeds`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum MotionKind {
    #[default]
    None,
    Land,
    Hover,
    Amphibious,
    Naval,
    Air,
    Transport,
}

impl MotionKind {
    pub fn label(self) -> &'static str {
        match self {
            MotionKind::None => "static",
            MotionKind::Land => "land",
            MotionKind::Hover => "hover",
            MotionKind::Amphibious => "amphibious",
            MotionKind::Naval => "naval",
            MotionKind::Air => "air",
            MotionKind::Transport => "transport",
        }
    }
}

/// Phase 59: quantized blueprint movement & flight dynamics (integer-only, derived once at load).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MotionSpec {
    /// Speed gain per tick (milli-units/tick per tick, i.e. `MaxAcceleration * SCALE / TICK_HZ^2`).
    pub accel_per_tick: i64,
    /// Braking deceleration per tick (same units as `accel_per_tick`).
    pub brake_per_tick: i64,
    /// Cruise turn rate (milliradians per tick).
    pub turn_rate_mrad: i64,
    /// Combat turn rate (milliradians per tick) for winged aircraft (`Air.CombatTurnSpeed`).
    pub combat_turn_mrad: i64,
    /// Minimum cruise airspeed per tick (milli-units/tick, `Air.MinAirspeed`); 0 = hover-capable.
    pub min_speed_per_tick: i64,
    /// Aircraft bank scaling (`Air.BankFactor * 1000`, milli).
    pub bank_factor_milli: i64,
    /// Fixed-wing aircraft (`Air.Winged == true`): flies passes & circles instead of hovering.
    pub winged: bool,
    /// Gunship / circling VTOL aircraft: strafe-circles targets at weapon range.
    pub circling_air: bool,
    /// SEB-11: turn-rate multiplier while circling (`Air.CirclingTurnMult * 1000`, milli).
    pub circling_turn_mult_milli: i64,
    /// Distance past target to extend after an attack pass (`Air.BreakOffDistance`, milli).
    pub break_off_dist: i64,
    /// Proximity to target that triggers a break-off pass (`Air.BreakOffTrigger`, milli).
    pub break_off_trigger: i64,
    /// Winged bomber (`BOMBER` or long surface pass): makes extended bombing runs.
    pub bomber: bool,
    /// Blueprint locomotion classification for speed auditing.
    pub motion_kind: MotionKind,
    /// Phase 190: `Physics.Elevation` of a land hover unit (milli). Render-only: the renderer
    /// draws hover units this high above the ground; the sim never reads it.
    pub hover_elevation: i64,
    /// Phase 209: `RULEUMT_Amphibious` (ACUs, SACUs, Monkeylord, Wagner, ...): walks on the
    /// seabed under water, unlike `RULEUMT_AmphibiousFloating` (engineers) that floats.
    /// Render-only: the renderer draws these on the terrain under the water; the sim never
    /// reads it (FA's `Seabed` layer rules are Phase 222).
    pub seabed: bool,
}

impl MotionSpec {
    /// Sensible quantized defaults for synthetic units (used by tests without raw blueprints).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn default_for(domain: NavDomain, speed_per_tick: i64, winged: bool) -> Self {
        if speed_per_tick <= 0 {
            return Self::default();
        }
        let accel = (speed_per_tick / TICK_HZ as i64).max(1);
        if domain == NavDomain::Air {
            let min_v = if winged { (speed_per_tick * 2 / 3).max(1) } else { 0 };
            let turn = if winged { 150 } else { 180 };
            Self {
                accel_per_tick: accel,
                brake_per_tick: accel,
                turn_rate_mrad: turn,
                combat_turn_mrad: turn,
                min_speed_per_tick: min_v,
                bank_factor_milli: if winged { 2_000 } else { 100 },
                winged,
                circling_air: false,
                circling_turn_mult_milli: 1000,
                break_off_dist: if winged { 10 * SCALE } else { 0 },
                break_off_trigger: if winged { 15 * SCALE } else { 0 },
                bomber: false,
                motion_kind: MotionKind::Air,
                hover_elevation: 0,
                seabed: false,
            }
        } else {
            let turn = match domain {
                NavDomain::Naval => 87, // ~50 deg/s
                _ => 157,               // ~90 deg/s
            };
            let motion_kind = match domain {
                NavDomain::Naval => MotionKind::Naval,
                NavDomain::Amphibious => MotionKind::Amphibious,
                _ => MotionKind::Land,
            };
            Self {
                accel_per_tick: accel,
                brake_per_tick: accel,
                turn_rate_mrad: turn,
                combat_turn_mrad: turn,
                min_speed_per_tick: 0,
                bank_factor_milli: 0,
                winged: false,
                circling_air: false,
                circling_turn_mult_milli: 1000,
                break_off_dist: 0,
                break_off_trigger: 0,
                bomber: false,
                motion_kind,
                hover_elevation: 0,
                seabed: false,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn from_blueprint(
        role: Role,
        domain: NavDomain,
        motion: &str,
        is_static: bool,
        speed_per_tick: i64,
        root: &Value,
        cats: &[String],
        weapons: &[WeaponType],
        is_transport: bool,
    ) -> Self {
        if is_static || speed_per_tick <= 0 {
            return Self { motion_kind: MotionKind::None, ..Self::default() };
        }
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let per_tick = |v: f64| q(v) / TICK_HZ as i64;
        let accel_q = |v: f64| (v * SCALE as f64 / (TICK_HZ * TICK_HZ) as f64).round() as i64;
        let deg_to_mrad_tick =
            |deg: f64| (((deg * MRAD_PER_DEG_MILLI as f64) / 1000.0).round() as i64 / TICK_HZ as i64).max(1);
        let rad_to_mrad_tick = |rad: f64| ((rad * 1000.0 / TICK_HZ as f64).round() as i64).max(1);
        let has_cat = |c: &str| cats.iter().any(|x| x.eq_ignore_ascii_case(c));
        let phys = root.get("Physics");
        let air = root.get("Air");

        if domain == NavDomain::Air {
            let winged = air.and_then(|a| a.get_bool("Winged")).unwrap_or(false);
            let max_v_f = air
                .and_then(|a| a.get_f64("MaxAirspeed"))
                .or_else(|| phys.and_then(|p| p.get_f64("MaxSpeed")))
                .unwrap_or(speed_per_tick as f64 * TICK_HZ as f64 / SCALE as f64)
                .max(0.1);
            let k_move = air.and_then(|a| a.get_f64("KMove")).filter(|&v| v > 0.0).unwrap_or(1.0);
            let raw_accel =
                phys.and_then(|p| p.get_f64("MaxAcceleration")).filter(|&v| v > 0.0).unwrap_or(max_v_f * k_move);
            let accel_per_tick = accel_q(raw_accel).clamp(1, speed_per_tick);
            let brake_per_tick = phys
                .and_then(|p| p.get_f64("MaxBrake"))
                .filter(|&v| v > 0.0)
                .map(accel_q)
                .unwrap_or(accel_per_tick)
                .clamp(1, speed_per_tick);
            let turn_rate_mrad = if let Some(ts) = air.and_then(|a| a.get_f64("TurnSpeed")).filter(|&v| v > 0.0) {
                rad_to_mrad_tick(ts)
            } else if let Some(tr) = phys.and_then(|p| p.get_f64("TurnRate")).filter(|&v| v > 0.0) {
                deg_to_mrad_tick(tr)
            } else {
                let kt = air.and_then(|a| a.get_f64("KTurn")).filter(|&v| v > 0.0).unwrap_or(1.0);
                rad_to_mrad_tick((kt * 2.0).clamp(1.0, 4.0))
            };
            let combat_turn_mrad = air
                .and_then(|a| a.get_f64("CombatTurnSpeed"))
                .filter(|&v| v > 0.0)
                .map(rad_to_mrad_tick)
                .unwrap_or(turn_rate_mrad);
            let raw_min = air.and_then(|a| a.get_f64("MinAirspeed")).filter(|&v| v > 0.0).map(per_tick).unwrap_or(0);
            let min_speed_per_tick = if winged {
                let m = if raw_min > 0 { raw_min } else { speed_per_tick * 2 / 3 };
                m.clamp(1, speed_per_tick)
            } else {
                raw_min.clamp(0, speed_per_tick)
            };
            let bank_factor_milli = air
                .and_then(|a| a.get_f64("BankFactor"))
                .map(|b| q(b.abs()))
                .unwrap_or(if winged { 2_000 } else { 100 });
            let break_off_dist = air.and_then(|a| a.get_f64("BreakOffDistance")).map(|d| q(d.max(0.0))).unwrap_or(0);
            let break_off_trigger = air
                .and_then(|a| a.get_f64("BreakOffTrigger"))
                .map(|d| q(d.max(0.0)))
                .unwrap_or(if break_off_dist > 0 { 15 * SCALE } else { 0 });
            let hover_over_attack = air.and_then(|a| a.get_bool("HoverOverAttack")).unwrap_or(false);
            let has_surface_weapon = weapons.iter().any(|w| w.anti_surface);
            let has_bomb_weapon = root.get("Weapon").map(Value::table_list).unwrap_or_default().iter().any(|w| {
                w.get_bool("NeedToComputeBombDrop").unwrap_or(false) || w.get_str("WeaponCategory") == Some("Bomb")
            });
            let bomber = winged
                && (has_cat("BOMBER") || has_bomb_weapon || (has_surface_weapon && break_off_dist >= 15 * SCALE));
            let circling_air = !winged
                && !hover_over_attack
                && !is_transport
                && min_speed_per_tick > 0
                && role != Role::Engineer
                && !weapons.is_empty();
            let motion_kind = if is_transport { MotionKind::Transport } else { MotionKind::Air };
            // SEB-11: turn-rate multiplier while circling (gunships carry 3).
            let circle_mult = air.and_then(|a| a.get_f64("CirclingTurnMult")).filter(|&v| v > 0.0).unwrap_or(1.0);
            let circling_turn_mult_milli = (circle_mult * 1000.0).round() as i64;
            return Self {
                accel_per_tick,
                brake_per_tick,
                turn_rate_mrad,
                combat_turn_mrad,
                min_speed_per_tick,
                bank_factor_milli,
                winged,
                circling_air,
                circling_turn_mult_milli,
                break_off_dist,
                break_off_trigger,
                bomber,
                motion_kind,
                hover_elevation: 0,
                seabed: false,
            };
        }

        let max_v_f = phys
            .and_then(|p| p.get_f64("MaxSpeed"))
            .unwrap_or(speed_per_tick as f64 * TICK_HZ as f64 / SCALE as f64)
            .max(0.1);
        let raw_accel = phys.and_then(|p| p.get_f64("MaxAcceleration")).filter(|&v| v > 0.0).unwrap_or(max_v_f);
        let raw_brake = phys.and_then(|p| p.get_f64("MaxBrake")).filter(|&v| v > 0.0).unwrap_or(raw_accel);
        let accel_per_tick = accel_q(raw_accel).clamp(1, speed_per_tick);
        let brake_per_tick = accel_q(raw_brake).clamp(1, speed_per_tick);
        let turn_deg = phys.and_then(|p| p.get_f64("TurnRate")).filter(|&v| v > 0.0).unwrap_or(90.0);
        let turn_rate_mrad = deg_to_mrad_tick(turn_deg);
        let motion_kind = match motion {
            "RULEUMT_Hover" => MotionKind::Hover,
            "RULEUMT_Water" | "RULEUMT_SurfacingSub" => MotionKind::Naval,
            "RULEUMT_Amphibious" | "RULEUMT_AmphibiousFloating" => MotionKind::Amphibious,
            _ => MotionKind::Land,
        };
        Self {
            accel_per_tick,
            brake_per_tick,
            turn_rate_mrad,
            combat_turn_mrad: turn_rate_mrad,
            min_speed_per_tick: 0,
            bank_factor_milli: 0,
            winged: false,
            circling_air: false,
            circling_turn_mult_milli: 1000,
            break_off_dist: 0,
            break_off_trigger: 0,
            bomber: false,
            motion_kind,
            seabed: motion == "RULEUMT_Amphibious",
            hover_elevation: if motion_kind == MotionKind::Hover {
                phys.and_then(|p| p.get_f64("Elevation")).map(|e| q(e.clamp(0.0, 4.0))).unwrap_or(0)
            } else {
                0
            },
        }
    }
}

/// Phase 89: one auto weapon from its blueprint table (shared by always-on and
/// enhancement-enabled weapons).
fn weapon_type_from(t: &Value, label: String, r: f64, role: Role, tier: u8, is_winged_air: bool) -> Option<WeaponType> {
    let q = |v: f64| (v * SCALE as f64).round() as i64;
    let per_tick = |v: f64| q(v) / TICK_HZ as i64;
    let mut d = t.get_f64("Damage").unwrap_or(0.0);
    if d <= 0.0 && role != Role::PointDefense && role != Role::AntiAir && tier >= 2 {
        // Fallback for salvo weapons without inline Damage parsed cleanly
        d = if tier == 4 { 400.0 } else { 80.0 };
    }
    let rof = t.get_f64("RateOfFire").unwrap_or(1.0);
    if d <= 0.0 || r <= 0.0 || rof <= 0.0 {
        return None;
    }
    // Phase 97: damage per projectile — beams deal one hit per collision pulse over their
    // lifetime, DoT shells all their pulses (both land as one hit per projectile).
    let beam_life = t.get_f64("BeamLifetime").unwrap_or(0.0);
    let d = if beam_life > 0.0 {
        let iround = |x: f64| (x + 0.5).floor() as i64;
        let delay = t.get_f64("BeamCollisionDelay").unwrap_or(0.0);
        d * (1 + iround(beam_life * 10.0) / (iround(delay * 10.0) + 1)) as f64
    } else {
        d * t.get_f64("DoTPulses").unwrap_or(1.0).max(1.0) + t.get_f64("InitialDamage").unwrap_or(0.0)
    };
    let (burst, cycle) = Burst::from_blueprint(t, rof);

    let layers_str = t
        .get("FireTargetLayerCapsTable")
        .map(|tbl| {
            ["Land", "Air", "Water", "Seabed"].iter().filter_map(|k| tbl.get_str(k)).collect::<Vec<_>>().join("|")
        })
        .unwrap_or_default();
    let range_cat = t.get_str("RangeCategory").unwrap_or("");
    let explicit_aa =
        role == Role::AntiAir || range_cat == "UWRC_AntiAir" || label.contains("AA") || layers_str.contains("Air");
    let only_aa = role == Role::AntiAir
        || range_cat == "UWRC_AntiAir"
        || (layers_str.contains("Air")
            && !layers_str.contains("Land")
            && !layers_str.contains("Water")
            && !layers_str.contains("Seabed"));
    // Phase 97: `TargetRestrictOnlyAllow = 'AIR'` / `TargetRestrictDisallow = '.., AIR'`.
    let restrict_has = |k: &str, cat: &str| {
        t.get_str(k).is_some_and(|v| v.split([',', ' ']).any(|c| c.trim().eq_ignore_ascii_case(cat)))
    };
    let anti_air = explicit_aa && !restrict_has("TargetRestrictDisallow", "AIR");
    let anti_surface = !only_aa && !restrict_has("TargetRestrictOnlyAllow", "AIR");
    // Phase 97: depth charges (`Seabed|Sub` without `Water`) only hit submarines.
    let sub_only = anti_surface
        && layers_str.contains("Sub")
        && !layers_str.contains("Water")
        && !layers_str.contains("Land")
        && !layers_str.contains("Air");
    // Phase 97: torpedoes (target layers `Water` / `Sub` / `Seabed` only) never hit land.
    let naval_only = anti_surface
        && !layers_str.is_empty()
        && !layers_str.contains("Land")
        && !layers_str.contains("Air")
        && (layers_str.contains("Water") || layers_str.contains("Sub"));
    // SEB-9: every FA `Anti Navy` weapon only engages naval targets (none lists `Land`;
    // table-less torpedoes like the destroyer's `Torpedo1` are covered here).
    let anti_navy = anti_surface && t.get_str("WeaponCategory") == Some("Anti Navy");
    // SEB-9: torpedo heuristic for blueprints whose projectile cannot be resolved (no
    // `projectiles.scd` at hand, e.g. mods): `Anti Navy` minus depth charges. The catalog
    // overwrites this with the projectile's real categories whenever it can.
    let torpedo = anti_navy && !sub_only;

    let splash_radius = t.get_f64("DamageRadius").map(q).unwrap_or(0).max(0);
    let muzzle_velocity = t.get_f64("MuzzleVelocity").map(per_tick).unwrap_or(0).max(0);
    let turret_yaw_bone = t.get_str("TurretBoneYaw").map(ToOwned::to_owned);
    let turret_pitch_bone = t.get_str("TurretBonePitch").map(ToOwned::to_owned);
    let deg_to_mrad = |deg: f64| ((deg * MRAD_PER_DEG_MILLI as f64) / 1000.0).round() as i64;
    let turreted = t.get_bool("Turreted").unwrap_or(turret_yaw_bone.is_some()) && turret_yaw_bone.is_some();
    let turret_yaw_speed = if turreted {
        (deg_to_mrad(t.get_f64("TurretYawSpeed").unwrap_or(90.0).max(1.0)) / TICK_HZ as i64).max(1)
    } else {
        0
    };
    let firing_tolerance = deg_to_mrad(t.get_f64("FiringTolerance").unwrap_or(2.0).clamp(0.0, 180.0)).max(5);
    // SEB-5: FA firing arcs. `TurretYaw ± TurretYawRange` clamp the aim manipulator
    // (`lua/sim/weapon.lua` `GetTurretYawMinMax`, turreted weapons only — a fixed weapon
    // gets no aim controller); `HeadingArcCenter ± HeadingArcRange` gate what the weapon
    // may target relative to the body; `SlavedToBody` makes the body face the target
    // (within `SlavedToBodyArcRange`, else exactly). Ranges are half-angles; 0/absent or
    // >= 180 (a full circle) = unrestricted.
    let arc_mrad = |key: &str| t.get_f64(key).filter(|&v| v > 0.0 && v < 180.0).map_or(0, deg_to_mrad);
    let (turret_center_mrad, turret_range_mrad) = if turreted {
        (deg_to_mrad(t.get_f64("TurretYaw").unwrap_or(0.0)), arc_mrad("TurretYawRange"))
    } else {
        (0, 0)
    };
    let slave_to_body = t.get_bool("SlavedToBody").unwrap_or(false);
    let slave_arc_mrad =
        if slave_to_body { t.get_f64("SlavedToBodyArcRange").filter(|&v| v > 0.0).map_or(0, deg_to_mrad) } else { 0 };
    let heading_range_mrad = arc_mrad("HeadingArcRange");
    let heading_center_mrad =
        if heading_range_mrad > 0 { deg_to_mrad(t.get_f64("HeadingArcCenter").unwrap_or(0.0)) } else { 0 };
    let target_priorities = t
        .get("TargetPriorities")
        .map(Value::string_list)
        .unwrap_or_default()
        .iter()
        .map(|s| CatExpr::parse_fa(s))
        .collect();
    let lead_target = t.get_bool("LeadTarget").unwrap_or(true);
    let emp = t.get_str("DamageType") == Some("EMP");
    let stun = weapon_stun(t);
    let kamikaze = t.get_str("WeaponCategory") == Some("Kamikaze");
    let is_bomb = t.get_bool("NeedToComputeBombDrop").unwrap_or(false) || t.get_str("WeaponCategory") == Some("Bomb");
    // Phase 259 (rules 44): a winged aircraft's bomb with `MuzzleVelocity = 0` falls; it is
    // no longer taken for a beam.
    let bomb = (is_winged_air && is_bomb && muzzle_velocity <= 0 && !kamikaze).then(|| BombSpec {
        threshold: t.get_f64("BombDropThreshold").filter(|&v| v > 0.0).map_or(BOMB_DEFAULT_THRESHOLD, q),
    });
    let beam = bomb.is_none()
        && (t.get("BeamLifetime").is_some() || t.get_bool("ContinuousBeam").unwrap_or(false) || muzzle_velocity <= 0);
    // SEB-5: the data's own heading arc replaces the fallback cone when present.
    let forward_arc_mrad = if heading_range_mrad > 0 {
        0
    } else if is_winged_air {
        let yaw_range = t.get_f64("TurretYawRange");
        if let Some(yr) = yaw_range.filter(|&r| (10.0..179.0).contains(&r)) {
            deg_to_mrad(yr)
        } else if is_bomb || !t.get_bool("Turreted").unwrap_or(turret_yaw_bone.is_some()) {
            785 // ±45° forward pass cone for bombs / fixed-wing nose mounts
        } else {
            0
        }
    } else {
        0
    };
    // FA `defaultweapons.lua` `StartEconomyDrain` (L132-149): a weapon charges only with both
    // `EnergyRequired` and `EnergyDrainPerSecond`; the charge takes at least 0.1 s (one tick).
    let req = t.get_f64("EnergyRequired").filter(|&v| v > 0.0).map(q).unwrap_or(0);
    let drain = t.get_f64("EnergyDrainPerSecond").filter(|&v| v > 0.0).map(per_tick).unwrap_or(0);
    let (energy_required, energy_drain_per_tick) = if req > 0 && drain > 0 { (req, drain) } else { (0, 0) };
    // `EnergyChargeForFirstShot = false` (L81-83): the first salvo is free (Mavor, Scathis);
    // every other energy weapon charges before its first shot too.
    let energy_charge_first = energy_required > 0 && t.get_bool("EnergyChargeForFirstShot") != Some(false);
    // Phase 193: FA fire-model details.
    let arc = t.get_str("BallisticArc").unwrap_or("RULEUBA_None");
    let arty = (t.get_str("WeaponCategory") == Some("Artillery")
        && matches!(arc, "RULEUBA_HighArc" | "RULEUBA_LowArc")
        && splash_radius > 0
        && muzzle_velocity > 0
        && !beam
        && !kamikaze)
        .then(|| {
            let frag = t.get_str("ProjectileId").and_then(fragmenting_shell);
            ArtySpec {
                high_arc: arc == "RULEUBA_HighArc",
                velocity: q(t.get_f64("MuzzleVelocity").unwrap_or(0.0)),
                reduce_dist: q(t.get_f64("MuzzleVelocityReduceDistance").unwrap_or(0.0).max(0.0)),
                randomness_milli: q(t.get_f64("FiringRandomness").unwrap_or(0.0).max(0.0)),
                fragments: frag.map_or(0, |f| f.0),
                fragment_center: frag.is_some_and(|f| f.1),
                fragment_ring: frag.map_or(0, |f| f.2),
            }
        });
    let stun_buff = t
        .get("Buffs")
        .map(Value::table_list)
        .unwrap_or_default()
        .into_iter()
        .find(|b| b.get_str("BuffType") == Some("STUN"));
    let stun_tiers = stun_buff.as_ref().map_or(0, |b| stun_tier_mask(b.get_str("TargetAllow")));
    let stun_disallow = stun_buff.as_ref().map_or(0, |b| stun_disallow_mask(b.get_str("TargetDisallow")));
    let unpacks = t.get_bool("WeaponUnpacks").unwrap_or(false);
    let fire = FireModel {
        min_range: q(t.get_f64("MinRadius").unwrap_or(0.0).max(0.0)),
        arty,
        missile: None,
        unpack_ticks: 0,
        unpacks,
        unpack_locks_motion: unpacks && t.get_bool("WeaponUnpackLocksMotion").unwrap_or(false),
        repack_wait: (t.get_f64("WeaponRepackTimeout").unwrap_or(0.0).max(0.0) * TICK_HZ as f64).round() as u32,
        stun_tiers,
        stun_disallow,
        stun_on_fire: weapon_stun_flagged(t, true),
        bomb,
        aa_flight: None,
        aa_turn_mrad: 0,
    };
    Some(WeaponType {
        label,
        damage: q(d),
        range: q(r),
        reset: cycle,
        splash_radius,
        muzzle_velocity,
        anti_air,
        anti_surface,
        turret_yaw_bone,
        turret_pitch_bone,
        turret_yaw_speed,
        firing_tolerance,
        beam: beam && !kamikaze,
        lead_target,
        emp,
        kamikaze,
        stun,
        forward_arc_mrad,
        turret_center_mrad,
        turret_range_mrad,
        slave_to_body,
        slave_arc_mrad,
        heading_center_mrad,
        heading_range_mrad,
        target_priorities,
        rof_milli: q(rof),
        naval_only: naval_only || sub_only || anti_navy,
        sub_only,
        torpedo,
        projectile_id: t.get_str("ProjectileId").unwrap_or("").to_string(),
        burst,
        energy_required,
        energy_drain_per_tick,
        energy_charge_first,
        fire,
        stun_gated_by: None,
        bp_slot: NO_BP_SLOT,
    })
}

/// Quantized unit type derived once from a blueprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitType {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub tier: u8,
    /// SEB-11: index into [`Catalog::type_index`] (BTreeMap order), assigned by
    /// [`Catalog::refresh_target_priority_tables`]; `u32::MAX` until assigned.
    pub type_idx: u32,
    /// SEB-11: the unit's acquisition priority list ([`Catalog::target_priority_lists`]
    /// index): its first auto weapon's `TargetPriorities`, `u32::MAX` when none. FA
    /// acquires per weapon; the sim acquires one target per unit, so the first list
    /// decides (AA and surface weapons of one unit share their layer's list).
    pub target_priority_list: u32,
    pub domain: NavDomain,
    pub strategic_icon: String,
    pub upgrades_to: Option<String>,
    pub max_hp: i64,
    pub speed_per_tick: i64,
    pub elevation: i64,
    /// Phase 59: acceleration, turn rates, banking & flight-model spec from blueprint.
    pub motion: MotionSpec,
    pub weapons: Vec<WeaponType>,
    /// Milli-mass / milli-energy.
    pub cost_mass: i64,
    pub cost_energy: i64,
    /// Work units: `BuildTime * TICK_HZ` (one builder adds `build_rate`/tick).
    pub build_work: i64,
    pub build_rate: i64,
    pub build_range: i64,
    /// Milli-units per tick.
    pub mass_per_tick: i64,
    pub energy_per_tick: i64,
    pub storage_mass: i64,
    pub storage_energy: i64,
    pub vision_radius: i64,
    pub radar_radius: i64,
    /// SEB-9: `Intel.SonarRadius` (detects naval units only).
    pub sonar_radius: i64,
    pub shield_max_hp: i64,
    pub shield_radius: i64,
    pub shield_energy_upkeep: i64,
    pub shield_regen_per_tick: i64,
    pub vet_thresholds: [u32; 5],
    pub missile_cost_mass: i64,
    pub missile_cost_energy: i64,
    pub missile_damage: i64,
    pub missile_splash: i64,
    pub missile_range: i64,
    /// Phase 33: stun carried by this silo's missiles (Cybran nukes).
    /// SEB-46: silo / unit missile stun `(ticks, radius, allow-tiers, disallow-tiers)`.
    pub missile_stun: Option<(u32, i64, u8, u8)>,
    pub intercept_radius: i64,
    /// Footprint half-size (milli) and render size (milli).
    pub radius: i64,
    pub size: [i64; 3],
    /// Phase 143: FA selection size (milli, X/Z): blueprint `SelectionSizeX/Z`, falling
    /// back to `SizeX/Z`. UI picking only; the sim never reads it.
    pub selection_size: [i64; 2],
    /// Phase 60: FA grid footprint (`Footprint.SizeX/SizeZ`, cells >= 1) controlling odd/even
    /// grid snapping (odd → cell centre `.5`, even → cell corner `.0`).
    pub footprint_cells: (u32, u32),
    /// Phase 60: structure skirt dimensions (`Physics.SkirtSizeX/SkirtSizeZ`, cells >= 1;
    /// falls back to `footprint_cells`), defining the rectangular placement/blocking/adjacency box.
    pub skirt_cells: (u32, u32),
    /// Phase 18: intel II, transport, enhancement and interception data.
    pub ext: UnitTypeExt,
}

pub(crate) fn default_strategic_icon(role: Role, tier: u8) -> &'static str {
    match role {
        Role::Commander => "icon_commander_generic",
        Role::Factory => match tier {
            3 => "icon_factory3_land",
            2 => "icon_factory2_land",
            _ => "icon_factory1_land",
        },
        Role::AirFactory => match tier {
            3 => "icon_factory3_air",
            2 => "icon_factory2_air",
            _ => "icon_factory1_air",
        },
        Role::NavalFactory => match tier {
            3 => "icon_factory3_naval",
            2 => "icon_factory2_naval",
            _ => "icon_factory1_naval",
        },
        Role::Extractor => match tier {
            3 => "icon_structure3_mass",
            2 => "icon_structure2_mass",
            _ => "icon_structure1_mass",
        },
        Role::Generator | Role::Hydro | Role::EnergyStorage => match tier {
            3 => "icon_structure3_energy",
            2 => "icon_structure2_energy",
            _ => "icon_structure1_energy",
        },
        Role::MassStorage => "icon_structure1_mass",
        Role::PointDefense => "icon_structure1_directfire",
        Role::Radar => "icon_structure1_intel",
        Role::Shield => "icon_structure2_shield",
        Role::AntiAir => "icon_structure1_antiair",
        Role::MissileSilo => "icon_structure2_missile",
        Role::MissileDefense => "icon_structure2_antimissile",
        Role::Engineer => "icon_land1_engineer",
        Role::Experimental => "icon_experimental_generic",
        Role::Mobile => "icon_land1_directfire",
        Role::Wall => "icon_structure_wall",
        Role::AirStaging => "icon_structure2_air",
        Role::EngStation => "icon_structure2_engineer",
        Role::Orbital => "icon_experimental_generic",
        Role::NetworkNode => "icon_structure1_intel",
    }
}

impl UnitType {
    pub fn max_range(&self) -> i64 {
        self.weapons.iter().map(|w| w.range).max().unwrap_or(0)
    }

    /// Phase 60: half-extents `(hx, hz)` in milli-units of this unit's rectangular box.
    pub fn box_half(&self) -> (i64, i64) {
        ((self.skirt_cells.0.max(1) as i64) * SCALE / 2, (self.skirt_cells.1.max(1) as i64) * SCALE / 2)
    }

    /// Phase 60: full width & depth `(w, d)` in milli-units of this unit's rectangular box.
    pub fn box_size(&self) -> (i64, i64) {
        ((self.skirt_cells.0.max(1) as i64) * SCALE, (self.skirt_cells.1.max(1) as i64) * SCALE)
    }

    /// Phase 60: snaps `(x, z)` (milli) to FA's build grid for this blueprint's footprint.
    pub fn snap_pos(&self, x: i64, z: i64) -> (i64, i64) {
        (snap_grid_axis(x, self.footprint_cells.0), snap_grid_axis(z, self.footprint_cells.1))
    }

    /// Phase 60: true for mass fabricators (classified under `Role::Generator` with mass output).
    pub fn is_fabricator(&self) -> bool {
        self.role == Role::Generator && self.mass_per_tick > 0
    }

    /// Phase 197: `(mass, energy)` base production per tick (milli) when this type takes
    /// part in economy ranks — every producing generator (incl. mass fabricators),
    /// hydrocarbon plant and mass extractor of any faction. Storage never ranks.
    pub fn eco_rank_rate(&self) -> Option<(i64, i64)> {
        if matches!(self.role, Role::Generator | Role::Hydro | Role::Extractor)
            && (self.mass_per_tick > 0 || self.energy_per_tick > 0)
        {
            Some((self.mass_per_tick.max(0), self.energy_per_tick.max(0)))
        } else {
            None
        }
    }

    #[allow(dead_code)]
    pub fn can_fire_aa(&self) -> bool {
        self.weapons.iter().any(|w| w.anti_air)
    }

    #[allow(dead_code)]
    pub fn can_fire_surface(&self) -> bool {
        self.weapons.iter().any(|w| w.anti_surface)
    }

    /// Build a type from a parsed blueprint.
    pub fn from_blueprint(id: &str, role: Role, root: &Value) -> Self {
        let s = blueprint::summarize(id, "", root);
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let per_tick = |v: f64| q(v) / TICK_HZ as i64;
        let econ = root.get("Economy");
        let econ_f = |k: &str| econ.and_then(|e| e.get_f64(k)).unwrap_or(0.0);
        let intel = root.get("Intel");
        let intel_f = |k: &str| intel.and_then(|e| e.get_f64(k)).unwrap_or(0.0);
        let phys = root.get("Physics");
        let display = root.get("Display");
        let defense = root.get("Defense");
        let shield = defense.and_then(|d| d.get("Shield"));

        let cats: Vec<String> = root.get("Categories").map(Value::string_list).unwrap_or_default();
        let has_cat = |c: &str| cats.iter().any(|x| x.eq_ignore_ascii_case(c));
        let tier = if role == Role::Experimental || has_cat("EXPERIMENTAL") {
            4
        } else if has_cat("TECH3") {
            3
        } else if has_cat("TECH2") {
            2
        } else {
            1
        };

        let motion = phys.and_then(|p| p.get_str("MotionType")).unwrap_or("");
        let mut domain = NavDomain::from_motion_type(motion);
        if has_cat("AIR") && !role.is_structure() {
            domain = NavDomain::Air;
        }
        let is_static_structure =
            has_cat("STRUCTURE") || motion == "RULEUMT_None" || (role.is_structure() && !has_cat("MOBILE"));
        let air_bp = root.get("Air");
        let is_winged_air = domain == NavDomain::Air
            && !is_static_structure
            && air_bp.and_then(|a| a.get_bool("Winged")).unwrap_or(false);
        let elevation = if domain == NavDomain::Air {
            q(phys.and_then(|p| p.get_f64("Elevation")).unwrap_or(16.0).clamp(4.0, 25.0))
        } else {
            0
        };

        let raw_weapons: Vec<&Value> = root.get("Weapon").map(|w| w.table_list()).unwrap_or_default();

        let mut missile_damage = 0i64;
        let mut missile_stun: Option<(u32, i64, u8, u8)> = None;
        let mut missile_splash = 0i64;
        let mut missile_range = 0i64;
        let mut intercept_radius = 0i64;

        let weapons: Vec<WeaponType> = raw_weapons
            .iter()
            .enumerate()
            .filter_map(|(slot, t)| {
                let label = t.get_str("Label").unwrap_or("").to_string();
                if EXCLUDED_WEAPONS.iter().any(|x| label.contains(x)) || weapon_enhancement_gated(t) {
                    return None;
                }
                let r = t.get_f64("MaxRadius")?;
                let nuke_dmg = t.get_f64("NukeInnerRingDamage").unwrap_or(0.0);
                let is_nuke = label.contains("Nuke") || t.get("NukeInnerRingDamage").is_some();
                let is_tac_missile = role == Role::MissileSilo && (label.contains("Missile") || has_cat("SILO"));

                if is_nuke || is_tac_missile {
                    missile_stun = missile_stun.or(weapon_stun_parts(t, false));
                    let md =
                        t.get_f64("Damage").unwrap_or(0.0).max(nuke_dmg).max(if is_nuke { 70_000.0 } else { 6_000.0 });
                    let mr = t
                        .get_f64("NukeInnerRingRadius")
                        .or_else(|| t.get_f64("DamageRadius"))
                        .unwrap_or(if is_nuke { 25.0 } else { 4.0 });
                    missile_damage = q(md);
                    missile_splash = q(mr.max(2.0));
                    missile_range = q(r.min(2_000.0));
                    return None;
                }
                let countermeasure =
                    label.contains("AntiNuke") || t.get_str("RangeCategory") == Some("UWRC_Countermeasure");
                if role == Role::MissileDefense && (countermeasure || r >= 25.0) {
                    intercept_radius = intercept_radius.max(q(r));
                    // Phase 18: countermeasure turrets only intercept missiles (no AA fire).
                    if countermeasure {
                        return None;
                    }
                } else if countermeasure {
                    // SEB-9: ship tactical-missile defenses (cruisers) intercept like a
                    // ground battery; previously only `MissileDefense` roles engaged.
                    intercept_radius = intercept_radius.max(q(r));
                    return None;
                }
                if label.contains("TacMissile") || label.contains("TacNuke") {
                    return None;
                }
                // `ManualFire` weapons only fire on an explicit player order (FA silo-style
                // launchers: ACU/SCU tactical missiles); silos/nukes were handled above, and
                // the sim has no manual-fire order for any other weapon, so they never auto-fire.
                if t.get_bool("ManualFire").unwrap_or(false) {
                    return None;
                }
                // Phase 97: `Defense` weapons (anti-torpedo / anti-missile flak) and death
                // weapons only shoot projectiles or fire on death — never at units.
                if matches!(t.get_str("WeaponCategory"), Some("Defense" | "Death"))
                    || t.get_str("RangeCategory") == Some("UWRC_Countermeasure")
                {
                    return None;
                }

                let mut wt = weapon_type_from(t, label, r, role, tier, is_winged_air)?;
                wt.bp_slot = u8::try_from(slot).unwrap_or(NO_BP_SLOT);
                // SEB-46: script-gated stun buffs (unit label → unlocking enhancement).
                if let Some(g) = abilities::FA_STUN_GATED.iter().find(|(u, l, _)| *u == id && *l == wt.label) {
                    wt.stun_gated_by = Some(g.2.to_string());
                }
                Some(wt)
            })
            .collect();

        if role == Role::MissileSilo && missile_damage == 0 {
            if tier >= 3 {
                missile_damage = 70_000 * SCALE;
                missile_splash = 24 * SCALE;
                missile_range = 1_024 * SCALE;
            } else {
                missile_damage = 6_000 * SCALE;
                missile_splash = 4 * SCALE;
                missile_range = 256 * SCALE;
            }
        }
        if role == Role::MissileDefense && intercept_radius == 0 {
            intercept_radius = if tier >= 3 { 90 * SCALE } else { 30 * SCALE };
        }
        // SEB-9: Cybran missile deflectors (`Defense.AntiMissile`, tac only) engage
        // like a short-range TMD. FA *redirects* the missile; the redirect destination
        // is engine-side, so the sim destroys it instead.
        if let Some(am) = defense.and_then(|d| d.get("AntiMissile")) {
            intercept_radius = intercept_radius.max(q(am.get_f64("Radius").unwrap_or(0.0).max(0.0)));
        }

        let size_x = root.get_f64("SizeX").unwrap_or(1.0).max(0.2);
        let size_y = root.get_f64("SizeY").unwrap_or(1.0).max(0.2);
        let size_z = root.get_f64("SizeZ").unwrap_or(1.0).max(0.2);
        let footprint = root.get("Footprint");
        let fp_opt = |k: &str| footprint.and_then(|f| f.get_f64(k)).filter(|&v| v >= 0.5);
        let sk_opt = |k: &str| phys.and_then(|p| p.get_f64(k)).filter(|&v| v >= 0.5);
        let sk_off = |k: &str| phys.and_then(|p| p.get_f64(k));
        let axis_cells = |fp_k: &str, sk_k: &str, off_k: &str, fallback: f64| -> (u32, u32) {
            let sk = if role.is_structure() { sk_opt(sk_k) } else { None };
            let fp_cells = if let Some(v) = fp_opt(fp_k) {
                v.round().max(1.0) as u32
            } else if let Some(sv) = sk {
                // FA blueprints often omit Footprint.SizeX/Z when SkirtSize & SkirtOffset are
                // symmetric around an implicit footprint (e.g. Mex/Pgen/Storage: 2 + 2*(-0.5) = 1,
                // SMD: 3 + 2*(-0.5) = 2, Nuke/Staging: 6 + 2*(-1.5) = 3).
                if let Some(ov) = sk_off(off_k) {
                    let implied = sv + 2.0 * ov;
                    if implied >= 0.5 && implied <= sv + 0.01 {
                        implied.round().max(1.0) as u32
                    } else {
                        fallback.round().max(1.0) as u32
                    }
                } else {
                    sv.round().max(1.0) as u32
                }
            } else {
                fallback.round().max(1.0) as u32
            };
            let skirt_cells = sk.map(|v| v.round().max(1.0) as u32).unwrap_or(fp_cells).max(1);
            (fp_cells.max(1), skirt_cells)
        };
        let (fp_x, sk_x) = axis_cells("SizeX", "SkirtSizeX", "SkirtOffsetX", size_x);
        let (fp_z, sk_z) = axis_cells("SizeZ", "SkirtSizeZ", "SkirtOffsetZ", size_z);
        let footprint_cells = (fp_x, fp_z);
        let skirt_cells = (sk_x, sk_z);
        let half = if role.is_structure() { (sk_x.max(sk_z) as f64) * 0.5 } else { size_x.max(size_z) * 0.5 };
        let name = s
            .description
            .as_deref()
            .map(|d| match d.find('>') {
                Some(i) if d.starts_with("<LOC") => d[i + 1..].to_string(),
                _ => d.to_string(),
            })
            .unwrap_or_else(|| id.to_string());
        // Phase 141: FA blueprints carry `StrategicIconName` at the top level (render-only
        // data; reading it from `Display` alone left nearly every FA unit on the role fallback).
        let strategic_icon = root
            .get_str("StrategicIconName")
            .or_else(|| display.and_then(|d| d.get_str("StrategicIconName")))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_strategic_icon(role, tier))
            .to_string();
        let upgrades_to = root.get("General").and_then(|g| g.get_str("UpgradesTo")).map(|s| s.to_ascii_uppercase());

        let shield_max_hp = shield.and_then(|s| s.get_f64("ShieldMaxHealth")).map(q).unwrap_or(0);
        let shield_radius = if shield_max_hp > 0 {
            let dia = shield.and_then(|s| s.get_f64("ShieldSize")).unwrap_or(6.0);
            q((dia * 0.5).max(3.0))
        } else {
            0
        };
        let shield_energy_upkeep =
            if shield_max_hp > 0 { per_tick(econ_f("MaintenanceConsumptionPerSecondEnergy").max(50.0)) } else { 0 };
        let shield_regen_per_tick = if shield_max_hp > 0 {
            per_tick(shield.and_then(|s| s.get_f64("ShieldRegenRate")).unwrap_or(40.0)).max(1)
        } else {
            0
        };

        let vet = root.get("Veteran");
        let v_lvl = |k: &str, dflt: u32| -> u32 {
            vet.and_then(|v| v.get_f64(k)).map(|x| x.round().max(1.0) as u32).unwrap_or(dflt)
        };
        let vet_thresholds =
            [v_lvl("Level1", 5), v_lvl("Level2", 10), v_lvl("Level3", 25), v_lvl("Level4", 50), v_lvl("Level5", 100)];

        let default_build_range = match role {
            Role::Commander => 10.0,
            Role::Engineer => 6.0,
            // Phase 31: stations work within their guard radius.
            Role::EngStation => root.get("AI").and_then(|a| a.get_f64("GuardScanRadius")).unwrap_or(15.0),
            _ => 0.0,
        };
        let vision_default = match role {
            Role::Commander => 26.0,
            Role::PointDefense => 24.0,
            Role::Radar => 20.0,
            _ => 18.0,
        };
        let missile_cost_mass =
            if role == Role::MissileSilo { if tier >= 3 { 12_000 * SCALE } else { 250 * SCALE } } else { 0 };
        let missile_cost_energy =
            if role == Role::MissileSilo { if tier >= 3 { 1_350_000 * SCALE } else { 5_000 * SCALE } } else { 0 };
        let vision_radius = q(intel_f("VisionRadius").max(vision_default));
        let ext = UnitTypeExt::from_blueprint(id, role, tier, domain, root, &cats, &raw_weapons, vision_radius);
        // Phase 59: all non-structure aircraft fly at `Air.MaxAirspeed` (`Physics.MaxSpeed`
        // is a ground placeholder for aircraft); mobile non-structures (including mobile
        // sonars) read `Physics.MaxSpeed`.
        let speed_per_tick = if is_static_structure {
            0
        } else if domain == NavDomain::Air {
            air_bp.and_then(|a| a.get_f64("MaxAirspeed")).or(s.max_speed).map(per_tick).unwrap_or(0).max(0)
        } else {
            phys.and_then(|p| p.get_f64("MaxSpeed")).map(per_tick).unwrap_or(0).max(0)
        };
        // Phase 259 (rules 44): a bomb string reaches as far as it is thrown.
        let mut weapons = weapons;
        for w in weapons.iter_mut() {
            if let Some(b) = w.fire.bomb {
                w.range = w.range.max(bomb_reach(speed_per_tick, elevation, &w.burst, b.threshold));
            }
        }
        let motion_spec = MotionSpec::from_blueprint(
            role,
            domain,
            motion,
            is_static_structure,
            speed_per_tick,
            root,
            &cats,
            &weapons,
            ext.transport.is_some(),
        );

        Self {
            id: id.to_string(),
            name,
            role,
            tier,
            type_idx: u32::MAX,
            target_priority_list: u32::MAX,
            domain,
            strategic_icon,
            upgrades_to,
            max_hp: s.health.map(q).unwrap_or(SCALE).max(1),
            speed_per_tick,
            elevation,
            motion: motion_spec,
            weapons,
            cost_mass: s.build_cost_mass.map(q).unwrap_or(1).max(1),
            cost_energy: s.build_cost_energy.map(q).unwrap_or(1).max(1),
            build_work: (s.build_time.unwrap_or(1.0).max(1.0) * TICK_HZ as f64).round() as i64,
            build_rate: econ_f("BuildRate").round().max(0.0) as i64,
            build_range: q(econ_f("MaxBuildDistance").max(default_build_range)),
            mass_per_tick: per_tick(econ_f("ProductionPerSecondMass")),
            energy_per_tick: per_tick(econ_f("ProductionPerSecondEnergy")),
            storage_mass: q(econ_f("StorageMass")),
            storage_energy: q(econ_f("StorageEnergy")),
            vision_radius,
            radar_radius: q(intel_f("RadarRadius").max(0.0)),
            sonar_radius: q(intel_f("SonarRadius").max(0.0)),
            shield_max_hp,
            shield_radius,
            shield_energy_upkeep,
            shield_regen_per_tick,
            vet_thresholds,
            missile_cost_mass,
            missile_cost_energy,
            missile_damage,
            missile_splash,
            missile_range,
            missile_stun,
            intercept_radius,
            radius: q(half).max(SCALE / 4),
            size: [q(size_x), q(size_y), q(size_z)],
            selection_size: [
                q(root.get_f64("SelectionSizeX").filter(|v| *v >= 0.05).unwrap_or(size_x)),
                q(root.get_f64("SelectionSizeZ").filter(|v| *v >= 0.05).unwrap_or(size_z)),
            ],
            footprint_cells,
            skirt_cells,
            ext,
        }
    }
}

impl UnitTypeExt {
    /// Phase 18 blueprint extraction: `Intel`, `Transport`, `Enhancements` and missile
    /// countermeasure data. Pure; mesh-derived transport capacity is filled in by
    /// [`Catalog::load`].
    #[allow(clippy::too_many_arguments)]
    pub fn from_blueprint(
        id: &str,
        role: Role,
        tier: u8,
        domain: NavDomain,
        root: &Value,
        cats: &[String],
        raw_weapons: &[&Value],
        vision_radius: i64,
    ) -> Self {
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let per_tick = |v: f64| q(v) / TICK_HZ as i64;
        let has_cat = |c: &str| cats.iter().any(|x| x.eq_ignore_ascii_case(c));
        let intel = root.get("Intel");
        let i_f = |k: &str| intel.and_then(|t| t.get_f64(k)).unwrap_or(0.0);
        let i_b = |k: &str| intel.and_then(|t| t.get_bool(k)).unwrap_or(false);
        let jam = intel.and_then(|t| t.get("JamRadius"));
        let jam_f = |k: &str| jam.and_then(|t| t.get_f64(k)).unwrap_or(0.0);
        let has_enh = root.get("Enhancements").is_some();
        let radar_stealth = i_b("RadarStealth");
        let cloak = i_b("Cloak");
        let mut out = UnitTypeExt {
            intel: IntelSpec {
                radar_stealth,
                cloak,
                stealth_field_radius: q(i_f("RadarStealthFieldRadius").max(0.0)),
                cloak_field_radius: q(i_f("CloakFieldRadius").max(0.0)),
                omni_radius: q(i_f("OmniRadius").max(0.0)),
                jammer_blips: i_f("JammerBlips").round().clamp(0.0, 32.0) as u32,
                jam_radius: (q(jam_f("Min").max(0.0)), q(jam_f("Max").max(jam_f("Min")).max(0.0))),
                stealth_wait_ticks: if radar_stealth || cloak {
                    (i_f("StealthWaitTime").max(0.0) * TICK_HZ as f64).round() as u32
                } else {
                    0
                },
                gated: role == Role::Commander || has_enh,
                reactivate_ticks: (intel.and_then(|t| t.get_f64("ReactivateTime")).unwrap_or(10.0).max(0.0)
                    * TICK_HZ as f64)
                    .round() as u32,
            },
            ..UnitTypeExt::default()
        };

        if role.is_structure() {
            let caps = root.get("Physics").and_then(|p| p.get("BuildOnLayerCaps"));
            let layer = |k: &str| caps.and_then(|c| c.get_bool(k)).unwrap_or(false);
            out.water_only = layer("LAYER_Water") && !layer("LAYER_Land");
        }
        // SEB-56 (Phase 100 leftover): FA script-bit-4 production toggle cap.
        out.production_toggle = root
            .get("General")
            .and_then(|g| g.get("ToggleCaps"))
            .and_then(|t| t.get_bool("RULEUTC_ProductionToggle"))
            .unwrap_or(false);
        // SEB-7 (Phase 31 leftover): FA capture cap.
        out.can_capture = root
            .get("General")
            .and_then(|g| g.get("CommandCaps"))
            .and_then(|c| c.get_bool("RULEUCC_Capture"))
            .unwrap_or(false);
        // SEB-8 (Phase 32 leftover): FA staging exclusion.
        out.no_air_staging = has_cat("CANNOTUSEAIRSTAGING");

        let transport = root.get("Transport");
        let t_f = |k: &str| transport.and_then(|t| t.get_f64(k));
        let t_class = t_f("TransportClass").unwrap_or(1.0).round() as i64;
        if domain == NavDomain::Air && has_cat("TRANSPORTATION") && t_class >= 10 {
            let (small, medium, large) = if tier >= 2 { (12, 6, 3) } else { (6, 2, 1) };
            out.transport = Some(TransportSpec {
                small,
                medium,
                large,
                class2_size: t_f("Class2AttachSize").unwrap_or(2.0).clamp(1.0, 8.0) as u8,
                class3_size: t_f("Class3AttachSize").unwrap_or(4.0).clamp(1.0, 16.0) as u8,
                carries_commander: has_cat("CANTRANSPORTCOMMANDER"),
            });
        } else if has_cat("TRANSPORTATION") && t_f("CargoSlots").is_some_and(|s| s >= 1.0) {
            // Phase 125: land carriers (Crawler T2 carrying folded tripods, Big Hauler).
            let slots = t_f("CargoSlots").unwrap_or(4.0).clamp(1.0, 16.0).round() as u8;
            out.transport = Some(TransportSpec {
                small: slots,
                medium: 0,
                large: 0,
                class2_size: 2,
                class3_size: 4,
                carries_commander: false,
            });
        }
        if domain == NavDomain::Air && !role.is_structure() {
            let fuel = root.get("Physics").and_then(|p| p.get_f64("FuelUseTime")).unwrap_or(0.0);
            if fuel > 0.0 {
                out.fuel_ticks = (fuel * TICK_HZ as f64).round().clamp(1.0, u32::MAX as f64 / 2.0) as u32;
                out.fuel_recharge_milli =
                    (root.get("Physics").and_then(|p| p.get_f64("FuelRechargeRate")).unwrap_or(5.0).max(0.1) * 1000.0)
                        .round() as i64;
            }
        }
        for w in raw_weapons {
            let label = w.get_str("Label").unwrap_or("");
            // Phase 197: FA runs `DeathImpact` only from `AirUnit.OnImpact` (a falling
            // aircraft hitting the ground); `DoDeathWeapon` fires only the first
            // `DeathWeapon`-labelled weapon. The two stay separate here.
            if label == "DeathImpact" {
                let d = w.get_f64("Damage").unwrap_or(0.0);
                let r = w.get_f64("DamageRadius").unwrap_or(0.0);
                if d > 0.0 && r > 0.0 && q(d) > out.crash_damage {
                    out.crash_damage = q(d);
                    out.crash_radius = q(r);
                    out.crash_kind = DamageKind::from_fa(w.get_str("DamageType").unwrap_or("Normal"));
                }
            } else if label == "DeathWeapon"
                || w.get_str("WeaponCategory") == Some("Death")
                || w.get_bool("FireOnDeath").unwrap_or(false)
            {
                let d = w.get_f64("Damage").unwrap_or(0.0).max(w.get_f64("NukeInnerRingDamage").unwrap_or(0.0));
                let r = w.get_f64("DamageRadius").unwrap_or(0.0).max(w.get_f64("NukeInnerRingRadius").unwrap_or(0.0));
                if d > 0.0 && r > 0.0 && q(d) > out.death_damage {
                    out.death_damage = q(d);
                    out.death_radius = q(r);
                    // Phase 152: the outer ring and the damage type come with it.
                    let od = w.get_f64("NukeOuterRingDamage").unwrap_or(0.0).max(0.0);
                    let or = w.get_f64("NukeOuterRingRadius").unwrap_or(0.0).max(0.0);
                    out.death_outer = if od > 0.0 && or > 0.0 { (q(od), q(or)) } else { (0, 0) };
                    out.death_kind = DamageKind::from_fa(w.get_str("DamageType").unwrap_or("Normal"));
                }
            } else if let (Some(od), Some(or)) = (w.get_f64("NukeOuterRingDamage"), w.get_f64("NukeOuterRingRadius"))
                && od > 0.0
                && or > 0.0
            {
                // Phase 152: strategic missiles carry the outer ring too (UEB2305 `NukeMissiles`:
                // 500 to radius 40 on top of 70000 to radius 30).
                out.missile_outer = (q(od), q(or));
            }
        }
        out.overcharge = raw_weapons
            .iter()
            .find(|w| w.get_str("Label") == Some("OverCharge") && !weapon_enhancement_gated(w))
            .map(|w| OverchargeSpec::from_weapon(w));
        out.armor = ArmorClass::from_fa(root.get("Defense").and_then(|d| d.get_str("ArmorType")).unwrap_or("Normal"));
        if let Some(st) = root.get("Buffs").and_then(|b| b.get("Stun"))
            && st.get_str("BuffType") == Some("STUN")
        {
            let add = st.get("Add");
            let flag = |k: &str| add.and_then(|a| a.get_bool(k)).unwrap_or(false);
            let ticks = (st.get_f64("Duration").unwrap_or(0.0).max(0.0) * TICK_HZ as f64).round() as u32;
            let radius = q(st.get_f64("Radius").unwrap_or(0.0).max(0.0));
            if ticks > 0 {
                out.stun = Some((ticks, radius, flag("OnImpact"), flag("OnDeath")));
            }
        }
        out.untargetable = has_cat("UNTARGETABLE");
        if role.is_structure() {
            out.hatch = root.get("Economy").and_then(|e| e.get_str("BuildUnit")).map(|id| id.to_ascii_uppercase());
        }
        if role == Role::EngStation {
            out.pods = root
                .get("Economy")
                .and_then(|e| e.get("EngineeringPods"))
                .map(|p| p.table_list())
                .unwrap_or_default()
                .iter()
                .filter_map(|p| p.get_str("PodUnitID"))
                .map(|id| id.to_ascii_uppercase())
                .collect();
        }
        if role == Role::AirStaging || has_cat("AIRSTAGINGPLATFORM") {
            let ai = root.get("AI");
            let ai_f = |k: &str, d: f64| ai.and_then(|a| a.get_f64(k)).unwrap_or(d);
            // SEB-8 (Phase 32 leftover): deck (`DockingSlots`) + hangar
            // (`Transport.StorageSlots`) capacity in one pool. Carriers have
            // hangar only (50-150), staging decks only (4). FA's engine-side
            // deck/hangar distinction is not in the data, hence one pool.
            let deck = t_f("DockingSlots").unwrap_or(0.0).max(0.0);
            let hangar = t_f("StorageSlots").unwrap_or(0.0).max(0.0);
            let slots = if deck + hangar > 0.0 { (deck + hangar).min(255.0) as u8 } else { 4 };
            out.staging = Some(StagingSpec {
                slots,
                refuel_multiplier: ai_f("RefuelingMultiplier", 50.0).clamp(1.0, 1000.0).round() as i64,
                repair_permille: (t_f("RepairRate").unwrap_or(0.1).clamp(0.0, 1.0) * 1000.0).round() as i64,
                repair_energy: (ai_f("RepairConsumeEnergy", 5.0).max(0.0) * SCALE as f64).round() as i64,
                repair_mass: (ai_f("RepairConsumeMass", 0.5).max(0.0) * SCALE as f64).round() as i64,
                scan_radius: (ai_f("StagingPlatformScanRadius", 300.0).clamp(10.0, 2_000.0) * SCALE as f64).round()
                    as i64,
            });
        }
        if matches!(domain, NavDomain::Land | NavDomain::Amphibious)
            && (!role.is_structure() || has_cat("DEPLOYABLE"))
            && role != Role::Experimental
            && !has_cat("EXPERIMENTAL")
            && !has_cat("CANNOTBETRANSPORTED")
            && (1..=3).contains(&t_class)
        {
            out.transport_class = t_class as u8;
        }

        // SEB-9: countermeasure scan on every role (ships carry torpedo and tactical
        // defenses); only the no-weapon fallback stays `MissileDefense`-only.
        for w in raw_weapons {
            let only = w.get_str("TargetRestrictOnlyAllow").unwrap_or("").to_ascii_uppercase();
            let label = w.get_str("Label").unwrap_or("");
            let counter = w.get_str("RangeCategory") == Some("UWRC_Countermeasure") || label.contains("AntiNuke");
            if !counter {
                continue;
            }
            let rof = w.get_f64("RateOfFire").unwrap_or(0.5).max(0.01);
            let reset = combat::cooldown_reset_ticks(TICK_HZ, q(rof));
            out.intercept_reset = out.intercept_reset.max(reset.min(600));
            if only.contains("TORPEDO") {
                out.intercept_torpedo = true;
                out.intercept_torp_radius =
                    out.intercept_torp_radius.max(q(w.get_f64("MaxRadius").unwrap_or(0.0).max(0.0)));
                out.intercept_torp_min = out.intercept_torp_min.max(q(w.get_f64("MinRadius").unwrap_or(0.0).max(0.0)));
                continue;
            }
            let strategic = only.contains("STRATEGIC") || label.contains("AntiNuke");
            if strategic {
                out.intercept_strategic = true;
                out.ammo_cap =
                    out.ammo_cap.max(w.get_f64("MaxProjectileStorage").unwrap_or(5.0).clamp(1.0, 20.0) as u32);
            } else {
                out.intercept_tactical = true;
            }
        }
        if role == Role::MissileDefense {
            if !out.intercept_strategic && !out.intercept_tactical {
                if tier >= 3 {
                    out.intercept_strategic = true;
                    out.ammo_cap = 5;
                } else {
                    out.intercept_tactical = true;
                }
            }
            if out.intercept_reset == 0 {
                out.intercept_reset = 20;
            }
        } else if out.intercept_reset == 0
            && (out.intercept_tactical || out.intercept_strategic || out.intercept_torpedo)
        {
            out.intercept_reset = 20;
        }
        // SEB-9: missile-deflector rate (`Defense.AntiMissile.RedirectRateOfFire`).
        if let Some(am) = root.get("Defense").and_then(|d| d.get("AntiMissile")) {
            out.intercept_tactical = true;
            let rof = am.get_f64("RedirectRateOfFire").unwrap_or(1.0).max(0.01);
            out.intercept_reset = out.intercept_reset.max(combat::cooldown_reset_ticks(TICK_HZ, q(rof)).min(600));
        }

        // Phase 124: faction layers and mutation; content-package art.
        out.layer = LayerSpec::from_blueprint(root);
        // Phase 125: salvage economy, deployable, hardpoint and scrapyard specs.
        let is_winged = domain == NavDomain::Air && root.get("Air").and_then(|a| a.get_bool("Winged")).unwrap_or(false);
        out.salv = SalvageSpec::from_blueprint(root, role, tier, is_winged);
        out.content_art = root.get("Display").and_then(|d| d.get_str("ContentUnit")).map(str::to_string);
        out.idle_life = root
            .get("Display")
            .filter(|d| d.get("IdleLife").is_some())
            .and_then(|_| crate::structure_idle::from_blueprint(root))
            .map(std::sync::Arc::new);
        out.help = root.get_str("Help").map(str::to_string);
        out.adjacency = root.get_str("Adjacency").filter(|s| !s.is_empty()).map(str::to_string);
        let econ = root.get("Economy");
        out.has_buildable_category =
            econ.and_then(|e| e.get("BuildableCategory")).is_some_and(|b| !b.string_list().is_empty());
        let has_bp_shield =
            root.get("Defense").and_then(|d| d.get("Shield")).and_then(|s| s.get_f64("ShieldMaxHealth")).unwrap_or(0.0)
                > 0.0;
        if role.is_structure() {
            if !has_bp_shield {
                out.maint_energy_per_tick = per_tick(
                    econ.and_then(|e| e.get_f64("MaintenanceConsumptionPerSecondEnergy")).unwrap_or(0.0).max(0.0),
                );
            }
            out.maint_mass_per_tick =
                per_tick(econ.and_then(|e| e.get_f64("MaintenanceConsumptionPerSecondMass")).unwrap_or(0.0).max(0.0));
        }
        // SEB-9 (Phase 33 leftover): FA `RemoteViewing.lua` scrying. The Eye's
        // `TargetLocation` button is active; the Seraphim ACU's ships `Active = false`
        // (its script enabler is commented out in FA) so it parses to nothing.
        let scry_active =
            root.get("Abilities").and_then(|a| a.get("TargetLocation")).and_then(|t| t.get_bool("Active"));
        if scry_active.unwrap_or(true) {
            let radius = q(i_f("RemoteViewingRadius").max(0.0));
            if radius > 0 {
                out.remote_viewing = Some(RemoteViewingSpec {
                    radius,
                    initial_drain: q(econ
                        .and_then(|e| e.get_f64("InitialRemoteViewingEnergyDrain"))
                        .unwrap_or(0.0)
                        .max(0.0)),
                });
            }
        }

        // Phase 89: data-driven abilities.
        out.categories = cats.iter().map(|c| c.to_ascii_uppercase()).collect();
        let defense = root.get("Defense");
        out.regen_per_sec = q(defense.and_then(|d| d.get_f64("RegenRate")).unwrap_or(0.0).max(0.0));
        if let Some(sh) = defense.and_then(|d| d.get("Shield")) {
            out.shield_timing = ShieldTiming::from_value(sh);
        }
        out.teleport = TeleportSpec::from_economy(root.get("Economy"));
        out.teleport_cap = root
            .get("General")
            .and_then(|g| g.get("CommandCaps"))
            .and_then(|c| c.get_bool("RULEUCC_Teleport"))
            .unwrap_or(false);
        out.auras = AuraSpec::list_from(id, root);

        let enh_names: Vec<&str> = root
            .get("Enhancements")
            .map(|e| e.keyed_tables().into_iter().map(|(n, _)| n).filter(|n| *n != "Slots").collect())
            .unwrap_or_default();
        let is_winged_air =
            domain == NavDomain::Air && root.get("Air").and_then(|a| a.get_bool("Winged")).unwrap_or(false);
        for (slot, w) in raw_weapons.iter().enumerate() {
            let label = w.get_str("Label").unwrap_or("");
            let manual = w.get_bool("ManualFire").unwrap_or(false);
            let Some(enh) = w
                .get_str("EnabledByEnhancement")
                .filter(|e| !e.is_empty())
                .map(str::to_string)
                .or_else(|| (manual && enh_names.contains(&label)).then(|| label.to_string()))
            else {
                continue;
            };
            let counted = w.get_bool("CountedProjectile").unwrap_or(false)
                || w.get("MaxProjectileStorage").is_some()
                || w.get_str("WeaponCategory") == Some("Missile");
            if manual {
                // Manual-fire launchers (UEF TML / Billy, Seraphim Laanse) fire on explicit
                // `LaunchMissile` orders; other manual weapons have no order and stay off.
                if counted && let Some(m) = MissileSpec::from_weapon(label, w, None) {
                    if w.get("ProjectileEconomy").is_none()
                        && let Some(p) = w.get_str("ProjectileId")
                    {
                        out.missile_projectiles.push((label.to_string(), p.to_string()));
                    }
                    out.enh_missiles.push((enh, m));
                }
                continue;
            }
            let Some(r) = w.get_f64("MaxRadius") else {
                continue;
            };
            if let Some(mut wt) = weapon_type_from(w, label.to_string(), r, role, tier, is_winged_air) {
                let layers = w
                    .get("FireTargetLayerCapsTable")
                    .map(|tbl| {
                        ["Land", "Air", "Water", "Seabed"]
                            .iter()
                            .filter_map(|k| tbl.get_str(k))
                            .collect::<Vec<_>>()
                            .join("|")
                    })
                    .unwrap_or_default();
                // SEB-9: keep the `Anti Navy` category (e.g. the Cybran ACU torpedo):
                // enhancement blocks often carry no layer table.
                wt.naval_only = (!layers.is_empty() && !layers.contains("Land") && !layers.contains("Air"))
                    || w.get_str("WeaponCategory") == Some("Anti Navy");
                wt.bp_slot = u8::try_from(slot).unwrap_or(NO_BP_SLOT);
                out.enh_weapons.push((enh, wt));
            }
        }

        if let Some(enh) = root.get("Enhancements") {
            let primary = raw_weapons.first().and_then(|w| {
                Some((
                    w.get_str("Label")?.to_string(),
                    w.get_f64("MaxRadius").unwrap_or(0.0),
                    w.get_f64("RateOfFire").unwrap_or(1.0),
                ))
            });
            let radii = raw_weapons
                .iter()
                .filter_map(|w| Some((w.get_str("Label")?.to_string(), w.get_f64("MaxRadius")?)))
                .collect();
            let ctx = abilities::EnhCtx {
                unit_id: id,
                build_rate: root.get("Economy").and_then(|e| e.get_f64("BuildRate")).unwrap_or(0.0),
                vision: vision_radius,
                omni: out.intel.omni_radius,
                regen: out.regen_per_sec,
                primary,
                radii,
            };
            for (name, e) in enh.keyed_tables() {
                if name == "Slots" {
                    continue;
                }
                let f = |k: &str| e.get_f64(k).unwrap_or(0.0);
                let cat_adds = e.get_str("BuildableCategoryAdds").unwrap_or("").to_ascii_uppercase();
                // FA's Cybran scripts switch personal stealth / cloak on by enhancement name;
                // mods use the Intel-style `RadarStealth` / `Cloak` keys.
                let cloak = e.get_bool("Cloak").unwrap_or(false) || name.contains("Cloak");
                let radar_stealth = e.get_bool("RadarStealth").unwrap_or(false) || name.contains("Stealth") || cloak;
                let (mut fa_mods, mut auras) = abilities::fa_enhancement_buffs(name, e, &ctx);
                auras.extend(AuraSpec::list_from(&format!("{id}.{name}"), e));
                let mut buffs = abilities::parse_buff_refs(&format!("{id}.{name}"), e.get("Buffs"));
                if !fa_mods.is_empty() {
                    fa_mods.sort_by_key(|m| m.affect);
                    buffs.insert(
                        0,
                        BuffRef::Inline(Arc::new(BuffDef {
                            name: format!("{id}.{name}"),
                            buff_type: format!("{id}.{name}"),
                            stacks: BuffStacks::Replace,
                            duration_ticks: 0,
                            mods: fa_mods,
                        })),
                    );
                }
                let shield = ShieldSpec::from_enhancement(e);
                let jammer_radius = q(f("NewJammerRadius").max(0.0));
                let stealth_field_radius = q(f("RadarStealthFieldRadius").max(0.0));
                let cloak_field_radius = q(f("CloakFieldRadius").max(0.0));
                let maintained = radar_stealth
                    || cloak
                    || jammer_radius > 0
                    || stealth_field_radius > 0
                    || cloak_field_radius > 0
                    || e.get_bool("MaintenanceActive").unwrap_or(false);
                let teleport = name == "Teleporter"
                    || e.get("CommandCaps").and_then(|c| c.get_bool("RULEUCC_Teleport")).unwrap_or(false);
                out.enhancements.push(EnhancementSpec {
                    name: name.to_string(),
                    display: strip_loc(e.get_str("Name").unwrap_or(name)),
                    slot: e.get_str("Slot").unwrap_or("Back").to_string(),
                    prerequisite: e.get_str("Prerequisite").filter(|p| !p.is_empty()).map(str::to_string),
                    removes: e.get("RemoveEnhancements").map(Value::string_list).unwrap_or_default(),
                    cost_mass: q(f("BuildCostMass")).max(1),
                    cost_energy: q(f("BuildCostEnergy")).max(1),
                    build_work: (f("BuildTime").max(0.1) * TICK_HZ as f64).round().max(1.0) as i64,
                    engineering_tier: if cat_adds.contains("TIER3") {
                        3
                    } else if cat_adds.contains("TIER2") {
                        2
                    } else {
                        0
                    },
                    buffs,
                    upkeep_per_tick: if shield.is_none() && maintained {
                        per_tick(f("MaintenanceConsumptionPerSecondEnergy").max(0.0))
                    } else {
                        0
                    },
                    shield,
                    radar_stealth,
                    cloak,
                    jammer_radius,
                    stealth_field_radius,
                    cloak_field_radius,
                    teleport,
                    auras,
                    layer: EnhLayers::from_enhancement(e),
                    salv: EnhSalvage::from_enhancement(e),
                });
            }
        }
        out
    }

    pub fn enhancement(&self, name: &str) -> Option<&EnhancementSpec> {
        self.enhancements.iter().find(|e| e.name == name)
    }
}

/// Counts `(small, medium, large)` transport attach points from `.scm` bone names
/// (`Attachpoint*`, `*Attachpoint_Med*`, `*Attachpoint_Lrg*`).
pub fn transport_attach_counts<'a>(bones: impl IntoIterator<Item = &'a str>) -> (u8, u8, u8) {
    let (mut s, mut m, mut l) = (0u32, 0u32, 0u32);
    for b in bones {
        let lb = b.to_ascii_lowercase();
        if !lb.contains("attachpoint") {
            continue;
        }
        if lb.contains("lrg") {
            l += 1;
        } else if lb.contains("med") {
            m += 1;
        } else {
            s += 1;
        }
    }
    (s.min(64) as u8, m.min(64) as u8, l.min(64) as u8)
}

/// One playable faction with full T1–T4 combined-arms unit and structure rosters.
/// Phase 122: built from a [`crate::faction::FactionDef`] (`def`); the slot fields are the
/// definition's roster, kept flat because the sim and the AI read them every tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Faction {
    pub key: String,
    pub commander: String,
    pub factory: String,
    pub extractor: String,
    pub generator: String,
    pub point_defense: String,
    pub radar: String,
    pub engineer: String,
    pub land_units: Vec<String>,
    // Phase 12 extended rosters
    pub air_factory: String,
    pub naval_factory: String,
    pub hydro: String,
    pub mass_storage: String,
    pub energy_storage: String,
    pub shield: String,
    pub anti_air: String,
    pub tac_missile: String,
    pub strat_missile: String,
    pub tac_defense: String,
    pub strat_defense: String,
    pub experimental: String,
    pub t2_land_factory: String,
    pub t3_land_factory: String,
    pub t2_mex: String,
    pub t3_mex: String,
    pub t2_pgen: String,
    pub t3_pgen: String,
    pub t3_shield: String,
    pub t2_engineer: String,
    pub t3_engineer: String,
    /// Phase 124: network node the AI plants (empty: none).
    pub root_node: String,
    /// Phase 125: salvage hauler, mobile refinery, field depot and junk yard (empty: none).
    pub hauler: String,
    pub refinery: String,
    pub field_depot: String,
    pub junk_yard: String,
    pub t2_land_units: Vec<String>,
    pub t3_land_units: Vec<String>,
    pub air_units: Vec<String>,
    pub naval_units: Vec<String>,
    /// Phase 122: blueprint category selecting the faction's units (empty in hand-made
    /// test catalogs).
    pub category: String,
    /// Phase 122: the data definition (`None` in hand-made test catalogs).
    pub def: Option<Arc<crate::faction::FactionDef>>,
}

impl Faction {
    /// Phase 122: catalog faction from its data definition.
    pub fn from_def(def: &crate::faction::FactionDef) -> Self {
        let r = &def.roster;
        Faction {
            key: def.key.clone(),
            commander: r.commander.clone(),
            factory: r.factory.clone(),
            extractor: r.extractor.clone(),
            generator: r.generator.clone(),
            point_defense: r.point_defense.clone(),
            radar: r.radar.clone(),
            engineer: r.engineer.clone(),
            land_units: r.land_units.clone(),
            air_factory: r.air_factory.clone(),
            naval_factory: r.naval_factory.clone(),
            hydro: r.hydro.clone(),
            mass_storage: r.mass_storage.clone(),
            energy_storage: r.energy_storage.clone(),
            shield: r.shield.clone(),
            anti_air: r.anti_air.clone(),
            tac_missile: r.tac_missile.clone(),
            strat_missile: r.strat_missile.clone(),
            tac_defense: r.tac_defense.clone(),
            strat_defense: r.strat_defense.clone(),
            experimental: r.experimental.clone(),
            t2_land_factory: r.t2_land_factory.clone(),
            t3_land_factory: r.t3_land_factory.clone(),
            t2_mex: r.t2_mex.clone(),
            t3_mex: r.t3_mex.clone(),
            t2_pgen: r.t2_pgen.clone(),
            t3_pgen: r.t3_pgen.clone(),
            t3_shield: r.t3_shield.clone(),
            t2_engineer: r.t2_engineer.clone(),
            t3_engineer: r.t3_engineer.clone(),
            root_node: r.root_node.clone(),
            hauler: r.hauler.clone(),
            refinery: r.refinery.clone(),
            field_depot: r.field_depot.clone(),
            junk_yard: r.junk_yard.clone(),
            t2_land_units: r.t2_land_units.clone(),
            t3_land_units: r.t3_land_units.clone(),
            air_units: r.air_units.clone(),
            naval_units: r.naval_units.clone(),
            category: def.category.clone(),
            def: Some(Arc::new(def.clone())),
        }
    }

    /// Content hash of the definition (0 for hand-made test factions).
    pub fn content_hash(&self) -> u64 {
        self.def.as_ref().map(|d| d.content_hash).unwrap_or(0)
    }

    /// Faction mechanic hooks (FA's for hand-made test factions).
    pub fn mechanics(&self) -> crate::faction::Mechanics {
        self.def.as_ref().map(|d| d.mechanics).unwrap_or_default()
    }

    /// FA faction key whose announcer / unit voice banks this faction uses.
    pub fn voice_key(&self) -> &str {
        self.def.as_ref().map(|d| d.voice.as_str()).unwrap_or(&self.key)
    }

    /// FA faction key whose weapon-effect style this faction uses.
    #[allow(dead_code)]
    pub fn effects_key(&self) -> &str {
        self.def.as_ref().map(|d| d.effects.as_str()).unwrap_or(&self.key)
    }

    /// FA faction key the HUD palette starts from (the faction itself or its `Base`).
    pub fn theme_key(&self) -> &str {
        match self.def.as_deref() {
            Some(d) if !d.base.is_empty() => &d.base,
            _ => &self.key,
        }
    }

    pub fn can_build(&self, unit_type: &str) -> bool {
        [
            &self.factory,
            &self.air_factory,
            &self.naval_factory,
            &self.extractor,
            &self.generator,
            &self.hydro,
            &self.mass_storage,
            &self.energy_storage,
            &self.point_defense,
            &self.radar,
            &self.shield,
            &self.t3_shield,
            &self.anti_air,
            &self.tac_missile,
            &self.strat_missile,
            &self.tac_defense,
            &self.strat_defense,
            &self.t2_pgen,
            &self.t3_pgen,
            &self.experimental,
        ]
        .iter()
        .any(|t| !t.is_empty() && **t == unit_type)
    }

    pub fn can_produce(&self, unit_type: &str) -> bool {
        self.engineer == unit_type
            || (!self.t2_engineer.is_empty() && self.t2_engineer == unit_type)
            || (!self.t3_engineer.is_empty() && self.t3_engineer == unit_type)
            || self.land_units.iter().any(|u| u == unit_type)
            || self.t2_land_units.iter().any(|u| u == unit_type)
            || self.t3_land_units.iter().any(|u| u == unit_type)
            || self.air_units.iter().any(|u| u == unit_type)
            || self.naval_units.iter().any(|u| u == unit_type)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub types: BTreeMap<String, UnitType>,
    pub factions: Vec<Faction>,
    /// Phase 18: extra factory-producible ids per faction index (transports, ...).
    pub extra_producible: Vec<Vec<String>>,
    /// Phase 18: extra engineer-buildable ids per faction index (stealth field generators).
    pub extra_buildable: Vec<Vec<String>>,
    /// Phase 24: data-driven roster derived from every blueprint's build categories.
    pub roster: Arc<roster::Roster>,
    /// Phase 24: enabled blueprint mods (recorded in replay / save / handshake headers).
    pub mods: Vec<mods::ModIdentity>,
    /// Phase 89: `BuffBlueprint` definitions by name (from mods), for named buff references.
    pub buffs: BTreeMap<String, Arc<BuffDef>>,
    /// Phase 122: re-skinned unit id -> source FA unit id (meshes, icons, sounds).
    pub art_source: BTreeMap<String, String>,
    /// Phase 124: directories of the enabled mods / content packages, searched for the
    /// `Display.ContentUnit` art of content units (presentation only).
    pub content_dirs: Vec<std::path::PathBuf>,
    /// FA adjacency buff table loaded from `gamedata/lua.scd` (`lua/sim/AdjacencyBuffs.lua`),
    /// falling back to [`AdjacencyTable::fa_fallback`] when the install is absent.
    pub adjacency: Arc<AdjacencyTable>,
    /// SEB-11: interned `TargetPriorities` lists (best class first), indexed by
    /// [`UnitType::target_priority_list`].
    pub target_priority_lists: Vec<Vec<CatExpr>>,
    /// SEB-11: unit type id -> index into [`Catalog::type_categories`] (BTreeMap order).
    pub type_index: BTreeMap<String, u32>,
    /// SEB-11: uppercased blueprint `Categories` per type index.
    pub type_categories: Vec<Vec<String>>,
    /// SEB-11: `[list][type]` first-match class (`u8::MAX` = matches nothing).
    pub target_priority_classes: Vec<Vec<u8>>,
}

impl Catalog {
    /// Phase 89: a buff reference's definition (inline, or a `BuffBlueprint` by name).
    pub fn resolve_buff(&self, r: &BuffRef) -> Option<Arc<BuffDef>> {
        match r {
            BuffRef::Inline(d) => Some(Arc::clone(d)),
            BuffRef::Named(n) => self.buffs.get(n).cloned(),
        }
    }

    /// SEB-11: (re)builds the target-priority tables from `types`: per-type indices,
    /// interned first-auto-weapon priority lists, and the `[list][type]` first-match
    /// class table. Called by [`Skirmish::new`]; tests that insert types afterwards
    /// re-run it to opt those types in (unknown types keep `u32::MAX` = no priorities).
    pub fn refresh_target_priority_tables(&mut self) {
        self.type_index.clear();
        self.type_categories.clear();
        self.target_priority_lists.clear();
        self.target_priority_classes.clear();
        for t in self.types.values() {
            let idx = self.type_categories.len() as u32;
            self.type_index.insert(t.id.clone(), idx);
            self.type_categories.push(t.ext.categories.clone());
        }
        for (idx, t) in self.types.values_mut().enumerate() {
            t.type_idx = idx as u32;
            t.target_priority_list = u32::MAX;
            let list = t
                .weapons
                .iter()
                .find(|w| w.anti_air || w.anti_surface)
                .filter(|w| !w.target_priorities.is_empty())
                .map(|w| w.target_priorities.clone());
            if let Some(list) = list {
                let pos = match self.target_priority_lists.iter().position(|l| *l == list) {
                    Some(p) => p,
                    None => {
                        self.target_priority_lists.push(list);
                        self.target_priority_lists.len() - 1
                    }
                };
                t.target_priority_list = pos as u32;
            }
        }
        for list in &self.target_priority_lists {
            self.target_priority_classes.push(
                self.type_categories
                    .iter()
                    .map(|cats| list.iter().position(|e| e.matches(cats)).map(|i| i.min(254) as u8).unwrap_or(u8::MAX))
                    .collect(),
            );
        }
    }

    /// Phase 89: reads the missile cost of enhancement launchers from their projectile
    /// blueprints (`projectiles.scd`, `Economy`); launchers keep the FA defaults when the
    /// projectile is missing.
    /// SEB-9: resolves each weapon's [`WeaponType::torpedo`] from its projectile's real
    /// categories (`projectiles.scd` `Categories` containing `TORPEDO`). Depth charges,
    /// cluster shells and Aeon bomber "torpedoes" are not torpedoes, so only the lookup
    /// is exact; without the files the parse-time heuristic stands.
    fn fill_torpedo_flags(&mut self, game_dir: &Path) {
        let scd_path = scd::gamedata_dir(game_dir).join("projectiles.scd");
        let mut cache: BTreeMap<String, Option<bool>> = BTreeMap::new();
        for t in self.types.values_mut() {
            for w in t.weapons.iter_mut().chain(t.ext.enh_weapons.iter_mut().map(|(_, w)| w)) {
                if w.projectile_id.is_empty() {
                    continue;
                }
                let pid = w.projectile_id.to_ascii_lowercase();
                let torp = *cache.entry(pid).or_insert_with_key(|key| {
                    let inner = key.trim_start_matches('/');
                    let (_, bytes) = scd::read_scd_file_ci(&scd_path, inner).ok()?;
                    let (_, root) = blueprint::parse_any_blueprint(&String::from_utf8_lossy(&bytes)).ok()?;
                    Some(
                        root.get("Categories")
                            .map(Value::string_list)
                            .unwrap_or_default()
                            .iter()
                            .any(|c| c.eq_ignore_ascii_case("TORPEDO")),
                    )
                });
                if let Some(torp) = torp {
                    w.torpedo = torp;
                }
            }
        }
    }

    fn fill_missile_costs(&mut self, game_dir: &Path) {
        let scd_path = scd::gamedata_dir(game_dir).join("projectiles.scd");
        let mut cache: BTreeMap<String, Option<Value>> = BTreeMap::new();
        for t in self.types.values_mut() {
            for (label, proj) in t.ext.missile_projectiles.clone() {
                let econ = cache
                    .entry(proj.to_ascii_lowercase())
                    .or_insert_with(|| {
                        let inner = proj.trim_start_matches('/');
                        let (_, bytes) = scd::read_scd_file_ci(&scd_path, inner).ok()?;
                        let (_, root) = blueprint::parse_any_blueprint(&String::from_utf8_lossy(&bytes)).ok()?;
                        root.get("Economy").cloned()
                    })
                    .clone();
                let Some(econ) = econ else { continue };
                if let Some((_, m)) = t.ext.enh_missiles.iter_mut().find(|(_, m)| m.label == label) {
                    m.set_economy(&econ);
                }
            }
        }
    }

    /// Phase 193: weapon data that lives outside the unit blueprint — the unpack animation's
    /// length (`units.scd` `.sca`, divided by `WeaponUnpackAnimationRate`) and the tactical
    /// missile speed profile of auto-fire `WeaponCategory = 'Missile'` area weapons
    /// (`projectiles.scd` `Physics`). Without the files the weapons unpack in one tick and the
    /// missiles keep the Phase 29 shell.
    fn fill_weapon_assets(&mut self, game_dir: &Path, roots: &BTreeMap<String, Value>) {
        let gd = scd::gamedata_dir(game_dir);
        let (units_scd, proj_scd) = (gd.join("units.scd"), gd.join("projectiles.scd"));
        let mut anim_cache: BTreeMap<String, Option<f32>> = BTreeMap::new();
        let mut proj_cache: BTreeMap<String, Option<Value>> = BTreeMap::new();
        let ids: Vec<String> = self.types.keys().cloned().collect();
        for id in ids {
            let Some(root) = roots.get(&id) else { continue };
            let raw = root.get("Weapon").map(Value::table_list).unwrap_or_default();
            let Some(t) = self.types.get_mut(&id) else { continue };
            for wt in t.weapons.iter_mut() {
                let Some(w) = raw.iter().find(|w| w.get_str("Label").unwrap_or("") == wt.label) else { continue };
                if wt.fire.unpacks
                    && let Some(anim) = w.get_str("WeaponUnpackAnimation")
                {
                    let secs = *anim_cache.entry(anim.to_ascii_lowercase()).or_insert_with(|| {
                        let (_, bytes) = scd::read_scd_file_ci(&units_scd, anim.trim_start_matches('/')).ok()?;
                        crate::sca::ScaAnimation::parse(&bytes).ok().map(|a| a.duration)
                    });
                    let rate = w.get_f64("WeaponUnpackAnimationRate").unwrap_or(1.0).abs().max(0.01);
                    if let Some(secs) = secs {
                        wt.fire.unpack_ticks = ((f64::from(secs) / rate) * TICK_HZ as f64).round().max(0.0) as u32;
                    }
                }
                let missile_weapon = w.get_str("WeaponCategory") == Some("Missile")
                    && wt.fire.arty.is_none()
                    && wt.splash_radius > 0
                    && !wt.beam
                    && !wt.anti_air
                    && !w.get_bool("ManualFire").unwrap_or(false);
                if missile_weapon && let Some(pid) = w.get_str("ProjectileId") {
                    let phys = proj_cache
                        .entry(pid.to_ascii_lowercase())
                        .or_insert_with(|| {
                            let (_, bytes) = scd::read_scd_file_ci(&proj_scd, pid.trim_start_matches('/')).ok()?;
                            let (_, root) = blueprint::parse_any_blueprint(&String::from_utf8_lossy(&bytes)).ok()?;
                            root.get("Physics").cloned()
                        })
                        .clone();
                    if let Some(ph) = phys {
                        let q = |v: f64| (v * SCALE as f64).round() as i64;
                        let v0 = q(ph.get_f64("InitialSpeed").unwrap_or(0.0).max(0.0))
                            .max(q(w.get_f64("MuzzleVelocity").unwrap_or(0.0)));
                        let vmax = q(ph.get_f64("MaxSpeed").unwrap_or(0.0).max(0.0)).max(v0);
                        if vmax > 0 {
                            wt.fire.missile = Some(MissileFlight {
                                v0: v0.max(1),
                                accel: q(ph.get_f64("Acceleration").unwrap_or(0.0).max(0.0)),
                                vmax,
                                tracking: ph.get_bool("TrackTarget").unwrap_or(false),
                            });
                        }
                    }
                }
                // Rules 52: an anti-air weapon's projectile — its `TrackTarget` (SAMs and AA missiles
                // home on the aircraft, guns and flak do not), speed profile and `TurnRate`.
                if wt.anti_air
                    && !wt.beam
                    && let Some(pid) = w.get_str("ProjectileId")
                {
                    let phys = proj_cache
                        .entry(pid.to_ascii_lowercase())
                        .or_insert_with(|| {
                            let (_, bytes) = scd::read_scd_file_ci(&proj_scd, pid.trim_start_matches('/')).ok()?;
                            let (_, root) = blueprint::parse_any_blueprint(&String::from_utf8_lossy(&bytes)).ok()?;
                            root.get("Physics").cloned()
                        })
                        .clone();
                    if let Some(ph) = phys {
                        let q = |v: f64| (v * SCALE as f64).round() as i64;
                        let tracking = ph.get_bool("TrackTarget").unwrap_or(false);
                        let v0 = q(ph.get_f64("InitialSpeed").unwrap_or(0.0).max(0.0))
                            .max(q(w.get_f64("MuzzleVelocity").unwrap_or(0.0)));
                        let vmax = q(ph.get_f64("MaxSpeed").unwrap_or(0.0).max(0.0)).max(v0);
                        if tracking || vmax > v0 {
                            wt.fire.aa_flight = Some(MissileFlight {
                                v0: v0.max(1),
                                accel: q(ph.get_f64("Acceleration").unwrap_or(0.0).max(0.0)),
                                vmax: vmax.max(v0).max(1),
                                tracking,
                            });
                        }
                        if tracking {
                            // FA's missiles all give a `TurnRate` (deg/s); 120 when one does not.
                            let deg = ph.get_f64("TurnRate").filter(|&v| v > 0.0).unwrap_or(120.0);
                            wt.fire.aa_turn_mrad =
                                (((deg * MRAD_PER_DEG_MILLI as f64) / 1000.0).round() as i64 / TICK_HZ as i64).max(1);
                        }
                    }
                }
            }
        }
    }

    /// [`Faction::can_build`] plus Phase 18 extras.
    pub fn faction_can_build(&self, faction: usize, unit_type: &str) -> bool {
        self.factions.get(faction).is_some_and(|f| f.can_build(unit_type))
            || self
                .extra_buildable
                .get(faction)
                .is_some_and(|v| v.iter().any(|t| t == unit_type) && self.types.contains_key(unit_type))
    }

    /// [`Faction::can_produce`] plus Phase 18 extras.
    pub fn faction_can_produce(&self, faction: usize, unit_type: &str) -> bool {
        self.factions.get(faction).is_some_and(|f| f.can_produce(unit_type))
            || self
                .extra_producible
                .get(faction)
                .is_some_and(|v| v.iter().any(|t| t == unit_type) && self.types.contains_key(unit_type))
    }

    /// Air transports a faction can produce.
    #[allow(dead_code)]
    pub fn faction_transports(&self, faction: usize) -> Vec<String> {
        self.extra_producible
            .get(faction)
            .map(|v| {
                v.iter().filter(|t| self.types.get(*t).is_some_and(|u| u.ext.transport.is_some())).cloned().collect()
            })
            .unwrap_or_default()
    }

    pub fn faction_index(&self, key: &str) -> Option<usize> {
        self.factions.iter().position(|f| f.key.eq_ignore_ascii_case(key))
    }

    /// Phase 122: the blueprint id whose art (meshes, textures, icons, sounds) unit type
    /// `id` uses — the source FA unit of a re-skinned unit, else `id` itself.
    pub fn art_id<'a>(&'a self, id: &'a str) -> &'a str {
        self.art_source.get(id).map(String::as_str).unwrap_or(id)
    }

    /// Phase 122: applies each faction's mechanic hooks to its own unit types (roster
    /// faction). `Standard` rules (every FA faction) change nothing.
    fn apply_mechanics(&mut self) {
        use crate::faction::{ConstructionRule, EconomyRule, MovementRule};
        let roster = Arc::clone(&self.roster);
        for (fi, f) in self.factions.iter().enumerate() {
            let m = f.mechanics();
            if m.is_standard() {
                continue;
            }
            let Some(ids) = roster.playable.get(fi) else {
                continue;
            };
            for id in ids {
                let Some(t) = self.types.get_mut(id) else {
                    continue;
                };
                if let EconomyRule::Scaled { mass_pct, energy_pct } = m.economy {
                    if t.mass_per_tick > 0 {
                        t.mass_per_tick = t.mass_per_tick * i64::from(mass_pct) / 100;
                    }
                    if t.energy_per_tick > 0 {
                        t.energy_per_tick = t.energy_per_tick * i64::from(energy_pct) / 100;
                    }
                }
                if let ConstructionRule::Scaled { build_rate_pct } = m.construction
                    && t.build_rate > 0
                {
                    t.build_rate = (t.build_rate * i64::from(build_rate_pct) / 100).max(1);
                }
                if let MovementRule::Scaled { speed_pct } = m.movement
                    && t.domain != NavDomain::Air
                    && t.speed_per_tick > 0
                {
                    t.speed_per_tick = (t.speed_per_tick * i64::from(speed_pct) / 100).max(1);
                }
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<&UnitType> {
        self.types.get(id)
    }

    /// Phase 24 build card: everything blueprint `builder_type` can build (engineers, ACUs,
    /// SACUs: `BuildKind::Build`), produce (factories, gates: `BuildKind::Produce`) or
    /// upgrade into (`BuildKind::Upgrade`), with tech level and card group. Sorted by
    /// `(kind, group, tier, id)`. ACU options include every engineering-suite tier; filter
    /// with [`Skirmish::build_options`] for what a given unit may issue right now.
    pub fn build_options(&self, builder_type: &str) -> &[roster::BuildOption] {
        self.roster.options_of(builder_type)
    }

    /// Phase 24: `builder_type` lists `unit_type` as a structure / experimental to place.
    pub fn builder_can_build(&self, builder_type: &str, unit_type: &str) -> bool {
        self.roster.can(builder_type, unit_type, roster::BuildKind::Build) && self.types.contains_key(unit_type)
    }

    /// Phase 203 (rules 40): whether a builder of blueprint `builder_type` with engineering
    /// tier `builder_tier` (commanders: their suite) may start `unit_type` for faction `fi`.
    /// - A builder with roster options (every FA / content constructor) builds exactly what
    ///   its blueprint's `BuildableCategory` (plus its enhancements') lists.
    /// - A blueprint the roster knows without build options (Kennel / Hive drones, ...)
    ///   builds nothing.
    /// - A hand-made builder outside the roster (unit-test catalogs) builds the faction's
    ///   slot structures up to its tier ([`crate::command_card::builder_accepts`]).
    pub fn may_build_type(&self, fi: usize, builder_type: &str, builder_tier: u8, unit_type: &str) -> bool {
        if let Some(opts) = self.roster.options.get(builder_type) {
            return opts.iter().any(|o| o.kind == roster::BuildKind::Build && o.id == unit_type)
                && self.types.contains_key(unit_type);
        }
        if self.roster.entries.contains_key(builder_type) {
            return false;
        }
        self.faction_can_build(fi, unit_type)
            && self.types.get(unit_type).is_some_and(|t| crate::command_card::builder_accepts(builder_tier, t.tier))
    }

    /// Phase 203: whether some builder of faction `fi` places `unit_type` directly (not only
    /// by upgrade, like Cybran's ED2–ED5 shields). Types outside the roster (hand-made test
    /// catalogs) count as placeable when the faction's slots list them.
    pub fn directly_buildable(&self, fi: usize, unit_type: &str) -> bool {
        if !self.roster.entries.contains_key(unit_type) || self.roster.options.is_empty() {
            return self.faction_can_build(fi, unit_type);
        }
        self.roster.options.iter().any(|(b, opts)| {
            self.roster.playable.get(fi).is_none_or(|p| p.contains(b))
                && opts.iter().any(|o| o.kind == roster::BuildKind::Build && o.id == unit_type)
        })
    }

    /// Phase 203: [`Catalog::may_build_type`] for live unit `b`, with the commander's
    /// engineering-suite gate (Phase 18: commanders build up to their suite's tier).
    pub fn unit_may_build(&self, fi: usize, b: &Unit, unit_type: &str) -> bool {
        if b.role == Role::Commander {
            let tier = b.enh.engineering_tier.max(1);
            return self.types.get(unit_type).is_some_and(|t| t.tier <= tier)
                && self.may_build_type(fi, &b.type_id, tier, unit_type);
        }
        self.may_build_type(fi, &b.type_id, b.tier.clamp(1, 3), unit_type)
    }

    /// Phase 24: factory blueprint `factory_type` can queue `unit_type`.
    pub fn builder_can_produce(&self, factory_type: &str, unit_type: &str) -> bool {
        self.roster.can(factory_type, unit_type, roster::BuildKind::Produce) && self.types.contains_key(unit_type)
    }

    /// Phase 24: every playable unit type of faction index `faction`, ordered by
    /// `(tier, id)`.
    pub fn faction_roster(&self, faction: usize) -> Vec<&UnitType> {
        let Some(f) = self.factions.get(faction) else {
            return Vec::new();
        };
        // Phase 122: the roster's playable sets follow the catalog's faction order (one per
        // faction category); hand-made test factions fall back to the FA key table.
        let ri = if !f.category.is_empty() {
            faction
        } else {
            let Some(ri) = roster::FACTION_CATS.iter().position(|(k, _)| *k == f.key) else {
                return Vec::new();
            };
            ri
        };
        let mut v: Vec<&UnitType> = self
            .roster
            .playable
            .get(ri)
            .map(|ids| ids.iter().filter_map(|id| self.types.get(id)).collect())
            .unwrap_or_default();
        v.sort_by(|a, b| (a.tier, &a.id).cmp(&(b.tier, &b.id)));
        v
    }

    /// Phase 24: build-card group of a unit type (economy, defense, land, air, ...).
    pub fn build_group(&self, id: &str) -> Option<roster::BuildGroup> {
        self.roster.entries.get(id).and_then(|e| e.group)
    }

    /// Phase 49: loads any mission-specific blueprints (e.g. civilian structures `XEC1301`,
    /// `UEC1101`) from `units.scd` that are not part of the skirmish roster. No-op when all
    /// `ids` are already loaded.
    pub fn ensure_mission_types(&mut self, game_dir: &Path, ids: &[String]) -> Result<(), String> {
        let missing: Vec<String> =
            ids.iter().map(|s| s.to_ascii_uppercase()).filter(|id| !self.types.contains_key(id)).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let units_scd = scd::gamedata_dir(game_dir).join("units.scd");
        for id in missing {
            if self.types.contains_key(&id) {
                continue;
            }
            let inner = format!("units/{id}/{id}_unit.bp");
            let (_, bytes) = scd::read_scd_file_ci(&units_scd, &inner)
                .map_err(|e| format!("mission unit '{id}' not found in {}: {e}", units_scd.display()))?;
            let root = blueprint::parse_blueprint(&String::from_utf8_lossy(&bytes))
                .map_err(|e| format!("bad blueprint '{id}': {e}"))?;
            let info = roster::BpInfo::from_blueprint(&id, &root);
            let role = roster::infer_role(&info)
                .unwrap_or_else(|_| if info.has("STRUCTURE") { Role::MassStorage } else { Role::Mobile });
            self.types.insert(id.clone(), UnitType::from_blueprint(&id, role, &root));
        }
        Ok(())
    }

    /// Phase 24: derives the data-driven roster from parsed blueprints and adds every
    /// playable type that the legacy tables did not load.
    fn extend_from_roster(&mut self, roots: &BTreeMap<String, Value>) {
        // Phase 122: a blueprint's faction is the first catalog faction whose category it
        // carries (the FA four in FA order, then mod factions).
        let cats: Vec<String> = self.factions.iter().map(|f| f.category.to_ascii_uppercase()).collect();
        let infos: BTreeMap<String, roster::BpInfo> = roots
            .iter()
            .map(|(id, r)| (id.clone(), roster::BpInfo::from_blueprint(id, r).with_faction_cats(&cats)))
            .collect();
        let fixed: BTreeMap<String, Role> =
            self.types.iter().map(|(id, t)| (id.to_ascii_uppercase(), t.role)).collect();
        let mut r = roster::derive(&infos, &fixed);
        // Factions sharing a category share its playable set.
        r.playable.resize(r.playable.len().max(cats.len()), BTreeSet::new());
        for (i, c) in cats.iter().enumerate() {
            if let Some(first) = cats.iter().position(|x| x == c)
                && first != i
            {
                r.playable[i] = r.playable[first].clone();
            }
        }
        for (id, e) in &r.entries {
            if e.status != roster::Status::Playable || self.types.contains_key(id) {
                continue;
            }
            let (Some(role), Some(root)) = (e.role, roots.get(id)) else {
                continue;
            };
            let t = UnitType::from_blueprint(id, role, root);
            self.types.insert(id.clone(), t);
        }
        // Phase 32: mobile units with produce / build options become mobile factories /
        // mobile builders; eggs' hatchlings must be loadable.
        for t in self.types.values_mut() {
            if t.role.is_structure() || t.role.is_builder() {
                continue;
            }
            let opts = r.options_of(&t.id.to_ascii_uppercase());
            t.ext.mobile_factory = opts.iter().any(|o| o.kind == roster::BuildKind::Produce);
            t.ext.mobile_builder = opts.iter().any(|o| o.kind == roster::BuildKind::Build);
        }
        let hatchlings: Vec<String> = self.types.values().filter_map(|t| t.ext.hatch.clone()).collect();
        for id in hatchlings {
            if !self.types.contains_key(&id)
                && let Some(root) = roots.get(&id)
                && let Some(Ok(role)) = Some(roster::infer_role(&infos[&id]))
            {
                self.types.insert(id.clone(), UnitType::from_blueprint(&id, role, root));
            }
        }
        // Phase 124 / 126: mutation branches, planted / grove nodes and spawned drones.
        let mut layer_ids: Vec<String> = Vec::new();
        for t in self.types.values() {
            let l = &t.ext.layer;
            layer_ids.extend(l.mutation.iter().flat_map(|m| m.branches.iter().cloned()));
            layer_ids.extend(l.plant_nodes.iter().map(|p| p.unit.clone()));
            layer_ids.extend(l.death_grove.iter().map(|g| g.2.clone()).filter(|u| !u.is_empty()));
            layer_ids.extend(l.field.drone_spawner.iter().map(|s| s.unit.clone()));
            for e in &t.ext.enhancements {
                layer_ids.extend(e.layer.field.drone_spawner.iter().map(|s| s.unit.clone()));
            }
        }
        for id in layer_ids {
            if !self.types.contains_key(&id)
                && let (Some(root), Some(info)) = (roots.get(&id), infos.get(&id))
            {
                let role = roster::infer_role(info).unwrap_or(Role::Mobile);
                self.types.insert(id.clone(), UnitType::from_blueprint(&id, role, root));
            }
        }
        // Phase 33: an orbital launch centre's satellite is its faction's `SATELLITE` unit.
        let launchers: Vec<String> =
            self.types.values().filter(|t| t.role == Role::Orbital).map(|t| t.id.clone()).collect();
        for lid in launchers {
            let fac = infos.get(&lid.to_ascii_uppercase()).and_then(roster::BpInfo::faction);
            let sat = infos.values().filter(|b| b.has("SATELLITE") && b.faction() == fac).map(|b| b.id.clone()).min();
            if let Some(sid) = sat
                && let Some(root) = roots.get(&sid)
            {
                if !self.types.contains_key(&sid) {
                    let role = roster::infer_role(&infos[&sid]).unwrap_or(Role::Mobile);
                    self.types.insert(sid.clone(), UnitType::from_blueprint(&sid, role, root));
                }
                self.types.get_mut(&lid).unwrap().ext.satellite = Some(sid);
            }
        }
        // Phase 31: pod drones are spawned by their stations, never built: load them too.
        let pods: Vec<String> = self.types.values().flat_map(|t| t.ext.pods.iter().cloned()).collect();
        for id in pods {
            if !self.types.contains_key(&id)
                && let Some(root) = roots.get(&id)
            {
                self.types.insert(id.clone(), UnitType::from_blueprint(&id, Role::Engineer, root));
            }
        }
        // SEB-9: shoulder-pod drones are spawned by enhancements, never built: load them too.
        let enh_pods: Vec<String> = abilities::FA_POD_SPAWN.iter().map(|(_, _, p)| p.to_string()).collect();
        for id in enh_pods {
            if !self.types.contains_key(&id)
                && let Some(root) = roots.get(&id)
            {
                let role = roster::infer_role(&infos[&id]).unwrap_or(Role::Engineer);
                self.types.insert(id.clone(), UnitType::from_blueprint(&id, role, root));
            }
        }
        self.roster = Arc::new(r);
    }

    /// Load every faction of the Phase 122 registry (the FA factions from `data/factions`,
    /// then mod factions) from `units.scd`, apply the process-wide enabled mods ([`mods::active`]) and add the Phase 24
    /// data-driven roster.
    pub fn load(game_dir: &Path) -> Result<Self, String> {
        let active = mods::active()?;
        Self::load_with_mods(game_dir, &active)
    }

    /// Every `*_unit.bp` in `units.scd`, keyed by upper-case blueprint id.
    pub fn read_blueprints(game_dir: &Path) -> Result<BTreeMap<String, Value>, String> {
        let units_scd = scd::gamedata_dir(game_dir).join("units.scd");
        let files = scd::read_scd_matching(&units_scd, |n| n.to_ascii_lowercase().ends_with("_unit.bp"))
            .map_err(|e| format!("cannot read {}: {e}", units_scd.display()))?;
        let mut roots = BTreeMap::new();
        for (name, bytes) in files {
            let id = blueprint::unit_id_from_path(&name).to_ascii_uppercase();
            if let Ok(root) = blueprint::parse_blueprint(&String::from_utf8_lossy(&bytes)) {
                roots.entry(id).or_insert(root);
            }
        }
        Ok(roots)
    }

    /// [`Catalog::load`] with an explicit mod list (applied in order).
    pub fn load_with_mods(game_dir: &Path, mod_list: &[mods::Mod]) -> Result<Self, String> {
        let roots = Self::read_blueprints(game_dir)?;
        Self::from_roots_with_mods(game_dir, roots, mod_list)
    }

    /// Phase 122: applies `mod_list` (blueprints, then the mod factions' re-skins) to `roots`
    /// and builds the catalog with the faction registry of those mods.
    pub fn from_roots_with_mods(
        game_dir: &Path,
        mut roots: BTreeMap<String, Value>,
        mod_list: &[mods::Mod],
    ) -> Result<Self, String> {
        mods::apply(&mut roots, mod_list)?;
        let defs = crate::faction::registry(mod_list)?;
        let art = crate::faction::apply_reskins(&mut roots, &defs)?;
        let mut cat = Self::from_roots_with_factions(game_dir, &roots, &defs, art)?;
        cat.mods = mod_list.iter().map(mods::Mod::identity).collect();
        cat.content_dirs = mod_list.iter().filter_map(|m| m.dir.clone()).collect();
        cat.buffs = mods::buff_blueprints(mod_list)?;
        Ok(cat)
    }

    /// Builds the catalog from parsed (and possibly modded) blueprints with the FA factions.
    #[allow(dead_code)]
    pub fn from_roots(game_dir: &Path, roots: &BTreeMap<String, Value>) -> Result<Self, String> {
        Self::from_roots_with_factions(game_dir, roots, crate::faction::builtin(), BTreeMap::new())
    }

    /// Phase 122: [`Catalog::from_roots`] for the faction definitions `defs` (wire-id order).
    pub fn from_roots_with_factions(
        game_dir: &Path,
        roots: &BTreeMap<String, Value>,
        defs: &[crate::faction::FactionDef],
        art_source: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let units_scd = scd::gamedata_dir(game_dir).join("units.scd");
        let mut adjacency = AdjacencyTable::load_from_game_dir(game_dir);
        // Phase 127: content factions' own adjacency sets join the FA table (never replace it).
        for def in defs {
            for (set, buffs) in &def.adjacency {
                if adjacency.sets.contains_key(set) {
                    return Err(format!("faction '{}': adjacency set '{set}' is already defined", def.key));
                }
                adjacency.sets.insert(set.clone(), buffs.iter().map(|b| b.name.clone()).collect());
                for b in buffs {
                    adjacency.buffs.insert(b.name.clone(), b.clone());
                }
            }
        }
        let mut cat = Catalog { art_source, adjacency: Arc::new(adjacency), ..Catalog::default() };

        let load_id = |types: &mut BTreeMap<String, UnitType>, id: &str, role: Role| -> Result<(), String> {
            if types.contains_key(id) {
                return Ok(());
            }
            let root = roots
                .get(&id.to_ascii_uppercase())
                .ok_or_else(|| format!("cannot read units/{id}/{id}_unit.bp: not found in {}", units_scd.display()))?;
            types.insert(id.to_string(), UnitType::from_blueprint(id, role, root));
            Ok(())
        };

        for def in defs {
            let mut prod = Vec::new();
            let mut build = Vec::new();
            for (id, role, kind) in def.roster.load_plan() {
                use crate::faction::LoadKind;
                match kind {
                    LoadKind::Required => load_id(&mut cat.types, id, role)
                        .map_err(|e| format!("faction '{}' ({}): {e}", def.key, def.name))?,
                    LoadKind::Optional => {
                        let _ = load_id(&mut cat.types, id, role);
                    }
                    // Phase 18 extras (missing blueprints are skipped, never fatal).
                    LoadKind::ExtraProducible => {
                        if load_id(&mut cat.types, id, role).is_ok() {
                            prod.push(id.to_string());
                        }
                    }
                    LoadKind::ExtraBuildable => {
                        if load_id(&mut cat.types, id, role).is_ok() {
                            build.push(id.to_string());
                        }
                    }
                }
            }
            cat.factions.push(Faction::from_def(def));
            cat.extra_producible.push(prod);
            cat.extra_buildable.push(build);
        }
        cat.extend_from_roster(roots);

        // Transport capacity comes from the mesh skeleton's attach points, like the engine.
        let transport_ids: Vec<String> =
            cat.types.values().filter(|t| t.ext.transport.is_some()).map(|t| t.id.clone()).collect();
        for id in transport_ids {
            let art = cat.art_id(&id).to_string();
            let inner = format!("units/{art}/{art}_lod0.scm");
            let Ok((_, bytes)) = scd::read_scd_file_ci(&units_scd, &inner) else {
                continue;
            };
            let Ok(mesh) = crate::scm::ScmMesh::parse(&bytes) else {
                continue;
            };
            let (s, m, l) = transport_attach_counts(mesh.bones.iter().map(|b| b.name.as_str()));
            if let Some(spec) = cat.types.get_mut(&id).and_then(|t| t.ext.transport.as_mut())
                && s > 0
            {
                spec.small = s;
                spec.medium = m;
                spec.large = l;
            }
        }
        cat.fill_missile_costs(game_dir);
        cat.fill_weapon_assets(game_dir, roots);
        cat.fill_torpedo_flags(game_dir);
        cat.apply_mechanics();
        Ok(cat)
    }
}

/// Phase 59: movement intent resolved from a unit's front order for one tick.
#[derive(Debug, Clone, Copy)]
enum MoveIntent {
    /// Standard travel waypoint (`Move`, `Patrol`, `AttackMove` cruise, ground `Build`/`Reclaim`).
    Waypoint { goal: (i64, i64) },
    /// Precise landing / hover approach (`Dock`, `Unload`, `Ferry`, pod `Repair`/`Assist`).
    Land { goal: (i64, i64) },
    /// Active combat engagement — drives winged bomber runs, fighter dogfighting, and gunship circling.
    Engage { goal: (i64, i64), target_vel: (i64, i64), target_air: bool },
}

impl MoveIntent {
    fn goal(self) -> (i64, i64) {
        match self {
            MoveIntent::Waypoint { goal } | MoveIntent::Land { goal } | MoveIntent::Engage { goal, .. } => goal,
        }
    }

    fn set_goal(&mut self, new_goal: (i64, i64)) {
        match self {
            MoveIntent::Waypoint { goal } | MoveIntent::Land { goal } | MoveIntent::Engage { goal, .. } => {
                *goal = new_goal
            }
        }
    }
}

/// Phase 151 (rules 28): what follows a path's goal for [`Skirmish::advance_along_path`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoalExit {
    /// The goal moves / is passed on the way (chases, formation trail slots): no stop.
    Through,
    /// The unit stops there.
    Stop,
    /// Another move continues to this point (stop only if the corner is sharper than 60°).
    Then((i64, i64)),
}

/// Orders a unit can hold. The queue head is the active order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitOrder {
    Move {
        x: i64,
        y: i64,
    },
    AttackMove {
        x: i64,
        y: i64,
    },
    Attack(UnitId),
    Build {
        unit_type: String,
        x: i64,
        y: i64,
    },
    Reclaim {
        x: i64,
        y: i64,
    },
    Repair(UnitId),
    Assist(UnitId),
    /// SEB-7 (Phase 31 leftover): capture enemy structure `UnitId`.
    Capture(UnitId),
    Overcharge(UnitId),
    Upgrade(String),
    LaunchMissile {
        x: i64,
        y: i64,
    },
    Patrol {
        x: i64,
        y: i64,
    },
    /// Phase 18: walk to and board this air transport.
    Board(UnitId),
    /// Phase 18: (transport) fly to `(x, y)` and drop all cargo.
    Unload {
        x: i64,
        y: i64,
    },
    /// Phase 18: (ACU/SCU) install the named blueprint enhancement in place.
    Enhance(String),
    /// Phase 30: (aircraft) fly to this air staging platform, dock, refuel and repair.
    Dock(UnitId),
    /// Phase 35: keep firing at a map position (FA ground fire).
    AttackGround {
        x: i64,
        y: i64,
    },
    /// Phase 35: follow and protect a friendly unit.
    Guard(UnitId),
    /// Phase 36: (air transport) shuttle idle land units from `from` to `to`, forever.
    Ferry {
        from: (i64, i64),
        to: (i64, i64),
    },
    /// Phase 89: charge the teleporter in place, then warp to `(x, y)`.
    Teleport {
        x: i64,
        y: i64,
    },
    /// Phase 125: move into service range of a friendly Field Depot / Crawler and swap hardpoint.
    SwapHardpoint {
        option: u8,
    },
    /// Phase 125: carry reclaimed hold mass to drop-off `target` (or nearest drop-off).
    DeliverHold {
        target: UnitId,
    },
    /// Phase 126: move to `from_gate`, charge in-network, and warp to `to_gate`.
    GateTransit {
        from_gate: UnitId,
        to_gate: UnitId,
    },
}

/// Phase 35: automatic engagement rule of a unit (FA `RULEUCC_RetaliateToggle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FireState {
    /// Engage anything in range (FA default).
    #[default]
    FireAtWill,
    /// Only shoot back at the unit that last hit it.
    ReturnFire,
    /// Never fire automatically; explicit attack / ground-fire orders only.
    HoldFire,
}

impl FireState {
    pub fn code(self) -> u8 {
        match self {
            FireState::FireAtWill => 0,
            FireState::ReturnFire => 1,
            FireState::HoldFire => 2,
        }
    }
    pub fn from_code(c: u8) -> Option<Self> {
        match c {
            0 => Some(FireState::FireAtWill),
            1 => Some(FireState::ReturnFire),
            2 => Some(FireState::HoldFire),
            _ => None,
        }
    }
    pub fn next(self) -> Self {
        match self {
            FireState::FireAtWill => FireState::ReturnFire,
            FireState::ReturnFire => FireState::HoldFire,
            FireState::HoldFire => FireState::FireAtWill,
        }
    }
}

/// Player / AI input. Applied at the start of the next tick in issue order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Move {
        units: Vec<UnitId>,
        x: i64,
        y: i64,
        queue: bool,
    },
    AttackMove {
        units: Vec<UnitId>,
        x: i64,
        y: i64,
        queue: bool,
    },
    Attack {
        units: Vec<UnitId>,
        target: UnitId,
        queue: bool,
    },
    Stop {
        units: Vec<UnitId>,
    },
    Build {
        builder: UnitId,
        unit_type: String,
        x: i64,
        y: i64,
        queue: bool,
    },
    Produce {
        factory: UnitId,
        unit_type: String,
        count: u32,
    },
    Rally {
        factory: UnitId,
        x: i64,
        y: i64,
    },
    Reclaim {
        units: Vec<UnitId>,
        x: i64,
        y: i64,
        queue: bool,
    },
    Repair {
        units: Vec<UnitId>,
        target: UnitId,
        queue: bool,
    },
    Assist {
        units: Vec<UnitId>,
        target: UnitId,
        queue: bool,
    },
    Overcharge {
        unit: UnitId,
        target: UnitId,
    },
    Upgrade {
        unit: UnitId,
        target_type: String,
    },
    LaunchMissile {
        unit: UnitId,
        x: i64,
        y: i64,
    },
    FormationMove {
        units: Vec<UnitId>,
        x: i64,
        y: i64,
        facing_mrad: i64,
        spacing: i64,
        queue: bool,
    },
    Patrol {
        units: Vec<UnitId>,
        x: i64,
        y: i64,
        queue: bool,
    },
    ToggleShield {
        units: Vec<UnitId>,
        enabled: bool,
    },
    /// SEB-56 (Phase 100 leftover): FA `RULEUTC_ProductionToggle` (script bit 4).
    /// Switches mass extractors / fabricators (/ Hives) off (`enabled = false`:
    /// no production, no upkeep) or back on. Units without the blueprint cap
    /// ignore it. Sim side only: nothing issues it yet (no UI, no AI), so the
    /// wire tag is allocated but the protocol stays at v35 — wiring it up
    /// (PROTOCOL_VERSION bump + UI toggle) is the owner's decision.
    ToggleProduction {
        units: Vec<UnitId>,
        enabled: bool,
    },
    /// SEB-7 (Phase 31 leftover): FA `RULEUCC_Capture`. Engineers (`can_capture`)
    /// capture the enemy structure `target`: capture work accrues on the target
    /// at the capturers' build rates and it transfers at its `build_work` (FA's
    /// engine-side timing is not in the data; the work-against-cost shape mirrors
    /// construction and uses only blueprint values). Sim side only: nothing
    /// issues it yet (no UI, no AI), so the wire tag is allocated but the
    /// protocol stays at v35 — wiring it up is the owner's decision.
    Capture {
        units: Vec<UnitId>,
        target: UnitId,
        queue: bool,
    },
    /// Phase 18: `units` board air transport `transport`.
    Load {
        units: Vec<UnitId>,
        transport: UnitId,
        queue: bool,
    },
    /// Phase 30: aircraft dock at an own air staging platform.
    Dock {
        units: Vec<UnitId>,
        staging: UnitId,
        queue: bool,
    },
    /// Phase 30: toggle automatic return to air staging on low fuel.
    SetAutoRefuel {
        units: Vec<UnitId>,
        enabled: bool,
    },
    /// Phase 35: engagement rule.
    SetFireState {
        units: Vec<UnitId>,
        state: FireState,
    },
    /// Phase 35: fire at a map position until given another order.
    AttackGround {
        units: Vec<UnitId>,
        x: i64,
        y: i64,
        queue: bool,
    },
    /// Phase 35: follow and protect a friendly unit.
    Guard {
        units: Vec<UnitId>,
        target: UnitId,
        queue: bool,
    },
    /// Phase 35: pause / resume construction and production.
    SetBuildPaused {
        units: Vec<UnitId>,
        paused: bool,
    },
    /// Phase 36: move the `index`-th queued Move / AttackMove / Patrol point of each unit.
    MoveWaypoint {
        units: Vec<UnitId>,
        index: u32,
        x: i64,
        y: i64,
    },
    /// Phase 36: set up a ferry route for air transports.
    Ferry {
        transports: Vec<UnitId>,
        from: (i64, i64),
        to: (i64, i64),
        queue: bool,
    },
    /// Phase 53: map ping for allies (0 alert / 1 move / 2 attack); allied AIs react.
    Ping {
        kind: u8,
        x: i64,
        y: i64,
    },
    /// Phase 70: lend units to an allied army (co-op "give units"). Commanders, units being
    /// carried and drones stay; cargo and a station's drones go with their carrier. Orders,
    /// build jobs and factory queues are cleared; the receiver's unit cap is respected.
    GiveUnits {
        units: Vec<UnitId>,
        to: ArmyId,
    },
    /// Phase 89: units with a teleporter (`RULEUCC_Teleport`) charge it and warp to `(x, y)`.
    Teleport {
        units: Vec<UnitId>,
        x: i64,
        y: i64,
    },
    /// Phase 124: fully charged units with a `Mutation` spec cocoon and turn into branch
    /// `branch` (0 = A, 1 = B) of their blueprint, paying its `CostPct`.
    Mutate {
        units: Vec<UnitId>,
        branch: u8,
    },
    /// Phase 125: deploy / anchor (`deployed = true`) or fold / unanchor (`deployed = false`)
    /// mobile crawlers, deployable turrets, power trucks or radar masts.
    Deploy {
        units: Vec<UnitId>,
        deployed: bool,
    },
    /// Phase 125: swap modular hardpoint of `units` to option index `option` at a Field Depot or Crawler.
    SwapHardpoint {
        units: Vec<UnitId>,
        option: u8,
    },
    /// Phase 125: scrap own non-commander units on the spot, leaving a reclaimable wreck.
    ScrapUnit {
        units: Vec<UnitId>,
    },
    /// Phase 126: in-network Phase Gate transit from `from_gate` to `to_gate`.
    GateTransit {
        units: Vec<UnitId>,
        from_gate: UnitId,
        to_gate: UnitId,
        queue: bool,
    },
    /// Phase 126: tether a network projector (Conduit) to a friendly node `target`.
    TetherNode {
        unit: UnitId,
        target: UnitId,
    },
    /// Phase 18: `transports` fly to `(x, y)` and drop their cargo.
    Unload {
        transports: Vec<UnitId>,
        x: i64,
        y: i64,
        queue: bool,
    },
    /// Phase 18: install ACU/SCU enhancement `name` (blueprint `Enhancements` key).
    Enhance {
        unit: UnitId,
        name: String,
    },
    /// Phase 18: factory repeat-build toggle (finished units are re-queued).
    SetRepeat {
        factories: Vec<UnitId>,
        enabled: bool,
    },
    /// Phase 23: remove up to `count` queued `unit_type` entries from the back of a factory
    /// queue; when fewer are queued, the in-progress job of that type is cancelled too.
    CancelProduce {
        factory: UnitId,
        unit_type: String,
        count: u32,
    },
    /// Phase 195: share `pct` percent (0–100) of this army's gross income of `resource`
    /// ([`team_share::SHARE_MASS`] / [`team_share::SHARE_ENERGY`]) with ally `to` until
    /// changed; the sum over all allies per resource is clamped to 100.
    SetShare {
        to: ArmyId,
        resource: u8,
        pct: u8,
    },
    /// Phase 260: give ally `to` up to `mass` / `energy` (milli) from storage now (FA
    /// `GiveResourcesToPlayer`); clamped to what is stored and to the room the ally has.
    Gift {
        to: ArmyId,
        mass: i64,
        energy: i64,
    },
    /// Phase 260: ask allies for `amount` (milli) of `resource`; 0 withdraws the ask. One
    /// open ask per army and resource; it closes once allies gave the amount.
    Ask {
        resource: u8,
        amount: i64,
    },
}

/// Largest coordinate (and formation spacing) a command may carry, in sim units. About three
/// times the side of the largest FA map (81.92 km), so no real order is ever changed, while
/// squared distances of bounded values still fit an `i64`.
pub const COMMAND_COORD_BOUND: i64 = 1 << 28;

impl Command {
    /// The command with every coordinate clamped to [`COMMAND_COORD_BOUND`]. A hostile peer
    /// or a corrupt replay / save may send any `i64`; formation and pathing maths would
    /// overflow on those before the map clamp runs (the `sim.commands` fuzz target).
    pub fn bounded(mut self) -> Self {
        let b = |v: &mut i64| *v = (*v).clamp(-COMMAND_COORD_BOUND, COMMAND_COORD_BOUND);
        match &mut self {
            Command::Move { x, y, .. }
            | Command::AttackMove { x, y, .. }
            | Command::Build { x, y, .. }
            | Command::Rally { x, y, .. }
            | Command::Reclaim { x, y, .. }
            | Command::LaunchMissile { x, y, .. }
            | Command::Patrol { x, y, .. }
            | Command::AttackGround { x, y, .. }
            | Command::MoveWaypoint { x, y, .. }
            | Command::Ping { x, y, .. }
            | Command::Teleport { x, y, .. }
            | Command::Unload { x, y, .. } => {
                b(x);
                b(y);
            }
            Command::FormationMove { x, y, spacing, .. } => {
                b(x);
                b(y);
                b(spacing);
            }
            Command::Ferry { from, to, .. } => {
                b(&mut from.0);
                b(&mut from.1);
                b(&mut to.0);
                b(&mut to.1);
            }
            _ => {}
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildJob {
    pub unit_type: String,
    pub x: i64,
    pub y: i64,
    pub project: ConstructionProject,
    pub mass_point: Option<usize>,
}

impl BuildJob {
    /// Progress in per-mille.
    pub fn progress_permille(&self) -> i64 {
        (self.project.progress.min(self.project.work_total) * 1000) / self.project.work_total.max(1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeaponState {
    pub damage: i64,
    pub range_sq: i128,
    pub reset: u32,
    pub cooldown: u32,
    pub splash_radius: i64,
    pub muzzle_velocity: i64,
    pub anti_air: bool,
    pub anti_surface: bool,
    /// Phase 29: copied from [`WeaponType`].
    pub turret_yaw_speed: i64,
    pub firing_tolerance: i64,
    pub beam: bool,
    pub lead_target: bool,
    pub emp: bool,
    pub kamikaze: bool,
    pub stun: Option<(u32, i64)>,
    /// Phase 59: forward firing cone half-angle (mrad) for winged aircraft weapons; 0 = 360°.
    pub forward_arc_mrad: i64,
    /// SEB-5: copied from [`WeaponType`]: turret arc, body slave and heading arc.
    pub turret_center_mrad: i64,
    pub turret_range_mrad: i64,
    pub slave_to_body: bool,
    pub slave_arc_mrad: i64,
    pub heading_center_mrad: i64,
    pub heading_range_mrad: i64,
    /// Phase 89: fires at naval targets only.
    pub naval_only: bool,
    /// Phase 97: fires at submarines only.
    pub sub_only: bool,
    /// SEB-9: copied from [`WeaponType`]: fires a `TORPEDO`-category projectile.
    pub torpedo: bool,
    /// Phase 97: fire cycle and the index of the next fire event within it.
    pub burst: Burst,
    pub shot_idx: u16,
    /// Phase 29: current turret yaw (mrad, `atan2(dx, dz)` convention).
    pub yaw: i64,
    /// FA `EnergyRequired` (milli-energy per shot; 0 = no energy charge).
    pub energy_required: i64,
    /// FA `EnergyDrainPerSecond` (milli-energy per tick).
    pub energy_drain_per_tick: i64,
    /// Remaining milli-energy to drain before the next shot can fire (0 = charged).
    pub energy_debt: i64,
    /// Phase 193: copied from [`WeaponType`].
    pub fire: FireModel,
    /// Phase 193: unpack progress in ticks (0 = packed, `fire.unpack_ticks` = ready to fire).
    pub unpacked: u32,
    /// Phase 193: ticks without a target while unpacked (packing starts after
    /// `fire.repack_wait`).
    pub idle_unpacked: u32,
    /// Phase 208: copied from [`WeaponType::bp_slot`] (presentation record only).
    pub bp_slot: u8,
}

impl WeaponState {
    /// Rules 52: this weapon shoots a real projectile at aircraft: bullets and tracking
    /// missiles fly at their own speed and can miss. Flak (area damage, no tracking) bursts at
    /// its aim point, beams are instant, and a weapon with no speed at all stays hitscan.
    pub fn aa_projectile(&self) -> bool {
        self.anti_air
            && !self.beam
            && !self.kamikaze
            && self.fire.bomb.is_none()
            && (self.splash_radius == 0 || self.fire.aa_flight.is_some_and(|f| f.tracking))
            && (self.muzzle_velocity > 0 || self.fire.aa_flight.is_some_and(|f| f.vmax > 0 || f.v0 > 1))
    }

    pub fn from_type(w: &WeaponType) -> Self {
        Self {
            damage: w.damage,
            range_sq: (w.range as i128) * (w.range as i128),
            reset: w.reset,
            cooldown: 0,
            splash_radius: w.splash_radius,
            muzzle_velocity: w.muzzle_velocity,
            anti_air: w.anti_air,
            anti_surface: w.anti_surface,
            turret_yaw_speed: w.turret_yaw_speed,
            firing_tolerance: w.firing_tolerance,
            beam: w.beam,
            lead_target: w.lead_target,
            emp: w.emp,
            kamikaze: w.kamikaze,
            stun: w.stun,
            forward_arc_mrad: w.forward_arc_mrad,
            turret_center_mrad: w.turret_center_mrad,
            turret_range_mrad: w.turret_range_mrad,
            slave_to_body: w.slave_to_body,
            slave_arc_mrad: w.slave_arc_mrad,
            heading_center_mrad: w.heading_center_mrad,
            heading_range_mrad: w.heading_range_mrad,
            naval_only: w.naval_only,
            sub_only: w.sub_only,
            torpedo: w.torpedo,
            burst: w.burst,
            shot_idx: 0,
            yaw: 0,
            energy_required: w.energy_required,
            energy_drain_per_tick: w.energy_drain_per_tick,
            // The first charge uses the blueprint value (FA starts it when the weapon goes idle
            // on completion; later salvos use the adjacency-scaled `EnergyRequired`).
            energy_debt: if w.energy_charge_first { w.energy_required } else { 0 },
            fire: w.fire,
            unpacked: 0,
            idle_unpacked: 0,
            bp_slot: w.bp_slot,
        }
    }

    /// SEB-5: whether this weapon has a body-relative gate (heading arc or slave).
    pub fn has_body_arc(&self) -> bool {
        self.heading_range_mrad > 0 || self.slave_to_body
    }

    /// SEB-5: body-relative gates (FA `HeadingArc` + `SlavedToBody`) for a target at
    /// body-relative bearing `rel` (mrad, wrapped): does the weapon bear on it?
    pub fn body_arc_allows(&self, rel: i64) -> bool {
        if self.heading_range_mrad > 0
            && combat::wrap_mrad(rel - self.heading_center_mrad).abs() > self.heading_range_mrad
        {
            return false;
        }
        self.slave_allows(rel)
    }

    /// SEB-5: the `SlavedToBody` gate alone (a failure turns the hull; see step_weapons).
    pub fn slave_allows(&self, rel: i64) -> bool {
        if !self.slave_to_body {
            return true;
        }
        // No arc = face exactly (within firing tolerance); the slave arc is measured
        // from the weapon's arc centre (the heading centre when present, else forward:
        // no FA slaved weapon without a heading arc has a nonzero TurretYaw).
        let tol = if self.slave_arc_mrad > 0 { self.slave_arc_mrad } else { self.firing_tolerance };
        let center = if self.heading_range_mrad > 0 { self.heading_center_mrad } else { 0 };
        combat::wrap_mrad(rel - center).abs() <= tol
    }

    /// SEB-5: turret arc centre in the body frame: the heading centre when the weapon
    /// has a heading arc (body-true), else the bone-bind centre from `TurretYaw` (forward
    /// for symmetric turrets).
    pub fn turret_arc_center(&self) -> i64 {
        if self.heading_range_mrad > 0 { self.heading_center_mrad } else { self.turret_center_mrad }
    }

    /// Phase 97: fires the next event of the cycle: `(projectiles, cooldown until the next
    /// event, next event index)`. Cooldown counts ticks between fire ticks (a weapon with
    /// `reset = 10` fires every 10 ticks).
    pub fn burst_next(&self) -> (i64, u32, u16) {
        let b = self.burst;
        let total = b.total_events();
        let i = u32::from(self.shot_idx).min(total - 1);
        let shots = i64::from(b.event_shots.max(1));
        if i + 1 < total {
            (shots, (b.offset(i + 1) - b.offset(i)).max(1), (i + 1) as u16)
        } else {
            (shots, self.reset.saturating_sub(b.offset(i)).max(1), 0)
        }
    }
}

#[derive(Debug, Clone)]
pub struct Unit {
    pub id: UnitId,
    pub army: ArmyId,
    pub type_id: String,
    pub role: Role,
    pub tier: u8,
    pub domain: NavDomain,
    pub pos: Vec2,
    pub altitude: i64,
    pub hp: i64,
    pub max_hp: i64,
    pub alive: bool,
    pub weapons: Vec<WeaponState>,
    pub speed: i64,
    pub radius: i64,
    /// Phase 60: rectangular footprint/skirt half-extents `(hx, hz)` in milli-units.
    pub half_extents: (i64, i64),
    pub max_range: i64,
    pub can_fire_aa: bool,
    pub can_fire_surface: bool,
    pub vision_radius: i64,
    pub radar_radius: i64,
    /// SEB-9: sonar coverage (naval targets only), from [`UnitType::sonar_radius`].
    pub sonar_radius: i64,
    pub shield_hp: i64,
    pub shield_max_hp: i64,
    pub shield_radius: i64,
    pub shield_on: bool,
    pub shield_recharge_cd: u32,
    pub vet_kills: u32,
    pub vet_level: u8,
    /// Phase 197: economy rank (0..=5) and milli-resource of base production counted
    /// towards the next rank. Kept on capture / gift, reset by an in-place upgrade.
    pub eco_rank: u8,
    pub eco_progress: i64,
    pub hydro_point: Option<usize>,
    pub silo_missiles: u32,
    pub silo_progress: i64,
    /// FA adjacency multipliers in PPM (`ADJ_PPM = 1_000_000` = neutral).
    pub adj: AdjState,
    pub turret_yaw_mrad: i64,
    /// SEB-5 (bench): pinned by [`Skirmish::bench_hold`]; the idle winged-air orbit
    /// skips a held unit so benches measure it exactly on its pinned heading. Never set
    /// by normal play, never hashed.
    pub bench_held: bool,
    pub moving: bool,
    pub orders: VecDeque<UnitOrder>,
    path: VecDeque<(i64, i64)>,
    path_goal: Option<(i64, i64)>,
    pub build: Option<BuildJob>,
    pub production: VecDeque<String>,
    pub rally: Option<(i64, i64)>,
    pub mass_point: Option<usize>,
    /// Last target fired at and the tick it happened (render tracers).
    pub last_shot: Option<(UnitId, u64)>,
    /// Phase 208: blueprint slot ([`WeaponState::bp_slot`]) of the weapon that made
    /// `last_shot` ([`NO_BP_SLOT`] = unknown / Overcharge). Presentation record only: the sim
    /// never reads it and it is not part of the state hash.
    pub last_shot_slot: u8,
    last_hit_by: Option<ArmyId>,
    last_hit_by_unit: Option<UnitId>,
    // ----- Phase 18 -----
    /// Air transport carrying this unit (removed from the spatial grid while set).
    pub carried_by: Option<UnitId>,
    /// Phase 103: the army that gave this unit away (first donor; share until death).
    pub given_by: Option<ArmyId>,
    /// Passengers of an air transport, in boarding order.
    pub cargo: Vec<UnitId>,
    /// Factory repeat-build: completed units are re-queued.
    pub repeat_queue: bool,
    pub enh: EnhancementState,
    /// Effective intel state this tick (blueprint, fields, enhancements, stalls).
    pub radar_stealth: bool,
    pub cloaked: bool,
    pub omni_radius: i64,
    /// Shield behaviour (bubble vs. personal) and per-tick upkeep / regen.
    pub shield_personal: bool,
    pub shield_upkeep: i64,
    pub shield_regen: i64,
    /// Missile defense: ticks until the next interception.
    pub intercept_cd: u32,
    /// SEB-9: torpedo defense reload (a separate turret from the missile one).
    pub intercept_torp_cd: u32,
    /// Phase 152: ticks Overcharge stays paused after a shot (FA `PauseOvercharge`).
    pub oc_pause: u32,
    /// Phase 152: ticks this unit's intel stays off after an energy shortfall.
    pub intel_off: u32,
    /// Phase 152: consecutive ticks a shield was short of energy with nothing stored.
    pub shield_low: u8,
    /// Phase 152: fractional progress (ppm) of a shield's charge-up / a silo's missile step.
    pub econ_frac: i64,
    /// Phase 152: Overcharge energy still to drain before the next shot (FA `EconDrain`).
    pub oc_debt: i64,
    still_ticks: u32,
    /// Armies (bit = army id) whose omni sensors (or allies') reveal this cloaked unit.
    omni_mask: u16,
    /// Phase 29: hit-box height (milli, blueprint `SizeY`) for line-of-fire tests.
    pub height: i64,
    /// Phase 29: ground displacement during the last tick (milli), used to lead targets.
    pub vel: (i64, i64),
    /// Phase 30: remaining flight time (ticks; only meaningful when the type has fuel).
    pub fuel: u32,
    /// Phase 30: return to the nearest free air staging platform when fuel runs low.
    pub auto_refuel: bool,
    /// Phase 31: the engineering station this pod drone belongs to.
    pub drone_of: Option<UnitId>,
    /// SEB-9: pod-enhancement slot this drone was spawned from (`LeftPod` / `RightPod` /
    /// `Pod`); `None` for station pods. FA `NotifyOfPodDeath` uninstalls the slot.
    pub pod_slot: Option<String>,
    /// SEB-9: remote-viewing satellite target (Eye of Rhianne). Live while set, the
    /// unit alive and upkeep paid (`RemoteViewing.lua` resource monitor).
    pub remote_view: Option<(i64, i64)>,
    /// Phase 31: (station) ticks spent rebuilding a missing pod drone.
    pub pod_timer: u32,
    /// Phase 33: ticks left stunned (no moving, firing or building).
    pub stunned: u32,
    /// Phase 33: never auto- or manually targeted (orbital satellites).
    pub untargetable: bool,
    /// Phase 35: automatic engagement rule.
    pub fire_state: FireState,
    /// Phase 35: construction / production paused.
    pub build_paused: bool,
    /// SEB-56 (Phase 100 leftover): FA script-bit-4 production toggle is off
    /// (`Unit.lua` `OnProductionPaused`): the unit produces nothing and pays no
    /// maintenance upkeep. Set only by `Command::ToggleProduction`, only on types
    /// with `UnitTypeExt::production_toggle`.
    pub production_off: bool,
    /// Phase 54: cached type economy `[mass/tick, energy/tick, mass storage, energy
    /// storage]` (refreshed on upgrade) so per-tick passes avoid catalog lookups.
    pub(crate) eco: [i64; 4],
    /// Cached non-shield structure maintenance `[mass/tick, energy/tick]` (refreshed on upgrade).
    pub maint_eco: [i64; 2],
    /// True when this structure could not pay its maintenance upkeep on the last tick.
    pub maint_stalled: bool,
    /// Phase 59: current forward speed (milli-units/tick, ramps up to `self.speed`).
    pub cur_speed: i64,
    /// Phase 59: current hull/flight heading (mrad, `atan2(dx, dy)` convention).
    pub heading_mrad: i64,
    /// Phase 59: whether `heading_mrad` has been initialized by movement.
    heading_init: bool,
    /// Phase 59: current aircraft bank/roll angle (mrad, derived from turn rate × `BankFactor`).
    pub bank_mrad: i64,
    /// Phase 59: remaining break-off ticks after an aircraft attack pass.
    air_breakoff_ticks: u16,
    /// Phase 59: cached blueprint motion/flight parameters (refreshed on upgrade).
    pub motion: MotionSpec,
    /// Phase 89: timed buffs (auras), in application order.
    pub buffs: Vec<ActiveBuff>,
    /// Phase 89: ticks charged towards the queued teleport.
    pub teleport_progress: u32,
    /// SEB-54 (Phase 97 leftover): paid-for charge below one tick, in millionths
    /// (partial teleport payments in a stall accumulate here).
    pub teleport_frac: i64,
    /// SEB-7 (Phase 31 leftover): capture work done on this unit (work units, at
    /// the capturers' build rates); transfers at the type's `build_work`.
    pub capture_progress: i64,
    /// Phase 89: shield timing of the active shield (blueprint or enhancement).
    pub shield_timing: ShieldTiming,
    /// Phase 89: ticks until shield regeneration resumes after a hit.
    pub shield_regen_wait: u32,
    /// Phase 89: the running recharge refills the shield (collapse) rather than keeping its
    /// health (energy stall).
    pub shield_refill: bool,
    /// Phase 98: formation this unit marches in (0 = none; see [`crate::formation`]).
    pub formation: u32,
    /// Phase 190 (rules 35): facing (unit vector x `SCALE`) of the last formation block this
    /// unit was given a slot in; a group re-ordered within its own block keeps it.
    pub block_facing: Option<(i64, i64)>,
    /// Phase 98: the end of the current path is the nearest reachable stand-in for an
    /// unreachable `path_goal`.
    path_snap: Option<(i64, i64)>,
    /// Phase 98: (factory) units rolled off so far — spreads them around the rally point.
    rolloff_n: u32,
    /// Phase 99: script-set invulnerability (`SetCanTakeDamage(false)` / `SetCanBeKilled(false)`).
    pub invulnerable: bool,
    /// Phase 99: suppress wreckage on death (e.g. survival auto-reclaim override).
    pub no_wreck: bool,
    /// Phase 124: root / biomass / mutation state.
    pub lay: UnitLayers,
    /// Phase 125: salvage hold, deploy/anchor, hardpoint and scrapyard state.
    pub salv: UnitSalvage,
}

impl Unit {
    /// Next point of the current path (world units); read by the drawn facing only.
    pub(crate) fn next_waypoint(&self) -> Option<(i64, i64)> {
        self.path.front().copied()
    }

    /// Phase 101b (mission traces): the unit that hit this one last.
    pub fn last_hit_by_unit(&self) -> Option<UnitId> {
        self.last_hit_by_unit
    }

    #[allow(dead_code)]
    pub fn is_idle(&self) -> bool {
        self.orders.is_empty() && self.build.is_none() && self.production.is_empty()
    }

    /// Phase 59: true for stationary structures (excludes mobile sonars which carry `Role::Radar`
    /// for construction/intel grouping yet move across water).
    pub fn is_immobile_structure(&self) -> bool {
        self.role.is_structure() && self.speed == 0
    }

    /// Whether army `army` may target this unit (not aboard a transport, and not cloaked
    /// unless revealed by `army`'s or its allies' omni sensors).
    pub fn targetable_by(&self, army: ArmyId) -> bool {
        !self.untargetable && self.carried_by.is_none() && (!self.cloaked || (self.omni_mask >> (army & 15)) & 1 == 1)
    }

    /// Phase 60: this unit's axis-aligned rectangular footprint/skirt box.
    pub fn footprint_box(&self) -> RectBox {
        RectBox::from_center(self.pos.x, self.pos.y, self.half_extents)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wreck {
    pub id: UnitId,
    pub type_id: String,
    pub pos: Vec2,
    pub mass_left: i64,
}

#[derive(Debug, Clone, Copy)]
struct UnitSpatialSnap {
    id: UnitId,
    army: ArmyId,
    team: u8,
    domain: NavDomain,
    x: i64,
    y: i64,
    radius: i64,
    hx: i64,
    hz: i64,
    speed: i64,
    is_struct: bool,
    /// Phase 28: wall sections are only auto-targeted when nothing else is in range.
    is_wall: bool,
    /// Phase 29: hit-box height (milli) for direct-fire collisions.
    height: i64,
    /// Phase 33: orbital satellites are never acquired as targets.
    untargetable: bool,
    can_fire_aa: bool,
    can_fire_surface: bool,
    /// Phase 97: every surface weapon is a torpedo (acquires naval targets only).
    surface_naval_only: bool,
    max_range: i64,
    /// Phase 193: smallest weapon `MinRadius` (0 when any weapon has none).
    min_range: i64,
    /// Phase 18: cloaked, and the armies whose omni reveals it.
    cloaked: bool,
    omni_mask: u16,
    /// Rules 54 (SEB-139): radar-stealthed (no radar / sonar blip).
    radar_stealth: bool,
    /// Phase 98: moved last tick, and that tick's displacement (crowd yielding / sidestep).
    moving: bool,
    vel: (i64, i64),
    /// SEB-11: [`Catalog::type_index`] of this unit's type (`u32::MAX` when unknown).
    type_idx: u32,
    /// SEB-11: this unit's acquisition priority list ([`Catalog::target_priority_lists`]
    /// index, `u32::MAX` when none).
    tpl: u32,
}

/// Rules 57 (issue #61): largest extents in the current spatial snapshot. The grid files a unit
/// under its centre, so a search for everything whose *body* is within `r` has to look `r` plus
/// the largest body away; a fixed margin missed large ships depending on where they stood in
/// the grid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SnapReach {
    /// Largest radius of any unit or structure.
    any: i64,
    /// Largest radius of a land or naval unit that is not a structure.
    surface_unit: i64,
    /// Largest radius of an aircraft.
    air: i64,
    /// Largest anti-air hit sphere of an aircraft (radius or half its height).
    air_hit: i64,
    /// Largest half extent of a structure's footprint.
    footprint: i64,
}

impl SnapReach {
    fn of(snaps: &[UnitSpatialSnap]) -> Self {
        let mut m = Self::default();
        for s in snaps {
            m.any = m.any.max(s.radius);
            if s.is_struct {
                m.footprint = m.footprint.max(s.hx).max(s.hz);
            } else if s.domain != NavDomain::Air {
                m.surface_unit = m.surface_unit.max(s.radius);
            }
            if s.domain == NavDomain::Air {
                m.air = m.air.max(s.radius);
                m.air_hit = m.air_hit.max(s.radius).max(s.height / 2);
            }
        }
        m
    }

    /// Largest radius of the movers that crowd each other in one layer (air or surface).
    fn movers(&self, air: bool) -> i64 {
        if air { self.air } else { self.surface_unit }
    }
}

impl UnitSpatialSnap {
    /// Phase 18: cloak blocks automatic target acquisition unless omni reveals it. Rules 54:
    /// acquisition also needs intel ([`intel_gate::IntelOracle::has`], asked last).
    fn hidden_from(&self, army: ArmyId) -> bool {
        self.untargetable || (self.cloaked && (self.omni_mask >> (army & 15)) & 1 == 0)
    }
}

/// What kind of shot a [`Projectile`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShellClass {
    /// A shell, bolt or bomb.
    #[default]
    Plain,
    /// An Overcharge shot: flies flat and hits with [`DamageKind::Overcharge`].
    Overcharge,
    /// A tactical missile (missile defences intercept it).
    Missile,
    /// A strategic missile. It is a missile too ([`Projectile::is_missile`]).
    Nuke,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projectile {
    pub id: u32,
    pub army: ArmyId,
    pub start: Vec2,
    pub pos: Vec2,
    pub target: Vec2,
    pub speed: i64,
    pub damage: i64,
    pub splash_radius: i64,
    pub arc_height: i64,
    pub ticks_lived: u32,
    pub total_ticks: u32,
    /// What was fired ([`ShellClass`]); it sets the flight time, the arc and who intercepts it.
    pub class: ShellClass,
    pub target_air: bool,
    /// Phase 29: straight-flying single-target direct-fire shell.
    pub direct: bool,
    /// Phase 29: firing unit (excluded from collisions; 0 = none).
    pub shooter: UnitId,
    /// Phase 29: current / start / aim height (milli) of a direct shell.
    pub z: i64,
    pub start_z: i64,
    pub target_z: i64,
    /// Phase 33: EMP stun (ticks, radius) applied around the impact point.
    pub stun_ticks: u32,
    pub stun_radius: i64,
    /// Phase 126: strategic EMP missile collapses enemy shields in `stun_radius` (Cascade Silo).
    pub emp_shield_break: bool,
    /// Phase 125: scrap wreck mass dropped on impact (0 = none; Junk Bomber / Dirty Bomb).
    pub wreck_mass: i64,
    /// Phase 152: FA `DamageType` of the shell (armour multiplier, impact cue).
    pub kind: DamageKind,
    /// Phase 152: a strategic missile's outer ring `(damage, radius)` (0 = none).
    pub outer: (i64, i64),
    /// Phase 193: fragments, homing and stun filter.
    pub shell: ShellExtra,
    /// Phase 208: blueprint slot of the weapon that fired it ([`NO_BP_SLOT`] = unknown, e.g.
    /// fragments). Presentation record only: the sim never reads it and it is not hashed.
    pub weapon_slot: u8,
    /// Phase 259 (rules 44): a falling bomb's height above the ground under the bomber when
    /// it was released (milli); 0 for every other projectile. A bomb flies its `start` →
    /// `target` ground line at the bomber's speed for `total_ticks` (the fall time) and
    /// bursts there; the renderer draws it falling from this height.
    pub drop_alt: i64,
    /// SEB-9: a `TORPEDO`-category projectile (torpedo defenses intercept these).
    pub is_torpedo: bool,
}

impl Projectile {
    pub fn is_overcharge(&self) -> bool {
        self.class == ShellClass::Overcharge
    }

    /// A tactical or strategic missile.
    pub fn is_missile(&self) -> bool {
        matches!(self.class, ShellClass::Missile | ShellClass::Nuke)
    }

    pub fn is_nuke(&self) -> bool {
        self.class == ShellClass::Nuke
    }
}

/// Issue #40: items from which a pure per-item pass goes to the worker pool.
const PAR_MIN: usize = 128;

/// Issue #40: how a formation follower gets to its moving slot this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowerLeg {
    /// The straight line is open.
    Straight,
    /// It stands on a blocked cell.
    OffGrid,
    /// Something blocks the straight line.
    Blocked,
}

/// Issue #40: the parts of a flying direct shell its collision scan reads; points are
/// `(x, y, height)`.
struct ShellFlight {
    army: ArmyId,
    team: u8,
    shooter: UnitId,
    pos: (i64, i64, i64),
    start: (i64, i64, i64),
    target: (i64, i64, i64),
    ticks_lived: u32,
    total_ticks: u32,
}

/// Issue #40: what a collision scan reads of the world; fixed for the whole projectile step.
struct ShellWorld {
    terrain: Arc<HeightField>,
    spatial: Arc<SpatialGrid>,
    snap: Arc<Vec<UnitSpatialSnap>>,
    /// [`SnapReach::any`].
    reach: i64,
    alliances: Option<[[u8; MAX_ARMIES]; MAX_ARMIES]>,
}

/// Issue #40: one tick of a direct shell's flight.
struct ShellScan {
    /// Its age after this tick, and whether that is the end of its flight.
    t1: u32,
    last: bool,
    /// Where it gets to when nothing stops it.
    b: (i64, i64, i64),
    /// First terrain contact: `(1/1000 of the way, point)`.
    ground: Option<(i128, (i64, i64, i64))>,
    /// Bodies on the way as `(1/1000 of the way, id)`, nearest first.
    hits: Vec<(i128, UnitId)>,
}

/// Phase 193 (rules 35): what an artillery shell or tactical missile carries beyond the
/// Phase 29 projectile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShellExtra {
    /// Fragments the shell splits into (0 = one impact); see [`ArtySpec::fragments`].
    pub fragments: u8,
    pub fragment_center: bool,
    /// Ring radius (milli) of the dispersed fragments.
    pub fragment_ring: i64,
    /// Seed of the fragment pattern.
    pub fragment_seed: u64,
    /// Unit a tracking missile follows (0 = none).
    pub homing: UnitId,
    /// The stun's [`FireModel::stun_tiers`] filter.
    pub stun_tiers: u8,
    /// SEB-46: the stun's [`FireModel::stun_disallow`] filter.
    pub stun_disallow: u8,
    /// Rules 52: an anti-air projectile flying with its own velocity (`yaw`, `pitch` in mrad,
    /// `speed` per tick up to `vmax`, +`accel` each tick) instead of along the Phase 29 line.
    /// It steers onto [`ShellExtra::homing`] at up to `turn` mrad per tick when `turn > 0`.
    pub aa: bool,
    pub yaw: i64,
    pub pitch: i64,
    pub speed: i64,
    pub accel: i64,
    pub vmax: i64,
    pub turn: i64,
}

/// Phase 152: FA `DamageType` of a hit — the keys of `lua/armordefinition.lua`
/// (`Normal`, `Overcharge`, `Deathnuke`, `EMP`). Armour scales it in
/// [`Skirmish::apply_shield_and_damage_kind`] ([`ArmorClass::multiplier_ppm`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DamageKind {
    #[default]
    Normal,
    Overcharge,
    Deathnuke,
    Emp,
}

impl DamageKind {
    /// Blueprint `DamageType` string (unknown types deal plain damage).
    pub fn from_fa(s: &str) -> Self {
        match s {
            "Overcharge" => DamageKind::Overcharge,
            "Deathnuke" => DamageKind::Deathnuke,
            "EMP" => DamageKind::Emp,
            _ => DamageKind::Normal,
        }
    }
}

/// Phase 152: blueprint `Defense.ArmorType` (FA `lua/armordefinition.lua`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArmorClass {
    #[default]
    Normal,
    Commander,
    Structure,
    Experimental,
}

impl ArmorClass {
    pub fn from_fa(s: &str) -> Self {
        match s {
            "Commander" => ArmorClass::Commander,
            "Structure" => ArmorClass::Structure,
            "Experimental" => ArmorClass::Experimental,
            _ => ArmorClass::Normal,
        }
    }

    /// Damage multiplier (parts per million) of `kind` against this armour, straight from
    /// FA `lua/armordefinition.lua`: `Commander` — `Overcharge 0.033333`, `Deathnuke 0.05`;
    /// `Structure` — `Overcharge 0.066666`, `Deathnuke 0.01`; every type an armour does not
    /// list deals full damage (`Experimental` only lists `ExperimentalFootfall 0.0`, which
    /// farust does not simulate).
    pub fn multiplier_ppm(self, kind: DamageKind) -> i64 {
        match (self, kind) {
            (ArmorClass::Commander, DamageKind::Overcharge) => 33_333,
            (ArmorClass::Commander, DamageKind::Deathnuke) => 50_000,
            (ArmorClass::Structure, DamageKind::Overcharge) => 66_666,
            (ArmorClass::Structure, DamageKind::Deathnuke) => 10_000,
            _ => 1_000_000,
        }
    }
}

/// Phase 152: surface an impact landed on (FA impact layers; presentation only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImpactLayer {
    #[default]
    Land,
    Water,
    Air,
    Shield,
}

/// Visual/audio telemetry emitted during simulation ticks (excluded from `state_hash()`).
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum SimEvent {
    WeaponFired {
        from: (i64, i64, i64),
        to: (i64, i64, i64),
        army: ArmyId,
        heavy: bool,
        anti_air: bool,
    },
    /// Phase 152: `army` that dealt it, FA `DamageType` and the surface it landed on (the
    /// presentation picks per-type / per-layer impact cues from them).
    Explosion {
        pos: (i64, i64, i64),
        radius: i64,
        is_nuke: bool,
        army: ArmyId,
        kind: DamageKind,
        layer: ImpactLayer,
    },
    AcuDied {
        pos: (i64, i64, i64),
        army: ArmyId,
    },
    BuildSpark {
        pos: (i64, i64, i64),
        army: ArmyId,
    },
    ShieldHit {
        pos: (i64, i64, i64),
        army: ArmyId,
    },
    /// Phase 152: `army` and the launching unit (per-faction launch cues).
    MissileLaunched {
        pos: (i64, i64, i64),
        is_nuke: bool,
        army: ArmyId,
        source: UnitId,
    },
    MissileIntercepted {
        pos: (i64, i64, i64),
    },
    UpgradeComplete {
        pos: (i64, i64, i64),
        army: ArmyId,
    },
    /// Phase 197: an economy building reached economy `rank` (rank option on).
    EcoRankUp {
        pos: (i64, i64, i64),
        army: ArmyId,
        rank: u8,
    },
    /// Phase 89: a unit warped from `from` to `to`.
    Teleported {
        from: (i64, i64, i64),
        to: (i64, i64, i64),
        army: ArmyId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Army {
    pub id: ArmyId,
    pub name: String,
    pub faction: usize,
    pub team: u8,
    pub mass: i64,
    pub energy: i64,
    pub mass_cap: i64,
    pub energy_cap: i64,
    /// Income of the last tick (milli per tick).
    pub income_mass: i64,
    pub income_energy: i64,
    pub start: (i64, i64),
    pub defeated: bool,
    pub units_built: u32,
    pub units_lost: u32,
    pub kills: u32,
    pub damage_dealt: i64,
    /// Phase 197 telemetry (hashed only with the rank option on): cumulative resources
    /// credited by economy rank bonuses (milli).
    pub eco_rank_gain_mass: i64,
    pub eco_rank_gain_energy: i64,
    /// Phase 125 telemetry (not hashed): cumulative mass from passive income vs reclaim/salvage (milli).
    pub mass_from_income: i64,
    pub mass_from_reclaim: i64,
    /// Phase 125 telemetry (not hashed): `[hardpoint swaps, deploys / anchors, scrapyard
    /// rebuilds, hold-carriers lost with cargo]` completed by this army.
    pub salvage_events: [u32; 4],
    /// Phase 152: this tick's resource efficiency in ppm (FA `GetResourceConsumed()`: every
    /// consumer gets the same fraction of its request, `stored / requested`, capped at 1).
    pub eff_mass_ppm: i64,
    pub eff_energy_ppm: i64,
    /// Phase 152: full requests of every consumer this tick (milli); next tick's efficiency.
    pub req_mass: i64,
    pub req_energy: i64,
}

/// Phase 152: one whole efficiency (ppm).
pub const EFF_FULL: i64 = 1_000_000;

impl Army {
    /// Phase 152: pays a consumer's request `(need_m, need_e)` for this tick at the army's
    /// efficiency — the same fraction for every consumer, as FA's economy does
    /// (`GetResourceConsumed()`; a unit asking for both resources gets the smaller one) —
    /// records the full request for the next tick's efficiency and returns the fraction
    /// paid (ppm). Never takes more than is stored.
    pub fn draw(&mut self, need_m: i64, need_e: i64) -> i64 {
        let (need_m, need_e) = (need_m.max(0), need_e.max(0));
        self.req_mass += need_m;
        self.req_energy += need_e;
        let mut f = EFF_FULL;
        for (need, eff, have) in [(need_m, self.eff_mass_ppm, self.mass), (need_e, self.eff_energy_ppm, self.energy)] {
            if need > 0 {
                f = f.min(eff).min(((have.max(0) as i128 * EFF_FULL as i128) / need as i128) as i64);
            }
        }
        let f = f.max(0);
        self.mass -= ((need_m as i128 * f as i128) / EFF_FULL as i128) as i64;
        self.energy -= ((need_e as i128 * f as i128) / EFF_FULL as i128) as i64;
        f
    }

    /// Phase 152: sets this tick's efficiency from what is stored against last tick's
    /// requests and starts a new request tally.
    fn open_economy_tick(&mut self) {
        let eff = |have: i64, req: i64| -> i64 {
            if req <= 0 {
                EFF_FULL
            } else {
                ((have.max(0) as i128 * EFF_FULL as i128) / req as i128).min(EFF_FULL as i128) as i64
            }
        };
        self.eff_mass_ppm = eff(self.mass, self.req_mass);
        self.eff_energy_ppm = eff(self.energy, self.req_energy);
        self.req_mass = 0;
        self.req_energy = 0;
    }
}

/// Phase 152: one tick of a construction project paid through [`Army::draw`] (build
/// adjacency multipliers in ppm); partial payment gives partial progress.
fn project_draw(a: &mut Army, p: &mut ConstructionProject, mass_ppm: i64, energy_ppm: i64) -> bool {
    let (cm, ce) = p.cost_per_step_scaled(mass_ppm, energy_ppm);
    let f = if cm <= 0 && ce <= 0 { EFF_FULL } else { a.draw(cm, ce) };
    // Work below one unit carries over, so a deep stall still makes (slow) progress.
    let work = p.build_rate as i128 * f as i128 + p.progress_frac as i128;
    p.progress += (work / EFF_FULL as i128) as i64;
    p.progress_frac = (work % EFF_FULL as i128) as i64;
    p.progress >= p.work_total
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameResult {
    Victory(ArmyId),
    Draw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmySetup {
    pub name: String,
    pub faction: usize,
    pub start: (i64, i64),
    pub team: u8,
}

/// Phase 34: a reclaimable map prop (tree, rock, log) from the `.scmap` prop list with its
/// blueprint's `ReclaimMassMax` / `ReclaimEnergyMax`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapProp {
    pub pos: (i64, i64),
    pub mass: i64,
    pub energy: i64,
    /// Original `.scmap` position bits (x, z) so the renderer can hide reclaimed props.
    pub src_xz: (u32, u32),
}

/// Phase 34: what a reclaim order is eating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReclaimKind {
    Wreck,
    Prop,
    Unit,
}

/// Phase 36: idle land units this close to a ferry's pick-up point board it.
pub const FERRY_RADIUS: i64 = 12 * SCALE;

/// Phase 34: snap radius for prop reclaim orders.
pub const PROP_SNAP: i64 = 3 * SCALE;

/// Map-derived context shared by headless runs, the AI and the viewer.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct MapContext {
    pub map_id: String,
    pub map_name: String,
    pub scmap: ScMap,
    pub grid: PathGrid,
    pub naval_grid: PathGrid,
    pub amphib_grid: PathGrid,
    pub size: (i64, i64),
    /// Start spots in milli-units, indexed like `ARMY_1..ARMY_n`.
    pub starts: Vec<(String, (i64, i64))>,
    /// Land mass markers in milli-units.
    pub mass_points: Vec<(i64, i64)>,
    /// Hydrocarbon markers in milli-units.
    pub hydro_points: Vec<(i64, i64)>,
    pub has_water: bool,
    /// Phase 34: reclaimable props (empty when their blueprints cannot be read).
    pub props: Vec<MapProp>,
    /// Phase 49: all named markers `(x, z)` in milli-units from `_save.lua`.
    pub markers: BTreeMap<String, (i64, i64)>,
    /// Phase 49: named rectangular areas `(x0, z0, x1, z1)` in milli-units from `_save.lua`.
    pub areas: BTreeMap<String, (i64, i64, i64, i64)>,
    /// Phase 99: map-script metadata & file paths (`None` for synthetic test maps).
    pub script_info: Option<scenario::MapScriptInfo>,
}

impl MapContext {
    /// Phase 49: looks up a named marker (exact, then ASCII case-insensitive).
    pub fn marker(&self, name: &str) -> Option<(i64, i64)> {
        self.markers
            .get(name)
            .copied()
            .or_else(|| self.markers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, &v)| v))
    }

    /// Phase 49: looks up a named area rectangle `(x0, z0, x1, z1)` in milli-units.
    pub fn area(&self, name: &str) -> Option<(i64, i64, i64, i64)> {
        self.areas
            .get(name)
            .copied()
            .or_else(|| self.areas.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, &v)| v))
    }
    /// Phase 34: reclaimable props of `scmap`, values from the prop blueprints in `env.scd`
    /// (case-insensitive paths, cached per blueprint).
    pub fn load_props(game_dir: &Path, scmap: &ScMap) -> Vec<MapProp> {
        let Some(tt) = scmap.terrain_textures.as_ref() else {
            return Vec::new();
        };
        let env = scd::gamedata_dir(game_dir).join("env.scd");
        let mut values: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let mut out = Vec::new();
        for p in &tt.props {
            let key = p.blueprint_path.trim().trim_start_matches('/').replace('\\', "/").to_ascii_lowercase();
            let (mass, energy) = *values.entry(key.clone()).or_insert_with(|| {
                scd::read_scd_file_ci(&env, &key)
                    .ok()
                    .and_then(|(_, b)| {
                        blueprint::parse_any_blueprint(&String::from_utf8_lossy(&b)).ok().map(|(_, v)| v)
                    })
                    .and_then(|root| {
                        let e = root.get("Economy")?;
                        Some((
                            q(e.get_f64("ReclaimMassMax").unwrap_or(0.0).max(0.0)),
                            q(e.get_f64("ReclaimEnergyMax").unwrap_or(0.0).max(0.0)),
                        ))
                    })
                    .unwrap_or((0, 0))
            });
            if mass > 0 || energy > 0 {
                out.push(MapProp {
                    pos: (q(p.position[0] as f64), q(p.position[2] as f64)),
                    mass,
                    energy,
                    src_xz: (p.position[0].to_bits(), p.position[2].to_bits()),
                });
            }
        }
        out
    }

    pub fn load(game_dir: &Path, map: &str) -> Result<Self, String> {
        let files = scenario::find_map(game_dir, map)?;
        Self::load_files(game_dir, &files)
    }

    /// Phase 88: loads the map a lockstep handshake names — the folder the map sync found or
    /// downloaded (`hs.map_dir`, matching `hs.map_hash`) when set, else by id.
    pub fn load_for_handshake(game_dir: &Path, hs: &crate::net::Handshake) -> Result<Self, String> {
        match &hs.map_dir {
            Some(dir) => {
                let files = scenario::map_files_from_dir(&hs.map_id, dir, game_dir, scenario::MapSource::Synced)?
                    .ok_or_else(|| format!("map folder {} has no _scenario.lua", dir.display()))?;
                Self::load_files(game_dir, &files)
            }
            // A rejoin / relay handshake carries no folder: look the hash up locally.
            None => match hs.map_identity().and_then(|w| {
                crate::map_pack::find_or_generate_local_map(game_dir, &crate::map_pack::synced_maps_dir(), &w)
            }) {
                Some(dir) => {
                    let mut h = hs.clone();
                    h.map_dir = Some(dir);
                    Self::load_for_handshake(game_dir, &h)
                }
                None => Self::load(game_dir, &hs.map_id),
            },
        }
    }

    /// Phase 88: loads a discovered map.
    pub fn load_files(game_dir: &Path, files: &scenario::MapFiles) -> Result<Self, String> {
        let meta = scenario::parse_scenario_file(&files.scenario_path, &files.id)?;
        let save = files.save_path.as_deref().ok_or_else(|| format!("map '{}' has no _save.lua", files.id))?;
        let markers = scenario::parse_save_markers_file(save, &meta.armies)?;
        let scmap_path = files.scmap_path.as_deref().ok_or_else(|| format!("map '{}' has no .scmap", files.id))?;
        let scmap = ScMap::parse_file(scmap_path)?;
        let (grid, naval_grid, amphib_grid) = flowfield::build_domain_grids(&scmap, GRID_STEP, GRID_MAX_SLOPE_MILLI);
        let q = |v: f32| (v as f64 * SCALE as f64).round() as i64;
        let starts = markers
            .start_spots
            .iter()
            .map(|m| (m.name.clone(), (q(m.position[0]), q(m.position[2]))))
            .collect::<Vec<_>>();
        let is_campaign = meta.scenario_type.eq_ignore_ascii_case("campaign")
            || meta.scenario_type.eq_ignore_ascii_case("campaign_coop");
        if starts.len() < 2 && !is_campaign {
            return Err(format!("map '{}' has fewer than 2 start spots", files.id));
        }
        let mdata = scenario::parse_save_mission_data_file(save).unwrap_or_default();
        let named_markers = mdata.markers.into_iter().map(|(k, p)| (k, (q(p[0]), q(p[2])))).collect();
        let areas = mdata.areas.into_iter().map(|(k, r)| (k, (q(r[0]), q(r[1]), q(r[2]), q(r[3])))).collect();
        let water = scmap.water.has_water.then_some(scmap.water.elevation);
        let mass_points = markers
            .mass_points
            .iter()
            .filter(|m| water.is_none_or(|w| m.position[1] > w))
            .map(|m| (q(m.position[0]), q(m.position[2])))
            .collect();
        let hydro_points = markers
            .hydro_points
            .iter()
            .filter(|m| water.is_none_or(|w| m.position[1] > w))
            .map(|m| (q(m.position[0]), q(m.position[2])))
            .collect();
        let has_water =
            scmap.water.has_water && naval_grid.blocked_count() < (naval_grid.width * naval_grid.height) as usize;
        let size = (q(scmap.map_width), q(scmap.map_height));
        let props = Self::load_props(game_dir, &scmap);
        let script_info = Some(scenario::MapScriptInfo {
            map_dir: files.dir.clone(),
            game_dir: game_dir.to_path_buf(),
            scenario_path: files.scenario_path.clone(),
            save_path: files.save_path.clone(),
            script_path: files.script_path.clone(),
            scenario_type: meta.scenario_type.clone(),
            extra_armies: meta.extra_armies.clone(),
            adaptive_map: meta.adaptive_map,
        });
        Ok(Self {
            map_id: files.id.clone(),
            map_name: meta.name.clone(),
            scmap,
            grid,
            naval_grid,
            amphib_grid,
            size,
            starts,
            mass_points,
            hydro_points,
            has_water,
            props,
            markers: named_markers,
            areas,
            script_info,
        })
    }
}

/// Deterministic multi-army skirmish world.
#[derive(Debug, Clone)]
pub struct Skirmish {
    tick: u64,
    seed: u64,
    rng: u64,
    /// Phase 193 (balance-parity bench only): artillery lands on its aim point (no
    /// `FiringRandomness` disc), so the Phase 97 fire-cycle rows measure cycle × damage.
    /// Phase 259: a held bomber's strings fall on its target.
    bench_exact_aim: bool,
    /// SEB-9 (balance-parity DPS/TTK only): no interception, so the rows measure
    /// cycle × damage (interception has its own sim tests).
    bench_no_intercept: bool,
    next_id: UnitId,
    next_project: u64,
    next_projectile_id: u32,
    armies: Vec<Army>,
    units: UnitMap,
    wrecks: BTreeMap<UnitId, Wreck>,
    projectiles: BTreeMap<u32, Projectile>,
    grid: Arc<PathGrid>,
    naval_grid: Arc<PathGrid>,
    amphib_grid: Arc<PathGrid>,
    /// Phase 28: terrain-only land / amphibious grids; live walls are stamped on top of
    /// these into `grid` / `amphib_grid` by [`Skirmish::sync_walls`].
    base_grid: Arc<PathGrid>,
    base_amphib: Arc<PathGrid>,
    base_naval: Arc<PathGrid>,
    /// Phase 98: hover grid (water surface open) and its terrain-only base.
    hover_grid: Arc<PathGrid>,
    base_hover: Arc<PathGrid>,
    /// Phase 98: region graphs of the four layer grids (indexed by [`NavLayer`]), built lazily
    /// after every grid change.
    hier: [Option<Arc<NavHierarchy>>; 4],
    /// Phase 98: live formations by id, and the next id.
    formations: BTreeMap<u32, Formation>,
    next_formation: u32,
    /// Phase 28/29: live structures (walls and, since Phase 29, every structure) per
    /// land-grid cell (row-major, `base_grid` layout).
    wall_cells: Vec<u16>,
    /// Phase 190: cells touched by a live `Role::Wall` section (same layout as `wall_cells`).
    wall_flags: Vec<bool>,
    walls_dirty: bool,
    /// Phase 190 (rules 35): FA `Footprint` boxes of live immobile structures and of active
    /// construction sites (ascending unit / builder id), rebuilt with the wall overlay. Ground
    /// units never stand inside one ([`Skirmish::resolve_footprints`]).
    obstacles: Vec<RectBox>,
    /// Phase 190: the structure (or, for a site, the builder) each obstacle belongs to.
    obstacle_owner: Vec<UnitId>,
    /// Phase 190: obstacle indices per land-grid cell their box (plus [`FOOTPRINT_CLEARANCE`])
    /// touches.
    obstacle_cells: BTreeMap<u32, Vec<u32>>,
    /// Phase 190: active construction sites `(builder, type, x, z)` the overlay was built from.
    site_keys: Vec<(UnitId, String, i64, i64)>,
    /// Set when any structure spawns, upgrades, dies, is reclaimed, moves, or changes army.
    adjacency_dirty: bool,
    /// Fast-path flag: true while any unit has a weapon with `energy_debt > 0`.
    weapon_charge_active: bool,
    /// Phase 29: integer terrain heights (flat on synthetic maps).
    terrain: Arc<HeightField>,
    /// Phase 34: reclaimable map props still standing (key = index in the map's list).
    props: props::PropField,
    /// Phase 34: `.scmap` position bits of props reclaimed so far (render hides them).
    /// SEB-10: weapon-destroyed props join the list too (their instances hide; the
    /// render fells / burns the trees among them from `props_destroyed`).
    props_gone: Vec<(u32, u32)>,
    /// SEB-10 (Phase 34 leftover): sim positions of props destroyed by weapons, in
    /// destruction order (render fells / burns the trees there; the instances hide
    /// via `props_gone` like reclaimed ones).
    props_destroyed: Vec<(i64, i64)>,
    /// Phase 48: running mission script (triggers evaluated after every tick's cleanup).
    mission: Option<Box<crate::mission::MissionRuntime>>,
    /// Phase 67: mission playable area `(x0, z0, x1, z1)` (`None` = whole map; hashed when set).
    playable: Option<(i64, i64, i64, i64)>,
    /// Phase 67: true while the mission script applies its actions (not restricted by `playable`).
    scripting: bool,
    /// Phase 71: per-army economy of mission base managers `[mass/tick, energy/tick, mass cap,
    /// energy cap, build rate %]` (empty unless a mission declares bases; hashed when set).
    mission_eco: Vec<[i64; 5]>,
    /// Phase 53: recent map pings `(tick, army, kind, position)`, oldest first (≤ 32).
    pings: VecDeque<(u64, ArmyId, u8, (i64, i64))>,
    /// Phase 195: team resource shares (percent of gross income per ally), flows and totals.
    team_shares: team_share::TeamShares,
    flow_cache: FlowFieldCache,
    /// Phase 98: corridor flow fields of formations `(formation, layer)` (derived, unhashed).
    group_fields: BTreeMap<(u32, NavLayer), Arc<flowfield::FlowField>>,
    spatial: Arc<SpatialGrid>,
    spatial_snap: Arc<Vec<UnitSpatialSnap>>,
    /// Rules 57: how far units of `spatial_snap` reach past their centres (search margins).
    snap_reach: SnapReach,
    /// Rules 54 (SEB-139): who has intel on each `spatial_snap` entry.
    intel_oracle: Arc<intel_gate::IntelOracle>,
    /// SEB-11: `[list][type]` first-match priority classes, shared with Pass A workers.
    target_priority_classes: Arc<Vec<Vec<u8>>>,
    pool: Option<Arc<WorkerPool>>,
    size: (i64, i64),
    mass_points: Vec<(i64, i64)>,
    mass_claims: Vec<Option<UnitId>>,
    hydro_points: Vec<(i64, i64)>,
    hydro_claims: Vec<Option<UnitId>>,
    pending: Vec<(ArmyId, Command)>,
    events: Vec<SimEvent>,
    /// Independent copy of `events` for the audio engine (so VFX and audio can both drain).
    audio_events: Vec<SimEvent>,
    catalog: Catalog,
    shots_fired: u64,
    kills: u64,
    /// Phase 80 stat (never hashed, not saved): naval units destroyed by enemy naval units
    /// (ship-vs-ship kills) and naval units destroyed by anything.
    naval_kills: u64,
    naval_lost: u64,
    paths_solved: u64,
    commands_applied: u64,
    commands_rejected: u64,
    /// Phase 203 diagnostics (never hashed, not saved): `Command::Build` orders refused
    /// because the builder may not start that structure ([`Skirmish::may_build`]), by
    /// (army, structure type).
    build_rule_refusals: BTreeMap<(ArmyId, String), u64>,
    /// Phase 38: (tick, army) of recently applied commands, for the observer APM readout.
    /// Presentation only: never hashed, trimmed to the last [`APM_WINDOW_TICKS`].
    apm_log: VecDeque<(u64, ArmyId)>,
    result: Option<GameResult>,
    /// Phase 18 game options (victory condition, unit cap).
    options: GameOptions,
    /// Phase 103: rules of the game mode (`None` = plain skirmish / victory-only mode).
    mode: Option<Box<crate::game_mode::ModeRuntime>>,
    /// Phase 99: sandboxed deterministic Lua map-script runtime (`None` on stock/unscripted maps).
    map_script: Option<Box<crate::map_script::MapScriptRuntime>>,
    /// Phase 99: optional pairwise diplomatic matrix (`ALLIANCE_*`), `None` outside scripted maps.
    alliances: Option<[[u8; MAX_ARMIES]; MAX_ARMIES]>,
    /// Phase 99: per-army build restrictions added by map scripts (`AddBuildRestriction`).
    build_restrictions: BTreeMap<ArmyId, std::collections::BTreeSet<String>>,
    /// Phase 99: bitmask of armies exempt from unit cap (`SetIgnoreArmyUnitCap`).
    script_ignore_unit_cap: u16,
    /// Phase 99: per-army unit cap overrides (`SetArmyUnitCap`).
    script_army_caps: BTreeMap<ArmyId, u32>,
    /// Phase 99: units that died during the current tick's `step_cleanup` (consumed by `map_script`).
    script_unit_deaths: Vec<ScriptUnitDeath>,
    /// Phase 124: faction layer grids (`None` until a layered unit / faction is in play).
    layers: Option<Box<LayerState>>,
    /// Phase 125: salvage / deploy / hardpoint pass active (false for FA & Bloom games).
    salvage_active: bool,
    /// Rules 54 (SEB-139): armies (bit = army id) with intel on every unit, for measuring
    /// harnesses only (weapon parity duels measure weapons, not scouting). No game, replay,
    /// save or command sets it; hashed only when set.
    full_intel: u16,
}

/// Phase 38: rolling window of the observer APM readout (one minute).
pub const APM_WINDOW_TICKS: u64 = 60 * TICK_HZ;

/// Integer square root (floor) for non-negative `i128`.
/// Phase 89: ACU Overcharge range — FA scripts re-range Overcharge with the primary gun's
/// range enhancements (`ChangeMaxRadius` on both), so it is never below the gun.
fn overcharge_range(u: &Unit) -> i64 {
    u.weapons.first().map(|w| isqrt(w.range_sq)).unwrap_or(0).max(OVERCHARGE_RANGE)
}

/// Phase 193: SplitMix64 step (per-shot randomness, independent of the world RNG).
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Phase 193: the randomness state of shot `projectile_id` in a game with `seed`.
fn shot_rng(seed: u64, projectile_id: u32) -> u64 {
    let mut s = seed ^ (u64::from(projectile_id).wrapping_mul(0xD6E8_FEB8_6659_FD93));
    splitmix(&mut s);
    s
}

/// Phase 193: a uniform point in the disc of radius `r` (milli; rejection sampling, integer).
fn rand_in_disc(rng: &mut u64, r: i64) -> (i64, i64) {
    if r <= 0 {
        return (0, 0);
    }
    let span = (2 * r + 1) as u64;
    for _ in 0..16 {
        let x = (splitmix(rng) % span) as i64 - r;
        let y = (splitmix(rng) % span) as i64 - r;
        if i128::from(x) * i128::from(x) + i128::from(y) * i128::from(y) <= i128::from(r) * i128::from(r) {
            return (x, y);
        }
    }
    (0, 0)
}

pub fn isqrt(v: i128) -> i64 {
    if v <= 0 {
        return 0;
    }
    if let Ok(v) = u64::try_from(v)
        && v <= i64::MAX as u64
    {
        // The same steps in 64 bits (the f64 estimate is the same number, and every square
        // below stays under 2^64).
        let mut x = (v as f64).sqrt() as u64;
        while x * x > v {
            x -= 1;
        }
        while (x + 1) * (x + 1) <= v {
            x += 1;
        }
        return x as i64;
    }
    let mut x = (v as f64).sqrt() as i128;
    while x * x > v {
        x -= 1;
    }
    while (x + 1) * (x + 1) <= v {
        x += 1;
    }
    x as i64
}

fn dist_sq(a: (i64, i64), b: (i64, i64)) -> i128 {
    combat::dist_sq(a.0, a.1, b.0, b.1)
}

#[cfg(test)]
mod isqrt_tests {
    /// The 128-bit steps [`super::isqrt`] used for every input before its 64-bit path.
    fn isqrt_wide(v: i128) -> i64 {
        if v <= 0 {
            return 0;
        }
        let mut x = (v as f64).sqrt() as i128;
        while x * x > v {
            x -= 1;
        }
        while (x + 1) * (x + 1) <= v {
            x += 1;
        }
        x as i64
    }

    #[test]
    fn isqrt_64_bit_path_matches_the_128_bit_steps() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let m = i64::MAX as i128;
        let r = 3_037_000_499i128; // isqrt(i64::MAX)
        let mut cases: Vec<i128> =
            vec![-5, 0, 1, 2, 3, 4, 15, 16, 17, m, m - 1, m + 1, r * r, r * r - 1, (r + 1) * (r + 1)];
        for k in 1..63u32 {
            let p = 1i128 << k;
            cases.extend([p - 1, p, p + 1]);
        }
        for k in 0..300_000u64 {
            let bits = 1 + (k % 63) as u32;
            let v = (next() as i128) & ((1i128 << bits) - 1);
            cases.push(v);
            let s = v & 0xffff_ffff;
            cases.extend([s * s, s * s - 1, s * s + 1]);
        }
        for v in cases {
            assert_eq!(super::isqrt(v), isqrt_wide(v), "isqrt({v})");
        }
    }
}

/// A small-group A* job: the unit, its path request and the goal it routes to.
type AstarJob = (UnitId, PathRequest, (i64, i64));

/// Why a surface unit does not stand on open ground ([`Skirmish::standing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// The terrain itself is closed to the unit's layer.
    Terrain,
    /// Inside the FA footprint of a structure or of someone else's construction site.
    Footprint,
    /// On a cell a wall section touches.
    Wall,
    /// Inside the footprint of the site it is building itself: allowed when no edge of the site
    /// is free, and for mobile builders, which build underneath themselves.
    OwnSite,
    /// On a 4 m cell a structure closes for path planning, but outside its footprint: allowed
    /// since rules 39.
    BesideStructure,
}

impl Standing {
    /// Whether the movement rules forbid standing there.
    pub fn is_fault(self) -> bool {
        matches!(self, Standing::Terrain | Standing::Footprint | Standing::Wall)
    }
}

#[allow(dead_code)]
impl Skirmish {
    pub fn new(
        catalog: Catalog,
        grid: PathGrid,
        size: (i64, i64),
        mass_points: Vec<(i64, i64)>,
        setups: &[ArmySetup],
        seed: u64,
    ) -> Result<Self, String> {
        if setups.len() < 2 || setups.len() > MAX_ARMIES {
            return Err(format!("a skirmish needs 2..={MAX_ARMIES} armies"));
        }
        let claims = vec![None; mass_points.len()];
        let spatial = Arc::new(SpatialGrid::new(size.0, size.1, SPATIAL_CELL_MILLI));
        let grid_arc = Arc::new(grid);
        let mut catalog = catalog;
        // SEB-11: per-type indices and the priority class table for acquisition.
        catalog.refresh_target_priority_tables();
        let target_priority_classes = Arc::new(catalog.target_priority_classes.clone());
        let mut w = Self {
            tick: 0,
            seed,
            rng: seed ^ 0x9E37_79B9_7F4A_7C15,
            bench_exact_aim: false,
            bench_no_intercept: false,
            next_id: 1,
            next_project: 0,
            next_projectile_id: 1,
            armies: Vec::new(),
            units: UnitMap::new(),
            wrecks: BTreeMap::new(),
            projectiles: BTreeMap::new(),
            wall_cells: vec![0; (grid_arc.width as usize) * (grid_arc.height as usize)],
            wall_flags: Vec::new(),
            walls_dirty: false,
            obstacles: Vec::new(),
            obstacle_owner: Vec::new(),
            obstacle_cells: BTreeMap::new(),
            site_keys: Vec::new(),
            adjacency_dirty: false,
            weapon_charge_active: false,
            grid: Arc::clone(&grid_arc),
            naval_grid: Arc::clone(&grid_arc),
            amphib_grid: Arc::clone(&grid_arc),
            base_grid: Arc::clone(&grid_arc),
            base_amphib: Arc::clone(&grid_arc),
            hover_grid: Arc::clone(&grid_arc),
            base_hover: Arc::clone(&grid_arc),
            hier: [None, None, None, None],
            formations: BTreeMap::new(),
            next_formation: 1,
            base_naval: grid_arc,
            terrain: Arc::new(HeightField::flat()),
            props: props::PropField::default(),
            props_gone: Vec::new(),
            props_destroyed: Vec::new(),
            mission: None,
            mode: None,
            map_script: None,
            alliances: None,
            build_restrictions: BTreeMap::new(),
            script_ignore_unit_cap: 0,
            script_army_caps: BTreeMap::new(),
            script_unit_deaths: Vec::new(),
            layers: None,
            salvage_active: false,
            full_intel: 0,
            playable: None,
            scripting: false,
            mission_eco: Vec::new(),
            pings: VecDeque::new(),
            team_shares: team_share::TeamShares::default(),
            flow_cache: FlowFieldCache::new(),
            group_fields: BTreeMap::new(),
            spatial,
            spatial_snap: Arc::new(Vec::new()),
            snap_reach: SnapReach::default(),
            intel_oracle: Arc::new(intel_gate::IntelOracle::off()),
            target_priority_classes,
            pool: None,
            size,
            mass_points,
            mass_claims: claims,
            hydro_points: Vec::new(),
            hydro_claims: Vec::new(),
            pending: Vec::new(),
            events: Vec::new(),
            audio_events: Vec::new(),
            catalog,
            shots_fired: 0,
            kills: 0,
            naval_kills: 0,
            naval_lost: 0,
            paths_solved: 0,
            commands_applied: 0,
            commands_rejected: 0,
            build_rule_refusals: BTreeMap::new(),
            apm_log: VecDeque::new(),
            result: None,
            options: GameOptions::default(),
        };
        for (i, s) in setups.iter().enumerate() {
            let faction = w
                .catalog
                .factions
                .get(s.faction)
                .ok_or_else(|| format!("unknown faction index {}", s.faction))?
                .clone();
            w.armies.push(Army {
                id: i as ArmyId,
                name: s.name.clone(),
                faction: s.faction,
                team: s.team,
                mass: 0,
                energy: 0,
                mass_cap: 0,
                energy_cap: 0,
                income_mass: 0,
                income_energy: 0,
                start: s.start,
                defeated: false,
                units_built: 0,
                units_lost: 0,
                kills: 0,
                damage_dealt: 0,
                eco_rank_gain_mass: 0,
                eco_rank_gain_energy: 0,
                mass_from_income: 0,
                mass_from_reclaim: 0,
                salvage_events: [0; 4],
                eff_mass_ppm: EFF_FULL,
                eff_energy_ppm: EFF_FULL,
                req_mass: 0,
                req_energy: 0,
            });
            w.spawn_unit(i as ArmyId, &faction.commander, s.start)
                .ok_or_else(|| format!("commander {} missing from catalog", faction.commander))?;
        }
        w.sync_adjacency();
        w.recompute_caps();
        for a in &mut w.armies {
            a.mass = a.mass_cap;
            a.energy = a.energy_cap;
        }
        w.rebuild_spatial();
        Ok(w)
    }

    /// Convenience: set up armies on `map` at the given start-spot indices.
    pub fn on_map(catalog: Catalog, map: &MapContext, armies: &[(usize, usize)], seed: u64) -> Result<Self, String> {
        let setups = Self::on_map_setups(map, armies)?;
        let mut w = Self::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &setups, seed)?;
        w.attach_map(map);
        Ok(w)
    }

    /// The army setups [`Skirmish::on_map`] uses: `(start spot, faction)` per army, team = index.
    pub fn on_map_setups(map: &MapContext, armies: &[(usize, usize)]) -> Result<Vec<ArmySetup>, String> {
        armies
            .iter()
            .enumerate()
            .map(|(i, &(spot, faction))| {
                let (name, start) =
                    map.starts.get(spot).cloned().ok_or_else(|| format!("start spot {} out of range", spot + 1))?;
                Ok(ArmySetup { name, faction, start, team: i as u8 })
            })
            .collect()
    }

    pub fn set_domain_grids(&mut self, naval_grid: PathGrid, amphib_grid: PathGrid, hydro_points: Vec<(i64, i64)>) {
        self.naval_grid = Arc::new(naval_grid);
        self.amphib_grid = Arc::new(amphib_grid);
        self.base_amphib = Arc::clone(&self.amphib_grid);
        self.base_naval = Arc::clone(&self.naval_grid);
        self.hover_grid = Arc::clone(&self.amphib_grid);
        self.base_hover = Arc::clone(&self.amphib_grid);
        self.hier = [None, None, None, None];
        self.group_fields.clear();
        self.hydro_claims = vec![None; hydro_points.len()];
        self.hydro_points = hydro_points;
        self.flow_cache.clear();
        if self.wall_cells.iter().any(|&c| c > 0) {
            // Re-stamp existing walls onto the new amphibious grid.
            self.wall_cells.iter_mut().for_each(|c| *c = 0);
            self.walls_dirty = true;
            self.sync_walls();
        }
    }

    /// Phase 98: sets the hover grid (defaults to the amphibious grid; maps derive it from
    /// the `.scmap` in [`Self::attach_map`]).
    pub fn set_hover_grid(&mut self, hover: PathGrid) {
        self.base_hover = Arc::new(hover);
        self.hover_grid = Arc::clone(&self.base_hover);
        self.hier = [None, None, None, None];
        self.group_fields.clear();
        self.flow_cache.clear();
        if self.wall_cells.iter().any(|&c| c > 0) {
            self.wall_cells.iter_mut().for_each(|c| *c = 0);
            self.walls_dirty = true;
            self.sync_walls();
        }
    }

    /// Phase 98: the grid of a pathing layer.
    pub fn layer_grid(&self, layer: NavLayer) -> &Arc<PathGrid> {
        match layer {
            NavLayer::Land => &self.grid,
            NavLayer::Naval => &self.naval_grid,
            NavLayer::Amphibious => &self.amphib_grid,
            NavLayer::Hover => &self.hover_grid,
        }
    }

    /// Phase 98: the pathing layer of a unit (`None` for aircraft).
    pub fn unit_layer(u: &Unit) -> Option<NavLayer> {
        (u.domain != NavDomain::Air).then(|| NavLayer::of(u.domain, u.motion.motion_kind == MotionKind::Hover))
    }

    /// Where a surface unit stands against its layer (`move-soak`, #90); `None` on an open cell.
    pub fn standing(&self, u: &Unit) -> Option<Standing> {
        let layer = Self::unit_layer(u)?;
        let p = (u.pos.x, u.pos.y);
        let blocked = |g: &PathGrid| {
            let c = g.world_to_cell(p.0, p.1);
            g.is_blocked(c.0, c.1)
        };
        if blocked(self.base_layer_grid(layer)) {
            return Some(Standing::Terrain);
        }
        let mut inside = self.obstacles_at(p, 0).peekable();
        if inside.peek().is_some() {
            let own = inside.all(|i| self.obstacle_owner[i] == u.id);
            return Some(if own { Standing::OwnSite } else { Standing::Footprint });
        }
        if !blocked(self.layer_grid(layer)) {
            return None;
        }
        Some(if self.is_true_wall_cell(p) { Standing::Wall } else { Standing::BesideStructure })
    }

    /// Phase 98: diagnostic text for `move-soak --verbose`: path state plus the unit's layer
    /// grid around it (`#` blocked, `u` unit, `g` path goal).
    pub fn path_debug(&self, id: UnitId) -> String {
        let Some(u) = self.units.get(&id) else { return String::new() };
        let mut out = format!(
            "path={:?} path_goal={:?} path_snap={:?} cur_speed={} heading={}",
            u.path, u.path_goal, u.path_snap, u.cur_speed, u.heading_mrad
        );
        if let Some(layer) = Self::unit_layer(u) {
            let g = self.layer_grid(layer);
            let (cx, cz) = g.world_to_cell(u.pos.x, u.pos.y);
            let gc = u.path_goal.map(|p| g.world_to_cell(p.0, p.1));
            if let Some(goal) = u.path_goal {
                let fresh = NavHierarchy::build(g);
                let cached = self.hier[layer.index()].as_ref().map(|h| **h == fresh);
                let r = hpath::find_path(g, &fresh, &PathRequest { id: 0, start: (u.pos.x, u.pos.y), goal });
                let pr = crate::pathfinding::find_path(g, &PathRequest { id: 0, start: (u.pos.x, u.pos.y), goal });
                out.push_str(&format!(
                    " | fresh hier == cached: {cached:?}; comp u={} g={}; hpath found={} {:?}; astar found={}",
                    fresh.component_at((cx, cz)),
                    gc.map_or(0, |c| fresh.component_at(c)),
                    r.found,
                    r.waypoints,
                    pr.found
                ));
            }
            let ff = gc.and_then(|c| self.flow_cache.peek(layer, c));
            if let Some(f) = &ff {
                let i = (cz * f.width + cx) as usize;
                out.push_str(&format!(" field: cost={} dir={:?} goal_cell={:?}", f.cost[i], f.dir[i], f.goal_cell));
            }
            for dz in -4i64..=4 {
                out.push_str("\n      ");
                for dx in -4i64..=4 {
                    let (x, z) = (cx as i64 + dx, cz as i64 + dz);
                    let c = if x < 0 || z < 0 {
                        ' '
                    } else if (dx, dz) == (0, 0) {
                        'u'
                    } else if gc == Some((x as u32, z as u32)) {
                        'g'
                    } else if g.is_blocked(x as u32, z as u32) {
                        '#'
                    } else {
                        '.'
                    };
                    out.push(c);
                }
            }
        }
        out
    }

    /// Phase 101b (mission tuning trace, read-only): one line per formation of `army` — size,
    /// anchor / goal / remaining path, whether it arrived, and what its members are doing
    /// (`w` = no target, `f` = firing at an attack-move target, `e` = closing in on one: target
    /// type and position, distance).
    pub fn formation_debug(&self, army: ArmyId) -> Vec<String> {
        let mut out = Vec::new();
        for (fid, f) in self.formations.iter().filter(|(_, f)| f.army == army) {
            let mut waiting = 0;
            let mut firing = 0;
            let mut engaging: BTreeMap<String, (u32, i64)> = BTreeMap::new();
            for m in &f.members {
                let Some(u) = self.units.get(&m.id) else { continue };
                let attack = matches!(u.orders.front(), Some(UnitOrder::AttackMove { .. }));
                let found = (attack && u.max_range > 0)
                    .then(|| {
                        self.nearest_enemy_filtered(
                            u.army,
                            (u.pos.x, u.pos.y),
                            u.max_range + ACQUIRE_BONUS,
                            u.can_fire_aa,
                            u.can_fire_surface,
                        )
                    })
                    .flatten();
                match found {
                    Some(e) if self.in_weapon_range(u, e) && !self.shot_blocked(u, e) => firing += 1,
                    Some(e) => {
                        let t = &self.units[&e];
                        let d = isqrt(dist_sq((u.pos.x, u.pos.y), (t.pos.x, t.pos.y))) / SCALE;
                        let g = engaging
                            .entry(format!("{}@{},{}", t.type_id, t.pos.x / SCALE, t.pos.y / SCALE))
                            .or_default();
                        g.0 += 1;
                        g.1 = d;
                    }
                    None => waiting += 1,
                }
            }
            let eng: Vec<String> = engaging.iter().map(|(k, (n, d))| format!("{k}x{n}(d{d})")).collect();
            out.push(format!(
                "F{fid} n{} {:?} anchor {},{} goal {},{} path {} done {} | w{waiting} f{firing} e[{}]",
                f.members.len(),
                f.layer,
                f.anchor.0 / SCALE,
                f.anchor.1 / SCALE,
                f.anchor_goal.0 / SCALE,
                f.anchor_goal.1 / SCALE,
                f.path.len(),
                f.done,
                eng.join(" ")
            ));
        }
        out
    }

    /// Phase 98: the region graph of a layer (built on first use after a grid change).
    pub fn hierarchy(&mut self, layer: NavLayer) -> Arc<NavHierarchy> {
        let i = layer.index();
        if self.hier[i].is_none() {
            self.hier[i] = Some(Arc::new(NavHierarchy::build(self.layer_grid(layer))));
        }
        Arc::clone(self.hier[i].as_ref().unwrap())
    }

    /// Phase 29: terrain heights used for line-of-fire and projectile collisions.
    pub fn set_terrain(&mut self, terrain: HeightField) {
        self.terrain = Arc::new(terrain);
    }

    pub fn terrain(&self) -> &HeightField {
        &self.terrain
    }

    /// Attaches the naval / amphibious grids, hydro markers and terrain of `map` (the
    /// common tail of every map-based world construction).
    pub fn attach_map(&mut self, map: &MapContext) {
        self.set_domain_grids(map.naval_grid.clone(), map.amphib_grid.clone(), map.hydro_points.clone());
        let hover = flowfield::build_hover_grid(&map.scmap, GRID_STEP, GRID_MAX_SLOPE_MILLI);
        if hover.width == self.amphib_grid.width && hover.height == self.amphib_grid.height {
            self.set_hover_grid(hover);
        }
        self.set_terrain(HeightField::from_scmap(&map.scmap));
        self.set_props(map.props.clone());
    }

    /// Phase 53: recent map pings `(tick, army, kind, position)`, oldest first.
    pub fn pings(&self) -> impl Iterator<Item = &(u64, ArmyId, u8, (i64, i64))> {
        self.pings.iter()
    }

    /// Phase 48: runs `mission` in this world from now on.
    pub fn set_mission(&mut self, mission: crate::mission::Mission) {
        // Phase 67: the first phase's playable area applies from tick 0.
        let area = mission.phases.first().and_then(|p| p.area.as_ref()).and_then(|a| a.rect());
        self.set_playable_area(area);
        self.mission = Some(Box::new(crate::mission::MissionRuntime::new(mission)));
    }

    pub fn mission(&self) -> Option<&crate::mission::MissionRuntime> {
        self.mission.as_deref()
    }

    /// Phase 103: runs the game mode's rules in this world from now on.
    pub fn set_mode(&mut self, mode: crate::game_mode::ModeRuntime) {
        self.mode = Some(Box::new(mode));
    }

    /// Phase 103: the game mode's rules and state (`None` without a rules mode).
    pub fn mode(&self) -> Option<&crate::game_mode::ModeRuntime> {
        self.mode.as_deref()
    }

    /// Phase 103: the mode source (stored in replay headers / handshakes).
    pub fn mode_source(&self) -> Option<String> {
        self.mode.as_ref().map(|m| m.mode.source.clone())
    }

    /// Phase 103: whether `army` is driven by the mode or map script (no skirmish AI).
    pub fn is_scripted_army(&self, army: ArmyId) -> bool {
        self.mode.as_ref().is_some_and(|m| m.is_scripted(army))
            || self.map_script.as_ref().is_some_and(|ms| ms.is_scripted_army(army))
    }

    /// Phase 99: attaches a map script runtime to this world.
    pub fn set_map_script(&mut self, runtime: crate::map_script::MapScriptRuntime) {
        self.map_script = Some(Box::new(runtime));
    }

    /// Phase 99: read-only access to the active map script runtime.
    pub fn map_script(&self) -> Option<&crate::map_script::MapScriptRuntime> {
        self.map_script.as_deref()
    }

    /// Phase 99: runs a closure with `scripting = true` so script spawns/orders bypass playable-area clamps.
    pub fn with_scripting<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let prev = self.scripting;
        self.scripting = true;
        let r = f(self);
        self.scripting = prev;
        r
    }

    /// Phase 99: sets symmetric diplomatic relation (`ALLIANCE_ALLY`/`ENEMY`/`NEUTRAL`) between two armies.
    pub fn set_alliance(&mut self, a: ArmyId, b: ArmyId, rel: u8) {
        if a == b || (a as usize) >= self.armies.len() || (b as usize) >= self.armies.len() {
            return;
        }
        let mat = self.alliances.get_or_insert([[ALLIANCE_DEFAULT; MAX_ARMIES]; MAX_ARMIES]);
        mat[a as usize][b as usize] = rel;
        mat[b as usize][a as usize] = rel;
    }

    /// Phase 99: sets one-way diplomatic relation (`SetAllianceOneWay`) from `a` toward `b`.
    pub fn set_alliance_one_way(&mut self, a: ArmyId, b: ArmyId, rel: u8) {
        if a == b || (a as usize) >= self.armies.len() || (b as usize) >= self.armies.len() {
            return;
        }
        let mat = self.alliances.get_or_insert([[ALLIANCE_DEFAULT; MAX_ARMIES]; MAX_ARMIES]);
        mat[a as usize][b as usize] = rel;
    }

    /// Phase 99: updates `options.victory` from a map script (e.g. `ScenarioInfo.Options.Victory = 'sandbox'`).
    pub fn set_victory_condition(&mut self, victory: VictoryCondition) {
        self.options.victory = victory;
    }

    /// Phase 99: sets or clears unit-cap exemption for `army` (`SetIgnoreArmyUnitCap`).
    pub fn set_army_ignore_cap(&mut self, army: ArmyId, ignore: bool) {
        if (army as usize) < MAX_ARMIES {
            if ignore {
                self.script_ignore_unit_cap |= 1u16 << army;
            } else {
                self.script_ignore_unit_cap &= !(1u16 << army);
            }
        }
    }

    /// Phase 99: sets a per-army unit cap override (`SetArmyUnitCap`).
    pub fn set_army_unit_cap(&mut self, army: ArmyId, cap: u32) {
        if (army as usize) < self.armies.len() {
            self.script_army_caps.insert(army, cap);
        }
    }

    /// Phase 99: restricts `army` from building `type_id` (`AddBuildRestriction`).
    pub fn add_build_restriction(&mut self, army: ArmyId, type_id: String) {
        if (army as usize) < self.armies.len() {
            self.build_restrictions.entry(army).or_default().insert(type_id.to_ascii_uppercase());
        }
    }

    /// Phase 99: lifts a build restriction (`RemoveBuildRestriction`).
    pub fn remove_build_restriction(&mut self, army: ArmyId, type_id: &str) {
        if let Some(set) = self.build_restrictions.get_mut(&army) {
            set.remove(&type_id.to_ascii_uppercase());
            if set.is_empty() {
                self.build_restrictions.remove(&army);
            }
        }
    }

    /// Phase 99: whether `type_id` is build-restricted for `army`.
    pub fn is_build_restricted(&self, army: ArmyId, type_id: &str) -> bool {
        self.build_restrictions.get(&army).is_some_and(|set| set.contains(&type_id.to_ascii_uppercase()))
    }

    /// Phase 99: clears map mass & hydro points (when a script overrides `ScenarioUtils.CreateResources`).
    pub fn clear_resources(&mut self) {
        self.mass_points.clear();
        self.mass_claims.clear();
        self.hydro_points.clear();
        self.hydro_claims.clear();
    }

    /// Phase 99: adds a dynamic mass or hydrocarbon resource deposit (`CreateResourceDeposit`).
    pub fn add_resource_deposit(&mut self, is_hydro: bool, pos: (i64, i64)) {
        let p = self.clamp_to_map(pos.0, pos.1);
        if is_hydro {
            self.hydro_points.push(p);
            self.hydro_claims.push(None);
        } else {
            self.mass_points.push(p);
            self.mass_claims.push(None);
        }
    }

    /// Phase 99: spawns a unit for a map script with clamping & initial heading.
    pub fn script_spawn_unit(
        &mut self,
        army: ArmyId,
        type_id: &str,
        pos: (i64, i64),
        heading_mrad: i64,
    ) -> Option<UnitId> {
        if (army as usize) >= self.armies.len() {
            return None;
        }
        let p = self.clamp_to_map(pos.0, pos.1);
        // Resolve type_id case-insensitively against catalog.
        let resolved = if self.catalog.get(type_id).is_some() {
            type_id.to_string()
        } else {
            let up = type_id.to_ascii_uppercase();
            if self.catalog.get(&up).is_some() {
                up
            } else {
                self.catalog.types.values().find(|t| t.id.eq_ignore_ascii_case(type_id)).map(|t| t.id.clone())?
            }
        };
        let id = self.spawn_unit(army, &resolved, p)?;
        if let Some(u) = self.units.get_mut(&id) {
            u.heading_mrad = combat::wrap_mrad(heading_mrad);
            u.heading_init = true;
        }
        Some(id)
    }

    /// Phase 99: kills a unit (triggers cleanup, death weapon, wreck unless `no_wreck`, and `OnKilled`).
    pub fn script_kill_unit(&mut self, id: UnitId, killer_army: Option<ArmyId>, killer_unit: Option<UnitId>) {
        if let Some(u) = self.units.get_mut(&id)
            && u.alive
        {
            u.invulnerable = false;
            u.hp = 0;
            if killer_army.is_some() {
                u.last_hit_by = killer_army;
            }
            if killer_unit.is_some() {
                u.last_hit_by_unit = killer_unit;
            }
        }
    }

    /// Phase 99: silently removes a unit without wreck or explosion (`unit:Destroy()`).
    pub fn script_destroy_unit(&mut self, id: UnitId) {
        if let Some(u) = self.units.remove(&id) {
            if u.role.is_structure() {
                self.walls_dirty = true;
                self.adjacency_dirty = true;
            }
            for slot in &mut self.mass_claims {
                if *slot == Some(id) {
                    *slot = None;
                }
            }
            for slot in &mut self.hydro_claims {
                if *slot == Some(id) {
                    *slot = None;
                }
            }
        }
    }

    /// Phase 99: transfers a single unit to `new_army` (`ChangeUnitArmy` / `GiveUnitToArmy`).
    pub fn script_transfer_unit(&mut self, id: UnitId, new_army: ArmyId) -> Option<UnitId> {
        let from = self.unit(id)?.army;
        if (new_army as usize) >= self.armies.len() || from == new_army {
            return Some(id);
        }
        let mut is_struct = false;
        if let Some(u) = self.units.get_mut(&id) {
            is_struct = u.role.is_structure();
            u.army = new_army;
            u.orders.clear();
            u.path.clear();
            u.path_goal = None;
            u.production.clear();
            u.build = None;
            u.formation = 0;
        }
        if is_struct {
            self.adjacency_dirty = true;
        }
        Some(id)
    }

    /// Phase 99: installs an enhancement immediately on `id` (`unit:CreateEnhancement(name)`).
    pub fn script_apply_enhancement(&mut self, id: UnitId, name: &str) -> bool {
        let spec = self.units.get(&id).and_then(|u| {
            let t = self.catalog.get(&u.type_id)?;
            t.ext.enhancements.iter().find(|e| e.name.eq_ignore_ascii_case(name)).cloned()
        });
        let Some(spec) = spec else {
            return false;
        };
        let type_id = self.units.get(&id).map(|u| u.type_id.clone()).unwrap_or_default();
        // SEB-9: shoulder-pod drones coexist with everything in their slot.
        let is_pod = |n: &str| abilities::is_pod_enh(&type_id, n);
        if let Some(u) = self.units.get_mut(&id) {
            if spec.is_removal() {
                // FA `RemoveEnhancements` drops exactly the listed enhancements.
                u.enh.installed.retain(|(_, n)| !spec.removes.contains(n));
            } else if is_pod(&spec.name) {
                u.enh.installed.retain(|(_, n)| *n != spec.name);
                u.enh.installed.push((spec.slot.clone(), spec.name.clone()));
            } else {
                u.enh.installed.retain(|(s, n)| *s != spec.slot || is_pod(n));
                u.enh.installed.push((spec.slot.clone(), spec.name.clone()));
            }
            u.enh.installed.sort();
        }
        self.refresh_abilities(id);
        if !spec.is_removal() {
            self.spawn_pod_for_enh(id, &type_id, name);
        } else if spec.removes.iter().any(|n| is_pod(n)) {
            let linked: Vec<UnitId> = self.pods_of(id);
            for pid in linked {
                self.units.get_mut(&pid).unwrap().hp = 0;
            }
        }
        true
    }

    /// Phase 99: attaches/configures a shield on a unit (`unit:CreateShield(spec)`).
    pub fn script_create_shield(&mut self, id: UnitId, max_hp: i64, radius: i64, regen_per_tick: i64, upkeep: i64) {
        if let Some(u) = self.units.get_mut(&id) {
            u.shield_max_hp = max_hp.max(1);
            u.shield_hp = u.shield_max_hp;
            u.shield_radius = radius.max(SCALE);
            u.shield_regen = regen_per_tick.max(0);
            u.shield_upkeep = upkeep.max(0);
            u.shield_on = true;
            u.shield_recharge_cd = 0;
        }
    }

    /// Phase 99: direct mutable unit access for script unit-handle methods.
    pub fn script_unit_mut(&mut self, id: UnitId) -> Option<&mut Unit> {
        self.units.get_mut(&id).filter(|u| u.alive)
    }

    /// Phase 99: reads a unit's current per-tick `[mass, energy, mass_cap, energy_cap]` array.
    pub fn script_unit_eco(&self, id: UnitId) -> Option<[i64; 4]> {
        self.units.get(&id).map(|u| u.eco)
    }

    /// Phase 99: updates `u.eco` from `SetProductionPerSecondMass`/`Energy`.
    pub fn script_set_unit_eco(&mut self, id: UnitId, idx: usize, val_per_tick: i64) {
        if let Some(u) = self.units.get_mut(&id)
            && idx < 4
        {
            u.eco[idx] = val_per_tick;
        }
    }

    /// Phase 99: updates energy/mass consumption without erasing positive production when set to 0.
    pub fn script_set_unit_consumption(&mut self, id: UnitId, idx: usize, cons_per_tick: i64) {
        if let Some(u) = self.units.get_mut(&id)
            && idx < 4
        {
            let c = cons_per_tick.abs();
            if c == 0 {
                if u.eco[idx] < 0 {
                    u.eco[idx] = 0;
                }
            } else {
                u.eco[idx] = -c;
            }
        }
    }

    /// Phase 99: direct mutable army access for script brain methods (`GiveResource`, `GiveStorage`, etc.).
    pub fn script_army_mut(&mut self, army: ArmyId) -> Option<&mut Army> {
        self.armies.get_mut(army as usize)
    }

    /// Phase 99: drains the list of units killed in the last `step_cleanup`.
    pub fn take_script_unit_deaths(&mut self) -> Vec<ScriptUnitDeath> {
        std::mem::take(&mut self.script_unit_deaths)
    }

    /// Phase 99: sets the match outcome from a map script (`OnVictory`/`OnDefeat`/`EndGame`).
    pub fn set_script_result(&mut self, res: GameResult) {
        if self.result.is_none() {
            self.result = Some(res);
        }
    }

    /// Phase 67: sets the mission playable area (`None` = whole map), clamped to the map.
    pub fn set_playable_area(&mut self, r: Option<(i64, i64, i64, i64)>) {
        self.playable = r.map(|(x0, z0, x1, z1)| {
            let (x0, x1) = (x0.min(x1).clamp(0, self.size.0), x0.max(x1).clamp(0, self.size.0));
            let (z0, z1) = (z0.min(z1).clamp(0, self.size.1), z0.max(z1).clamp(0, self.size.1));
            (x0, z0, x1, z1)
        });
    }

    /// Phase 71: sets the per-army base-manager economy (see [`crate::base_manager::economy`]).
    pub fn set_mission_eco(&mut self, eco: Vec<[i64; 5]>) {
        self.mission_eco = eco;
    }

    /// Phase 71: the per-army base-manager economy (empty outside base-manager missions).
    #[allow(dead_code)]
    pub fn mission_eco(&self) -> &[[i64; 5]] {
        &self.mission_eco
    }

    /// Phase 67: the current playable area (`None` = whole map).
    pub fn playable_area(&self) -> Option<(i64, i64, i64, i64)> {
        self.playable
    }

    /// Phase 67: whether `(x, y)` lies inside the playable area (always true without one).
    pub fn in_playable(&self, x: i64, y: i64) -> bool {
        self.playable.is_none_or(|(x0, z0, x1, z1)| x >= x0 && x <= x1 && y >= z0 && y <= z1)
    }

    /// Order target clamp: the map, and (outside mission script actions) the playable area.
    fn clamp_cmd(&self, x: i64, y: i64) -> (i64, i64) {
        match self.playable {
            Some((x0, z0, x1, z1)) if !self.scripting => (x.clamp(x0, x1), y.clamp(z0, z1)),
            _ => self.clamp_to_map(x, y),
        }
    }

    /// Phase 67: playable-area restriction applies to this command (player / AI orders only).
    fn restricted(&self, x: i64, y: i64) -> bool {
        !self.scripting && !self.in_playable(x, y)
    }

    /// Phase 48: the mission script text (stored in replay headers).
    pub fn mission_source(&self) -> Option<String> {
        self.mission.as_ref().map(|m| m.mission.source.clone())
    }

    /// Phase 49: removes an army's tick-0 commander (`no_acu` campaign armies).
    /// Test helper: `id` dies in the next tick's cleanup.
    #[cfg(test)]
    pub(crate) fn kill_unit_for_test(&mut self, id: UnitId) {
        if let Some(u) = self.units.get_mut(&id) {
            u.hp = 0;
        }
    }

    pub fn remove_initial_commander(&mut self, army: ArmyId) {
        self.units.retain(|_, u| !(u.army == army && u.role == Role::Commander));
    }

    /// Phase 97 (balance-parity bench): holds `id` at `pos` — no orders or path, zero
    /// velocity, facing `face` (when given), full fuel, no bomber break-off — so a
    /// micro-scenario measures the weapon pipeline without the movement model. `refill`
    /// also restores full health and shield (an indestructible DPS dummy). Never used by
    /// normal play.
    pub fn bench_hold(&mut self, id: UnitId, pos: (i64, i64), face: Option<(i64, i64)>, refill: bool) {
        let fuel = self.units.get(&id).and_then(|u| self.catalog.get(&u.type_id)).map_or(0, |t| t.ext.fuel_ticks);
        let Some(u) = self.units.get_mut(&id) else {
            return;
        };
        u.pos = Vec2 { x: pos.0, y: pos.1 };
        u.vel = (0, 0);
        u.cur_speed = 0;
        u.moving = false;
        u.bench_held = true;
        u.orders.clear();
        u.path.clear();
        u.path_goal = None;
        u.air_breakoff_ticks = 0;
        u.fuel = fuel;
        if let Some(f) = face {
            u.heading_mrad = combat::atan2_mrad(f.0 - pos.0, f.1 - pos.1);
            u.heading_init = true;
        }
        if refill {
            u.hp = u.max_hp;
            u.shield_hp = u.shield_max_hp;
        }
    }

    /// Phase 193 (balance-parity bench): a new game seed (per-shot artillery randomness) for a
    /// fresh bench world. Never used by normal play.
    pub fn reseed_for_bench(&mut self, seed: u64) {
        self.seed = seed;
    }

    /// Phase 193 (balance-parity bench): artillery shells land on their aim point. Never used
    /// by normal play.
    pub fn bench_exact_aim(&mut self, on: bool) {
        self.bench_exact_aim = on;
    }

    /// SEB-9 (balance-parity DPS/TTK): no missile or torpedo interception. Never used
    /// by normal play.
    pub fn bench_no_intercept(&mut self, on: bool) {
        self.bench_no_intercept = on;
    }

    /// Phase 207 (nuke look bench): launches a strategic missile of `army` from `from` at `to`
    /// with FA's UEB2305 `NukeMissiles` numbers (70000 to 30 m, 500 to 40 m), as a launcher
    /// would. Returns the projectile id. Never used by normal play.
    pub fn bench_spawn_nuke(&mut self, army: ArmyId, from: (i64, i64), to: (i64, i64)) -> u32 {
        let id = self.next_projectile_id;
        self.spawn_projectile_full(
            army,
            Vec2 { x: from.0, y: from.1 },
            Vec2 { x: to.0, y: to.1 },
            8 * SCALE / TICK_HZ as i64,
            70_000 * SCALE,
            30 * SCALE,
            ShellClass::Nuke,
            false,
        );
        if let Some(p) = self.projectiles.get_mut(&id) {
            p.outer = (500 * SCALE, 40 * SCALE);
        }
        id
    }

    /// Tests: spawn a flak-style area shell bursting over `at` (`air` = burst
    /// aimed at an air target, else a ground burst). Starts 10 m off so it
    /// flies several ticks and trackers observe it in flight before it lands.
    /// Never used by normal play.
    #[cfg(test)]
    pub(crate) fn test_spawn_shell(&mut self, army: ArmyId, at: (i64, i64), air: bool) -> u32 {
        let id = self.next_projectile_id;
        self.spawn_projectile_full(
            army,
            Vec2 { x: at.0 + 10 * SCALE, y: at.1 },
            Vec2 { x: at.0, y: at.1 },
            SCALE,
            50 * SCALE,
            3 * SCALE,
            ShellClass::Plain,
            air,
        );
        id
    }

    /// Phase 97 (balance-parity bench): direct mutable access to a unit (fire state, test
    /// set-up). Never used by normal play.
    /// SEB-11: rebuilds the target-priority tables after inserting types into an
    /// existing world's catalog (tests); `Skirmish::new` already runs this.
    pub fn rebuild_target_priority_tables(&mut self) {
        self.catalog.refresh_target_priority_tables();
        self.target_priority_classes = Arc::new(self.catalog.target_priority_classes.clone());
    }

    pub fn bench_unit_mut(&mut self, id: UnitId) -> Option<&mut Unit> {
        self.units.get_mut(&id)
    }

    /// Phase 97 (balance-parity bench): set an army's stored resources (milli). Never used in play.
    pub fn bench_set_resources(&mut self, army: ArmyId, mass: i64, energy: i64) {
        if let Some(a) = self.armies.get_mut(army as usize) {
            a.mass = mass;
            a.energy = energy;
        }
    }

    /// Phase 49: sets `id`'s hit points to `pct`% (`1..=100`) of its max health.
    pub fn set_unit_hp_pct(&mut self, id: UnitId, pct: u8) {
        if let Some(u) = self.units.get_mut(&id) {
            u.hp = (u.max_hp * i64::from(pct.clamp(1, 100)) / 100).max(1);
        }
    }

    /// Phase 49: binds pre-placed extractors/hydros to map resource markers, stamps structure
    /// footprints, and fills initial storage caps after mission `start` placements.
    pub fn finalize_mission_start(&mut self) {
        let snap_sq = (MASS_SNAP as i128) * (MASS_SNAP as i128);
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let Some((role, pos, has_m, has_h)) = self
                .units
                .get(&id)
                .map(|u| (u.role, (u.pos.x, u.pos.y), u.mass_point.is_some(), u.hydro_point.is_some()))
            else {
                continue;
            };
            if role == Role::Extractor && !has_m {
                if let Some((idx, mp)) = self
                    .mass_points
                    .iter()
                    .enumerate()
                    .filter(|(i, m)| self.mass_claims[*i].is_none() && dist_sq(pos, **m) <= snap_sq)
                    .min_by_key(|(i, m)| (dist_sq(pos, **m), *i))
                {
                    let mp = *mp;
                    self.mass_claims[idx] = Some(id);
                    if let Some(u) = self.units.get_mut(&id) {
                        u.pos = Vec2 { x: mp.0, y: mp.1 };
                        u.mass_point = Some(idx);
                    }
                }
            } else if role == Role::Hydro
                && !has_h
                && let Some((idx, hp)) = self
                    .hydro_points
                    .iter()
                    .enumerate()
                    .filter(|(i, h)| self.hydro_claims[*i].is_none() && dist_sq(pos, **h) <= snap_sq)
                    .min_by_key(|(i, h)| (dist_sq(pos, **h), *i))
            {
                let hp = *hp;
                self.hydro_claims[idx] = Some(id);
                if let Some(u) = self.units.get_mut(&id) {
                    u.pos = Vec2 { x: hp.0, y: hp.1 };
                    u.hydro_point = Some(idx);
                }
            }
        }
        self.sync_walls();
        self.adjacency_dirty = true;
        self.sync_adjacency();
        self.recompute_caps();
        for a in &mut self.armies {
            a.mass = a.mass_cap;
            a.energy = a.energy_cap;
        }
        self.rebuild_spatial();
    }

    /// Phase 49: marks `army` defeated and clears its remaining units (campaign stage cleanup).
    pub fn defeat_army(&mut self, army: ArmyId) {
        let Some(a) = self.armies.get_mut(army as usize) else {
            return;
        };
        if a.defeated {
            return;
        }
        a.defeated = true;
        let mut lost = 0u32;
        let mut had_structure = false;
        self.units.retain(|_, u| {
            if u.army == army && u.alive {
                lost += 1;
                had_structure |= u.role.is_structure();
                false
            } else {
                true
            }
        });
        self.armies[army as usize].units_lost += lost;
        for slot in &mut self.mass_claims {
            if slot.is_some_and(|id| !self.units.contains_key(&id)) {
                *slot = None;
            }
        }
        for slot in &mut self.hydro_claims {
            if slot.is_some_and(|id| !self.units.contains_key(&id)) {
                *slot = None;
            }
        }
        if had_structure {
            self.walls_dirty = true;
            self.sync_walls();
            self.adjacency_dirty = true;
            self.sync_adjacency();
        }
    }

    /// Phase 34: reclaimable props (tests and map attachment).
    pub fn set_props(&mut self, props: Vec<MapProp>) {
        self.props = props::PropField::new(props);
        self.props_gone.clear();
        self.props_destroyed.clear();
    }

    pub fn props(&self) -> impl Iterator<Item = &MapProp> {
        self.props.values()
    }

    /// Phase 34: `.scmap` position bits of every reclaimed prop, in reclaim order
    /// (SEB-10: weapon-destroyed props included, for hiding).
    pub fn props_gone(&self) -> &[(u32, u32)] {
        &self.props_gone
    }

    /// SEB-10: sim positions of every weapon-destroyed prop, in destruction order.
    pub fn props_destroyed(&self) -> &[(i64, i64)] {
        &self.props_destroyed
    }

    /// Phase 34: nearest standing prop to `p` within `max_dist` (ties by index).
    pub fn prop_at(&self, p: (i64, i64), max_dist: i64) -> Option<(u32, (i64, i64))> {
        self.props.within(p, max_dist).map(|(d, i, q)| (d, i, q.pos)).min().map(|(_, i, pos)| (i, pos))
    }

    /// Phase 34: what a reclaim order at `p` works on: a wreck (snap 16 m) first, else a prop
    /// (snap [`PROP_SNAP`]), else a live unit (walls, structures, land units — never
    /// commanders or aircraft) whose footprint covers `p`.
    fn reclaim_target(&self, p: (i64, i64)) -> Option<(ReclaimKind, u32, (i64, i64))> {
        self.wreck_at(p, MASS_SNAP * 2)
            .map(|(id, wp)| (ReclaimKind::Wreck, id, wp))
            .or_else(|| self.prop_at(p, PROP_SNAP).map(|(i, pp)| (ReclaimKind::Prop, i, pp)))
            .or_else(|| {
                self.units
                    .values()
                    .filter(|u| {
                        u.alive
                            && u.role != Role::Commander
                            && u.domain != NavDomain::Air
                            && u.carried_by.is_none()
                            && dist_sq(p, (u.pos.x, u.pos.y)) <= ((u.radius + SCALE) as i128).pow(2)
                    })
                    .map(|u| (dist_sq(p, (u.pos.x, u.pos.y)), u.id, (u.pos.x, u.pos.y)))
                    .min()
                    .map(|(_, id, up)| (ReclaimKind::Unit, id, up))
            })
    }

    /// Phase 34: nearest reclaimable mass to `p` within `r` (wrecks, then mass-bearing props).
    pub fn reclaimable_mass_near(&self, p: (i64, i64), r: i64) -> Option<(i64, i64)> {
        self.wreck_at(p, r).map(|(_, wp)| wp).or_else(|| {
            self.props
                .within(p, r)
                .filter(|(_, _, q)| q.mass > 0)
                .map(|(d, i, q)| (d, i, q.pos))
                .min()
                .map(|(_, _, pos)| pos)
        })
    }

    /// Phase 28 / Phase 60: path-grid cells covered by a rectangular footprint of half-size
    /// `(hx, hz)` centred on `p`. Walls block every cell they touch (so 1 m sections form
    /// solid lines); other structures block the cells whose centre lies inside their box.
    fn footprint_cells(grid: &PathGrid, p: (i64, i64), half: (i64, i64), wall: bool) -> Vec<(u32, u32)> {
        let hx = half.0.max(1);
        let hz = half.1.max(1);
        let (x0, z0) = grid.world_to_cell(p.0 - hx, p.1 - hz);
        let (x1, z1) = grid.world_to_cell(p.0 + hx - 1, p.1 + hz - 1);
        let half_cell = grid.cell_size_milli / 2;
        let cs = grid.cell_size_milli;
        let inside = |c: u32, lo: i64, hi: i64| {
            let m = c as i64 * cs + half_cell;
            m >= lo && m < hi
        };
        (z0..=z1)
            .flat_map(|z| (x0..=x1).map(move |x| (x, z)))
            .filter(|&(x, z)| wall || (inside(x, p.0 - hx, p.0 + hx) && inside(z, p.1 - hz, p.1 + hz)))
            .collect()
    }

    /// Phase 28: whether a live wall section covers the grid cell containing `p`.
    pub fn is_wall_cell(&self, p: (i64, i64)) -> bool {
        let g = &self.base_grid;
        if p.0 < 0 || p.1 < 0 {
            return false;
        }
        let (cx, cz) = g.world_to_cell(p.0, p.1);
        self.wall_cells.get((cz as usize) * (g.width as usize) + cx as usize).is_some_and(|&c| c > 0)
    }

    /// Phase 190: whether a live `Role::Wall` section touches the grid cell containing `p`
    /// ([`Skirmish::is_wall_cell`] counts every structure).
    fn is_true_wall_cell(&self, p: (i64, i64)) -> bool {
        let g = &self.base_grid;
        if p.0 < 0 || p.1 < 0 {
            return false;
        }
        let (cx, cz) = g.world_to_cell(p.0, p.1);
        self.wall_flags.get((cz as usize) * (g.width as usize) + cx as usize).is_some_and(|&c| c)
    }

    /// Phase 28: number of grid cells currently blocked by walls.
    pub fn wall_cell_count(&self) -> usize {
        self.wall_cells.iter().filter(|&&c| c > 0).count()
    }

    fn stamp_walls(base: &PathGrid, cells: &[u16]) -> PathGrid {
        let mut g = base.clone();
        for (i, _) in cells.iter().enumerate().filter(|(_, c)| **c > 0) {
            let w = g.width as usize;
            g.set_blocked((i % w) as u32, (i / w) as u32, true);
        }
        g
    }

    /// Phase 190: FA `Footprint` half-extents of `t` (`Footprint.SizeX/SizeZ`, at least one
    /// build cell): the box a structure (or its construction site) occupies for movement.
    pub fn fa_footprint_half(t: &UnitType) -> (i64, i64) {
        ((t.footprint_cells.0.max(1) as i64) * SCALE / 2, (t.footprint_cells.1.max(1) as i64) * SCALE / 2)
    }

    /// Phase 190: active construction sites `(builder, type, x, z)`: builders whose front order
    /// is the `Build` of an immobile structure they have started (ascending builder id).
    fn active_sites(&self) -> Vec<(UnitId, String, i64, i64)> {
        self.units
            .values()
            .filter(|u| u.build.is_some() && u.alive && u.carried_by.is_none())
            .filter_map(|u| {
                let j = u.build.as_ref()?;
                if !matches!(u.orders.front(), Some(UnitOrder::Build { .. })) {
                    return None;
                }
                let t = self.catalog.get(&j.unit_type)?;
                (t.role.is_structure() && t.speed_per_tick == 0).then(|| (u.id, j.unit_type.clone(), j.x, j.y))
            })
            .collect()
    }

    /// Phase 190: the obstacle boxes (with `clearance`) containing `p` strictly, by index.
    fn obstacles_at(&self, p: (i64, i64), clearance: i64) -> impl Iterator<Item = usize> + '_ {
        self.obstacle_view().at(p, clearance)
    }

    fn obstacle_view(&self) -> ObstacleView<'_> {
        ObstacleView { boxes: &self.obstacles, cells: &self.obstacle_cells, grid: &self.base_grid, size: self.size }
    }

    /// Phase 190: the terrain-only grid of `layer` (no structures stamped).
    fn base_layer_grid(&self, layer: NavLayer) -> &PathGrid {
        match layer {
            NavLayer::Land => &self.base_grid,
            NavLayer::Amphibious => &self.base_amphib,
            NavLayer::Naval => &self.base_naval,
            NavLayer::Hover => &self.base_hover,
        }
    }

    /// Phase 190: nearest point on the edge of `b` (grown by `clearance`) for a unit at `p`
    /// inside it that is on the map, on open terrain of `layer` and outside every other
    /// obstacle; faces by distance, ties west, east, north, south. A face whose point lies on
    /// a cell left open by the structure overlay wins over a nearer one on a blocked cell: a
    /// small building straddling a 4 m cell edge blocks only the cell under its centre, and a
    /// unit parked on that cell re-plans from the open neighbour straight back through the
    /// building (pushed out again every tick: a stall). `None` if all four fail.
    fn footprint_exit(&self, p: (i64, i64), b: RectBox, clearance: i64, layer: Option<NavLayer>) -> Option<(i64, i64)> {
        let e = b.expanded(clearance);
        let mut faces = [
            (p.0 - e.x0, (e.x0, p.1)),
            (e.x1 - p.0, (e.x1, p.1)),
            (p.1 - e.z0, (p.0, e.z0)),
            (e.z1 - p.1, (p.0, e.z1)),
        ];
        faces.sort_by_key(|f| f.0);
        let open = |g: &PathGrid, q: (i64, i64)| {
            let c = g.world_to_cell(q.0, q.1);
            !g.is_blocked(c.0, c.1)
        };
        let ok = |q: (i64, i64)| {
            q.0 >= 0
                && q.1 >= 0
                && q.0 <= self.size.0
                && q.1 <= self.size.1
                && layer.is_none_or(|l| open(self.base_layer_grid(l), q))
                && self.obstacles_at(q, clearance).next().is_none()
        };
        let free = |q: (i64, i64)| layer.is_none_or(|l| open(self.layer_grid(l), q));
        let mut fallback = None;
        for (_, q) in faces {
            if ok(q) {
                if free(q) {
                    return Some(q);
                }
                fallback.get_or_insert(q);
            }
        }
        fallback
    }

    /// Phase 190 (rules 35): a ground unit whose centre stands inside a structure's or
    /// construction site's FA `Footprint` (grown by `min(radius, FOOTPRINT_CLEARANCE)`) is
    /// pushed to the nearest free edge of that box, like FA pushes units off a building that is
    /// placed on them. Ascending unit id; inert without structures.
    fn resolve_footprints(&mut self) {
        if self.obstacles.is_empty() {
            return;
        }
        let mut moves = Vec::new();
        for u in self.units.values() {
            if !u.alive
                || u.carried_by.is_some()
                || u.speed <= 0
                || u.domain == NavDomain::Air
                || u.is_immobile_structure()
            {
                continue;
            }
            let p = (u.pos.x, u.pos.y);
            let c = u.radius.clamp(0, FOOTPRINT_CLEARANCE);
            let Some(i) = self.obstacles_at(p, c).next() else { continue };
            let exit = if self.obstacle_owner[i] == u.id {
                // Its own site (it coasted in after starting): off to a free edge in build reach;
                // a builder without one (or laying an egg) keeps working in place.
                self.site_keys.iter().find(|k| k.0 == u.id).and_then(|k| self.site_walk_off(u.id, &k.1, (k.2, k.3)))
            } else {
                self.footprint_exit(p, self.obstacles[i], c, Self::unit_layer(u))
            };
            if let Some(q) = exit {
                moves.push((u.id, q));
            }
        }
        for (id, q) in moves {
            let u = self.units.get_mut(&id).unwrap();
            u.pos = Vec2 { x: q.0, y: q.1 };
        }
    }

    /// Phase 190: where builder `id` must first walk to before it starts building `type_id` at
    /// `site`: off the structure's FA footprint (FA builders step off a site before placing the
    /// frame). `None` when it already stands clear, is airborne, or there is no free edge.
    fn site_walk_off(&self, id: UnitId, type_id: &str, site: (i64, i64)) -> Option<(i64, i64)> {
        let u = self.units.get(&id)?;
        let t = self.catalog.get(type_id)?;
        let bt = self.catalog.get(&u.type_id)?;
        // Mobile builders (Phase 32) lay their eggs underneath themselves.
        if u.domain == NavDomain::Air || bt.ext.mobile_builder || !t.role.is_structure() || t.speed_per_tick != 0 {
            return None;
        }
        let b = RectBox::from_center(site.0, site.1, Self::fa_footprint_half(t));
        let c = u.radius.clamp(0, FOOTPRINT_CLEARANCE);
        if !b.expanded(c).strictly_contains(u.pos.x, u.pos.y) {
            return None;
        }
        let (_, range) = self.unit_build_stats(u)?;
        let reach = (range + t.radius + u.radius) as i128;
        self.footprint_exit((u.pos.x, u.pos.y), b, c, Self::unit_layer(u))
            .filter(|&q| dist_sq(q, site) <= reach * reach)
    }

    /// Phase 28: re-derives the structure overlay of the land / amphibious / naval / hover
    /// grids when a structure spawned, upgraded or died (Phase 190: or a construction site
    /// started or ended). A structure blocks the cells whose centre lies in its skirt box and,
    /// since Phase 190, the cell under its centre (so 1 x 1 / 2 x 2 buildings block at least one
    /// 4 m cell) and every cell whose centre lies within its FA `Footprint` grown by
    /// [`FOOTPRINT_CLEARANCE`]; a wall blocks every cell it touches. On change, flow fields and
    /// cached paths are dropped (so movers re-route around the new layout), and ground units
    /// standing on a freshly walled cell are pushed to the nearest open cell (units inside
    /// other footprints are moved off by [`Skirmish::resolve_footprints`]).
    /// A no-op (no hash-visible side effects) when the layout is unchanged.
    fn sync_walls(&mut self) {
        let sites = self.active_sites();
        if sites != self.site_keys {
            self.site_keys = sites;
            self.walls_dirty = true;
        }
        if !self.walls_dirty {
            return;
        }
        self.walls_dirty = false;
        let mut cells = vec![0u16; self.wall_cells.len()];
        let mut wall_only = vec![false; self.wall_cells.len()];
        let w = self.base_grid.width as usize;
        let mut obstacles: Vec<RectBox> = Vec::new();
        // (centre, skirt half extents, FA footprint half extents, wall, owner)
        type Blocker = ((i64, i64), (i64, i64), (i64, i64), bool, UnitId);
        let mut blockers: Vec<Blocker> = Vec::new();
        for u in self.units.values().filter(|u| u.alive && u.is_immobile_structure() && u.carried_by.is_none()) {
            let fp = self.catalog.get(&u.type_id).map_or(u.half_extents, Self::fa_footprint_half);
            blockers.push(((u.pos.x, u.pos.y), u.half_extents, fp, u.role == Role::Wall, u.id));
        }
        for (b, ty, x, z) in &self.site_keys {
            if let Some(t) = self.catalog.get(ty) {
                blockers.push(((*x, *z), t.box_half(), Self::fa_footprint_half(t), t.role == Role::Wall, *b));
            }
        }
        self.obstacle_owner = blockers.iter().map(|b| b.4).collect();
        for &(p, skirt, fp, wall, _) in &blockers {
            let mut own = Self::footprint_cells(&self.base_grid, p, skirt, wall);
            if !wall {
                // Phase 190: the cell under the centre, and every cell whose centre lies within
                // the footprint grown by the clearance (so no open cell centre, i.e. no path
                // waypoint, is ever inside a footprint).
                let c = FOOTPRINT_CLEARANCE;
                own.extend(Self::footprint_cells(&self.base_grid, p, (fp.0 + c + 1, fp.1 + c + 1), false));
                if p.0 >= 0 && p.1 >= 0 {
                    own.push(self.base_grid.world_to_cell(p.0, p.1));
                }
                own.sort_unstable();
                own.dedup();
            }
            for (cx, cz) in own {
                let i = (cz as usize) * w + cx as usize;
                cells[i] = cells[i].saturating_add(1);
                wall_only[i] |= wall;
            }
            obstacles.push(RectBox::from_center(p.0, p.1, fp));
        }
        let mut obstacle_cells: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (i, b) in obstacles.iter().enumerate() {
            let c = ((b.x0 + b.x1) / 2, (b.z0 + b.z1) / 2);
            let half = ((b.x1 - b.x0) / 2 + FOOTPRINT_CLEARANCE, (b.z1 - b.z0) / 2 + FOOTPRINT_CLEARANCE);
            for (cx, cz) in Self::footprint_cells(&self.base_grid, c, half, true) {
                obstacle_cells.entry(cz * self.base_grid.width + cx).or_default().push(i as u32);
            }
        }
        self.obstacles = obstacles;
        self.obstacle_cells = obstacle_cells;
        self.wall_flags.clone_from(&wall_only);
        if cells == self.wall_cells {
            return;
        }
        let newly: Vec<bool> = cells.iter().zip(&self.wall_cells).map(|(&n, &o)| n > 0 && o == 0).collect();
        // Bounding box (cells) of newly blocked cells: only paths near it can be invalid.
        let mut bb: Option<(u32, u32, u32, u32)> = None;
        for (i, _) in newly.iter().enumerate().filter(|(_, n)| **n) {
            let (x, z) = ((i % w) as u32, (i / w) as u32);
            bb = Some(bb.map_or((x, z, x, z), |(a, b, c, d)| (a.min(x), b.min(z), c.max(x), d.max(z))));
        }
        self.wall_cells = cells;
        self.grid = Arc::new(Self::stamp_walls(&self.base_grid, &self.wall_cells));
        let same_dims = |g: &PathGrid| g.width == self.base_grid.width && g.height == self.base_grid.height;
        self.amphib_grid = if same_dims(&self.base_amphib) {
            Arc::new(Self::stamp_walls(&self.base_amphib, &self.wall_cells))
        } else {
            Arc::clone(&self.base_amphib)
        };
        self.naval_grid = if same_dims(&self.base_naval) {
            Arc::new(Self::stamp_walls(&self.base_naval, &self.wall_cells))
        } else {
            Arc::clone(&self.base_naval)
        };
        self.hover_grid = if same_dims(&self.base_hover) {
            Arc::new(Self::stamp_walls(&self.base_hover, &self.wall_cells))
        } else {
            Arc::clone(&self.base_hover)
        };
        self.hier = [None, None, None, None];
        self.group_fields.clear();
        for f in self.formations.values_mut() {
            f.path_dirty = true;
        }
        self.flow_cache.clear();
        let Some((bx0, bz0, bx1, bz1)) = bb else {
            return; // only unblocking: existing paths stay valid
        };
        let cs = self.base_grid.cell_size_milli;
        let (lo_x, lo_z) = (bx0 as i64 * cs, bz0 as i64 * cs);
        let (hi_x, hi_z) = ((bx1 as i64 + 1) * cs, (bz1 as i64 + 1) * cs);
        let mut evict = Vec::new();
        for u in self.units.values_mut() {
            if u.domain == NavDomain::Air {
                continue;
            }
            // Re-route units whose remaining path (incl. current position) overlaps the
            // newly blocked area's bounding box.
            let mut ax = (u.pos.x, u.pos.x);
            let mut az = (u.pos.y, u.pos.y);
            for &(x, z) in &u.path {
                ax = (ax.0.min(x), ax.1.max(x));
                az = (az.0.min(z), az.1.max(z));
            }
            if ax.1 >= lo_x - cs && ax.0 <= hi_x + cs && az.1 >= lo_z - cs && az.0 <= hi_z + cs {
                u.path.clear();
                u.path_goal = None;
            }
            if u.alive && u.speed > 0 && u.carried_by.is_none() {
                let (cx, cz) = self.base_grid.world_to_cell(u.pos.x, u.pos.y);
                let i = (cz as usize) * w + cx as usize;
                if newly[i] && wall_only[i] {
                    evict.push(u.id);
                }
            }
        }
        for id in evict {
            let p = self.units[&id].pos;
            let np = self.walkable_near(id, (p.x, p.y));
            let u = self.units.get_mut(&id).unwrap();
            u.pos.x = np.0;
            u.pos.y = np.1;
        }
    }

    /// Attach or detach a persistent `WorkerPool` for batched A* pathfinding.
    pub fn set_worker_pool(&mut self, pool: Option<Arc<WorkerPool>>) {
        self.pool = pool;
    }

    /// Phase 18: set the game options (call before the first tick; recorded in replays).
    pub fn set_options(&mut self, options: GameOptions) {
        self.options = options;
    }

    /// Phase 18 builder form of [`Skirmish::set_options`].
    pub fn with_options(mut self, options: GameOptions) -> Self {
        self.options = options;
        self
    }

    pub fn options(&self) -> GameOptions {
        self.options
    }

    pub fn drain_events(&mut self) -> Vec<SimEvent> {
        std::mem::take(&mut self.events)
    }

    /// Drains the audio copy of the event stream (never affects `state_hash()`).
    pub fn drain_audio_events(&mut self) -> Vec<SimEvent> {
        std::mem::take(&mut self.audio_events)
    }

    fn emit_event(&mut self, ev: SimEvent) {
        if self.audio_events.len() < 1024 {
            self.audio_events.push(ev.clone());
        }
        if self.events.len() < 512 {
            self.events.push(ev);
        }
    }

    pub fn are_allies(&self, a: ArmyId, b: ArmyId) -> bool {
        if a == b {
            return true;
        }
        if let Some(mat) = &self.alliances
            && (a as usize) < MAX_ARMIES
            && (b as usize) < MAX_ARMIES
        {
            match mat[a as usize][b as usize] {
                ALLIANCE_ALLY => return true,
                ALLIANCE_ENEMY | ALLIANCE_NEUTRAL => return false,
                _ => {}
            }
        }
        match (self.army(a), self.army(b)) {
            (Some(aa), Some(bb)) => aa.team == bb.team,
            _ => false,
        }
    }

    /// Phase 99: whether `a` and `b` are hostile (honours `SetAlliance` neutral/enemy/ally).
    pub fn are_enemies(&self, a: ArmyId, b: ArmyId) -> bool {
        if a == b {
            return false;
        }
        if let Some(mat) = &self.alliances
            && (a as usize) < MAX_ARMIES
            && (b as usize) < MAX_ARMIES
        {
            match mat[a as usize][b as usize] {
                ALLIANCE_ENEMY => return true,
                ALLIANCE_ALLY | ALLIANCE_NEUTRAL => return false,
                _ => {}
            }
        }
        match (self.army(a), self.army(b)) {
            (Some(aa), Some(bb)) => aa.team != bb.team,
            _ => false,
        }
    }

    // ----- read-only queries -------------------------------------------------

    pub fn tick(&self) -> u64 {
        self.tick
    }
    pub fn seed(&self) -> u64 {
        self.seed
    }
    pub fn armies(&self) -> &[Army] {
        &self.armies
    }
    /// Phase 116: tooling access (the `mod sandbox` refills its test army's storage). Never
    /// called by the sim, AI or netcode.
    pub fn armies_mut(&mut self) -> &mut [Army] {
        &mut self.armies
    }
    pub fn army(&self, id: ArmyId) -> Option<&Army> {
        self.armies.get(id as usize)
    }
    pub fn faction(&self, army: ArmyId) -> Option<&Faction> {
        self.army(army).and_then(|a| self.catalog.factions.get(a.faction))
    }
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }
    pub fn units(&self) -> impl Iterator<Item = &Unit> {
        self.units.values().filter(|u| u.alive)
    }
    pub fn unit(&self, id: UnitId) -> Option<&Unit> {
        self.units.get(&id).filter(|u| u.alive)
    }
    pub fn wrecks(&self) -> impl Iterator<Item = &Wreck> {
        self.wrecks.values()
    }
    pub fn projectiles(&self) -> impl Iterator<Item = &Projectile> {
        self.projectiles.values()
    }
    pub fn mass_points(&self) -> &[(i64, i64)] {
        &self.mass_points
    }
    pub fn hydro_points(&self) -> &[(i64, i64)] {
        &self.hydro_points
    }
    pub fn mass_claim(&self, idx: usize) -> Option<UnitId> {
        self.mass_claims.get(idx).copied().flatten()
    }
    pub fn hydro_claim(&self, idx: usize) -> Option<UnitId> {
        self.hydro_claims.get(idx).copied().flatten()
    }
    pub fn size(&self) -> (i64, i64) {
        self.size
    }
    pub fn grid(&self) -> &PathGrid {
        &self.grid
    }
    pub fn domain_grid(&self, domain: NavDomain) -> &PathGrid {
        match domain {
            NavDomain::Land => &self.grid,
            NavDomain::Naval => &self.naval_grid,
            NavDomain::Amphibious | NavDomain::Air => &self.amphib_grid,
        }
    }
    pub fn shots_fired(&self) -> u64 {
        self.shots_fired
    }
    pub fn kills(&self) -> u64 {
        self.kills
    }
    /// Phase 80: `(ship-vs-ship kills, naval units lost)` so far (statistics, not hashed).
    pub fn naval_stats(&self) -> (u64, u64) {
        (self.naval_kills, self.naval_lost)
    }
    pub fn paths_solved(&self) -> u64 {
        self.paths_solved
    }
    pub fn commands_applied(&self) -> u64 {
        self.commands_applied
    }
    /// Phase 74 (render-only): number of unit slots (live and dead), a cheap change marker for
    /// HUD caches keyed on the sim state.
    pub fn unit_slots(&self) -> usize {
        self.units.len()
    }
    pub fn commands_rejected(&self) -> u64 {
        self.commands_rejected
    }

    /// Phase 203: `Command::Build` orders of `army` refused by the builder rule
    /// ([`Skirmish::may_build`]).
    pub fn build_rule_refusals(&self, army: ArmyId) -> u64 {
        self.build_rule_refusals
            .range((army, String::new())..)
            .take_while(|((a, _), _)| *a == army)
            .map(|(_, n)| n)
            .sum()
    }

    /// Phase 203: every refused (army, structure type) with its count.
    pub fn build_rule_refusal_log(&self) -> &BTreeMap<(ArmyId, String), u64> {
        &self.build_rule_refusals
    }

    /// Phase 203 (rules 40): whether builder `b` of an army of faction `fi` may start
    /// structure `unit_type` — FA's rule: the builder's own blueprint lists it
    /// ([`Catalog::may_build_type`]); commanders only up to their engineering-suite tier.
    /// The build card ([`crate::command_card::unit_can_build`]) and the AIs use the same test.
    pub fn may_build(&self, b: &Unit, fi: usize, unit_type: &str) -> bool {
        self.catalog.unit_may_build(fi, b, unit_type)
    }

    /// Phase 38: actions per minute of `army` over the last [`APM_WINDOW_TICKS`] (or the
    /// elapsed game time if shorter). Counts accepted commands only.
    pub fn apm(&self, army: ArmyId) -> u32 {
        let cutoff = self.tick.saturating_sub(APM_WINDOW_TICKS);
        let n = self.apm_log.iter().filter(|&&(t, a)| a == army && t >= cutoff).count() as u64;
        let window = self.tick.clamp(TICK_HZ * 10, APM_WINDOW_TICKS);
        (n * 60 * TICK_HZ / window) as u32
    }

    /// Phase 38: live observer summary of one army: (mobile unit count, structure count,
    /// army value = summed mass cost of living mobile non-commander units, in whole mass).
    pub fn army_summary(&self, army: ArmyId) -> (u32, u32, i64) {
        let (mut mobile, mut structs, mut value) = (0u32, 0u32, 0i64);
        for u in self.units.values().filter(|u| u.alive && u.army == army) {
            if u.role.is_structure() {
                structs += 1;
            } else {
                mobile += 1;
                // The commander is priceless (and would swamp the comparison): not counted.
                if u.role != Role::Commander {
                    value += self.catalog.get(&u.type_id).map_or(0, |t| t.cost_mass);
                }
            }
        }
        (mobile, structs, value / SCALE)
    }
    pub fn result(&self) -> Option<GameResult> {
        self.result
    }
    pub fn commander_of(&self, army: ArmyId) -> Option<&Unit> {
        self.units().find(|u| u.army == army && u.role == Role::Commander)
    }

    pub fn desync_summary(&self) -> String {
        let mut s = format!("tick={} units={}", self.tick, self.units.len());
        for a in &self.armies {
            let cnt = self.units().filter(|u| u.army == a.id).count();
            let hp_sum: i64 = self.units().filter(|u| u.army == a.id).map(|u| u.hp / SCALE).sum();
            s.push_str(&format!(" | A{}: u={} hp={} M={} E={}", a.id, cnt, hp_sum, a.mass / SCALE, a.energy / SCALE));
        }
        s
    }

    /// Own live units whose centre lies in the axis-aligned rectangle.
    pub fn units_in_rect(&self, army: ArmyId, a: (i64, i64), b: (i64, i64)) -> Vec<UnitId> {
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
        let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
        self.units()
            .filter(|u| u.army == army && u.carried_by.is_none())
            .filter(|u| u.pos.x >= x0 && u.pos.x <= x1 && u.pos.y >= y0 && u.pos.y <= y1)
            .map(|u| u.id)
            .collect()
    }

    /// Nearest live unit near `p` (within `u.radius + pick_radius` for mobiles, or within
    /// `pick_radius` of the rectangular footprint box for structures), optionally restricted
    /// to `army_filter` or excluding `hostile_to` allies.
    pub fn unit_at(
        &self,
        p: (i64, i64),
        pick_radius: i64,
        army_filter: Option<ArmyId>,
        hostile_to: Option<ArmyId>,
    ) -> Option<UnitId> {
        let mut best: Option<(i128, UnitId)> = None;
        let host_team = hostile_to.and_then(|a| self.army(a).map(|x| x.team));
        let pick_sq = (pick_radius as i128) * (pick_radius as i128);
        let widest = self.snap_reach.any.max(self.snap_reach.footprint);
        self.spatial.for_each_in_radius(p.0, p.1, pick_radius + widest, |idx| {
            let u = &self.spatial_snap[idx as usize];
            if army_filter.is_some_and(|a| u.army != a)
                || hostile_to.is_some_and(|ha| {
                    !is_enemy_with_matrix(self.alliances.as_ref(), ha, host_team.unwrap_or(ha), u.army, u.team)
                })
            {
                return;
            }
            let hit = if u.is_struct {
                let dx = (p.0 - u.x).abs().saturating_sub(u.hx) as i128;
                let dy = (p.1 - u.y).abs().saturating_sub(u.hz) as i128;
                dx * dx + dy * dy <= pick_sq
            } else {
                let reach = (u.radius + pick_radius) as i128;
                dist_sq((u.x, u.y), p) <= reach * reach
            };
            if hit {
                let d2 = dist_sq((u.x, u.y), p);
                if best.is_none_or(|(bd, bid)| d2 < bd || (d2 == bd && u.id < bid)) {
                    best = Some((d2, u.id));
                }
            }
        });
        best.map(|(_, id)| id)
    }

    /// Nearest wreck to `p` within `max_dist`.
    pub fn wreck_at(&self, p: (i64, i64), max_dist: i64) -> Option<(UnitId, (i64, i64))> {
        let max_sq = (max_dist as i128) * (max_dist as i128);
        self.wrecks
            .values()
            .filter(|w| w.mass_left > 0)
            .map(|w| (dist_sq(p, (w.pos.x, w.pos.y)), w.id, (w.pos.x, w.pos.y)))
            .filter(|(d, _, _)| *d <= max_sq)
            .min()
            .map(|(_, id, pos)| (id, pos))
    }

    /// SEB-9: FA `RemoteViewing.OnTargetLocation` — point the Eye's satellite at `pos`.
    /// Sim-side only: no wire command yet (owner decision). Returns false unless the
    /// army's stored energy strictly exceeds the activation drain (`have > need`); every
    /// call (including a relocate) takes the drain.
    pub fn set_remote_view(&mut self, id: UnitId, pos: (i64, i64)) -> bool {
        let (army, drain) = match self.units.get(&id).filter(|u| u.alive) {
            Some(u) => match self.catalog.get(&u.type_id).and_then(|t| t.ext.remote_viewing) {
                Some(rv) => (u.army, rv.initial_drain),
                None => return false,
            },
            None => return false,
        };
        let a = &mut self.armies[army as usize];
        if a.energy <= drain {
            return false;
        }
        a.energy -= drain;
        self.units.get_mut(&id).unwrap().remote_view = Some(pos);
        true
    }

    /// Whether `u` can be ordered to Overcharge: every commander, and (rules 54, SEB-46) a
    /// unit whose blueprint carries an `OverCharge` weapon once its `Overcharge` enhancement is
    /// installed (FA `XSL0301_script.lua`: `CreateEnhancement('Overcharge')` adds
    /// `RULEUCC_Overcharge`; the Seraphim SCU is the only such unit in FA).
    pub fn can_overcharge(&self, u: &Unit) -> bool {
        u.role == Role::Commander
            || (u.enh.installed.iter().any(|(_, n)| n == "Overcharge")
                && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.overcharge.is_some()))
    }

    /// Fog-of-War & Radar classification from `viewer_army`'s perspective (shares allied intel).
    ///
    /// Phase 18 Intel II: omni reveals everything in range; cloaked units are invisible to
    /// vision; radar-stealthed units never show as radar blips; units aboard an enemy
    /// transport are hidden (the transport itself is what you see). SEB-9: sonar hears
    /// naval units (only) as blips.
    pub fn intel_visibility(&self, viewer_army: ArmyId, target: &Unit) -> IntelVisibility {
        if self.are_allies(viewer_army, target.army) {
            return IntelVisibility::Visible;
        }
        if target.carried_by.is_some() {
            return IntelVisibility::Hidden;
        }
        let tp = (target.pos.x, target.pos.y);
        // Phase 126: live control fields (and Listening Arrays) detect stealthed / cloaked enemies.
        if self.fields().is_some() && self.field_detects(viewer_army, tp) {
            return IntelVisibility::Visible;
        }
        let mut radar_hit = false;
        for u in self.units() {
            if !self.are_allies(viewer_army, u.army) || u.carried_by.is_some() {
                continue;
            }
            let d2 = dist_sq((u.pos.x, u.pos.y), tp);
            if u.omni_radius > 0 && !u.maint_stalled {
                let omni = (u.omni_radius + target.radius) as i128;
                if d2 <= omni * omni {
                    return IntelVisibility::Visible;
                }
            }
            let vis = (u.vision_radius + target.radius) as i128;
            if d2 <= vis * vis && !target.cloaked {
                return IntelVisibility::Visible;
            }
            // SEB-9: an Eye's satellite sees around its target — plain vision, off while
            // upkeep stalls (`maint_stalled`, the `DisableResourceMonitor` path).
            if let Some((rx, ry)) = u.remote_view
                && !u.maint_stalled
                && let Some(rv) = self.catalog.get(&u.type_id).and_then(|t| t.ext.remote_viewing)
            {
                let sat = (rv.radius + target.radius) as i128;
                if dist_sq((rx, ry), tp) <= sat * sat && !target.cloaked {
                    return IntelVisibility::Visible;
                }
            }
            if u.radar_radius > 0 && !u.maint_stalled && !target.radar_stealth {
                let rad = (u.radar_radius + target.radius) as i128;
                if d2 <= rad * rad {
                    radar_hit = true;
                }
            }
            // SEB-9: sonar hears naval units (only) as blips — the shore launchers
            // and sonar stations that carry no radar still see ships.
            if !target.radar_stealth && !u.maint_stalled && target.domain == NavDomain::Naval && u.sonar_radius > 0 {
                let son = (u.sonar_radius + target.radius) as i128;
                if d2 <= son * son {
                    radar_hit = true;
                }
            }
        }
        if radar_hit { IntelVisibility::RadarBlip } else { IntelVisibility::Hidden }
    }

    /// Phase 18: false radar contacts created by enemy jammers, as seen by `viewer_army`.
    ///
    /// Pure query (never touches sim state or the RNG): each jammer projects
    /// `JammerBlips` blips at hash-derived offsets within its `JamRadius`, re-rolled every
    /// [`JAMMER_BLIP_PERIOD`] ticks. A blip shows only where the viewer's team has radar
    /// coverage but no vision.
    pub fn jammer_blips(&self, viewer_army: ArmyId) -> Vec<(i64, i64)> {
        let mut out = Vec::new();
        let sensors: Vec<(i64, i64, i64, i64)> = self
            .units()
            .filter(|u| self.are_allies(viewer_army, u.army) && u.carried_by.is_none())
            .map(|u| (u.pos.x, u.pos.y, u.vision_radius, if u.maint_stalled { 0 } else { u.radar_radius }))
            .collect();
        let epoch = self.tick / JAMMER_BLIP_PERIOD;
        for u in self.units() {
            if self.are_allies(viewer_army, u.army) || u.carried_by.is_some() {
                continue;
            }
            let spec = self.catalog.get(&u.type_id).map(|t| &t.ext.intel);
            let (mut n, (mut rmin, mut rmax)) = spec.map(|i| (i.jammer_blips, i.jam_radius)).unwrap_or((0, (0, 0)));
            if u.enh.jammer_radius > 0 && !u.enh.stalled {
                n = n.max(3);
                rmax = rmax.max(u.enh.jammer_radius);
                rmin = rmin.min(rmax / 2);
            }
            if n == 0 || rmax <= 0 {
                continue;
            }
            for i in 0..n {
                let mut h: u64 = 0xCBF2_9CE4_8422_2325;
                Self::mix(&mut h, &u.id.to_le_bytes());
                Self::mix(&mut h, &i.to_le_bytes());
                Self::mix(&mut h, &epoch.to_le_bytes());
                let angle = (h % 6283) as i64;
                let span = (rmax - rmin).max(1);
                let r = rmin + ((h >> 16) % span as u64) as i64;
                let (c, s) = Self::cos_sin_mrad(angle);
                let p = self.clamp_to_map(u.pos.x + r * c / SCALE, u.pos.y + r * s / SCALE);
                let mut radar = false;
                let mut seen = false;
                for &(sx, sy, vis, rad) in &sensors {
                    let d2 = dist_sq((sx, sy), p);
                    if d2 <= (vis as i128) * (vis as i128) {
                        seen = true;
                        break;
                    }
                    if rad > 0 && d2 <= (rad as i128) * (rad as i128) {
                        radar = true;
                    }
                }
                if radar && !seen {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Phase 24 build card for a live unit: the data-driven [`Catalog::build_options`] of
    /// its type, minus ACU `Build` options above its current engineering-suite tier.
    /// Every returned option is accepted by the matching `Command` (Build / Produce /
    /// Upgrade) unless placement, resources or the unit cap stop it.
    pub fn build_options(&self, id: UnitId) -> Vec<&roster::BuildOption> {
        let Some(u) = self.unit(id) else {
            return Vec::new();
        };
        let max_tier = if u.role == Role::Commander { u.enh.engineering_tier.max(1) } else { 4 };
        self.catalog
            .build_options(&u.type_id)
            .iter()
            .filter(|o| self.catalog.types.contains_key(&o.id))
            .filter(|o| o.kind != roster::BuildKind::Build || o.tier <= max_tier)
            .collect()
    }

    /// Phase 18: units counted against the unit cap (live units plus started constructions).
    pub fn army_unit_count(&self, army: ArmyId) -> u32 {
        self.units.values().filter(|u| u.alive && u.army == army).map(|u| 1 + u32::from(Self::job_spawns_unit(u))).sum()
    }

    /// Whether `u`'s current construction job will spawn a new unit (not an in-place
    /// upgrade or enhancement).
    fn job_spawns_unit(u: &Unit) -> bool {
        u.build.is_some() && !matches!(u.orders.front(), Some(UnitOrder::Upgrade(_) | UnitOrder::Enhance(_)))
    }

    /// Phase 18: whether `army` is at its unit cap (honours Phase 99 `SetIgnoreArmyUnitCap` / `SetArmyUnitCap`).
    pub fn at_unit_cap(&self, army: ArmyId) -> bool {
        if (army as usize) < MAX_ARMIES && ((self.script_ignore_unit_cap >> army) & 1) != 0 {
            return false;
        }
        let cap = self.script_army_caps.get(&army).copied().unwrap_or(self.options.unit_cap);
        cap > 0 && self.army_unit_count(army) >= cap
    }

    /// Phase 18: enhancements unit `id` could start right now (blueprint order).
    pub fn available_enhancements(&self, id: UnitId) -> Vec<&EnhancementSpec> {
        let Some(u) = self.unit(id) else {
            return Vec::new();
        };
        let Some(t) = self.catalog.get(&u.type_id) else {
            return Vec::new();
        };
        t.ext.enhancements.iter().filter(|e| Self::enhancement_allowed(&u.type_id, &u.enh, e)).collect()
    }

    /// Slot rules: a slot holds one enhancement; a new one needs an empty slot (and no
    /// prerequisite) or must directly follow the prerequisite currently installed there.
    /// Removals need their prerequisite installed. SEB-9: shoulder-pod drones are
    /// invisible to slot occupancy.
    fn enhancement_allowed(type_id: &str, state: &EnhancementState, e: &EnhancementSpec) -> bool {
        let has = |n: &str| state.installed.iter().any(|(_, m)| m == n);
        if !e.is_removal() && has(&e.name) {
            return false;
        }
        // SEB-9: shoulder-pod drones are invisible to slot occupancy — FA runs both
        // ACU pods plus shield/teleporter side by side in one slot.
        let is_pod = |n: &str| abilities::is_pod_enh(type_id, n);
        let cur = state.installed.iter().find(|(s, n)| *s == e.slot && !is_pod(n)).map(|(_, n)| n.as_str());
        if e.is_removal() {
            return e.prerequisite.as_deref().is_some_and(|p| cur == Some(p) || (is_pod(p) && has(p)));
        }
        if is_pod(&e.name) {
            return e.prerequisite.as_deref().is_none_or(has);
        }
        match (cur, e.prerequisite.as_deref()) {
            (Some(c), _) if c == e.name => false,
            (None, None) => true,
            (Some(c), Some(p)) => c == p,
            _ => false,
        }
    }

    /// Phase 18: transport classes of the passengers aboard `transport`.
    pub fn cargo_classes(&self, transport: UnitId) -> Vec<u8> {
        self.units
            .get(&transport)
            .map(|t| {
                t.cargo
                    .iter()
                    .filter_map(|c| self.units.get(c))
                    .filter(|c| c.alive)
                    .map(|c| self.catalog.get(&c.type_id).map(|ct| ct.ext.transport_class).unwrap_or(1))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Phase 18: whether `passenger` may board `transport` right now (capacity, classes,
    /// commander rule, same army).
    pub fn can_board(&self, passenger: UnitId, transport: UnitId) -> bool {
        let (Some(p), Some(t)) = (self.unit(passenger), self.unit(transport)) else {
            return false;
        };
        if p.army != t.army || p.carried_by.is_some() || t.carried_by.is_some() || passenger == transport {
            return false;
        }
        // Phase 125: deployed or transitioning deployables must fold before boarding.
        if p.salv.deployed || p.salv.deploy_timer > 0 || p.salv.swap.is_some() {
            return false;
        }
        let Some(spec) = self.catalog.get(&t.type_id).and_then(|x| x.ext.transport.as_ref()) else {
            return false;
        };
        let class = self.catalog.get(&p.type_id).map(|x| x.ext.transport_class).unwrap_or(0);
        if class == 0 || (p.role == Role::Commander && !spec.carries_commander) {
            return false;
        }
        spec.fits(&self.cargo_classes(transport), class)
    }

    /// Nearest unclaimed mass point to `p` within `max_dist` (milli).
    pub fn nearest_free_mass_point(&self, p: (i64, i64), max_dist: i64) -> Option<(usize, (i64, i64))> {
        let max_sq = (max_dist as i128) * (max_dist as i128);
        self.mass_points
            .iter()
            .enumerate()
            .filter(|(i, _)| self.mass_claims[*i].is_none())
            .map(|(i, &m)| (dist_sq(p, m), i, m))
            .filter(|(d, _, _)| *d <= max_sq)
            .min()
            .map(|(_, i, m)| (i, m))
    }

    /// Nearest unclaimed hydrocarbon point to `p` within `max_dist` (milli).
    pub fn nearest_free_hydro_point(&self, p: (i64, i64), max_dist: i64) -> Option<(usize, (i64, i64))> {
        let max_sq = (max_dist as i128) * (max_dist as i128);
        self.hydro_points
            .iter()
            .enumerate()
            .filter(|(i, _)| self.hydro_claims.get(*i).copied().flatten().is_none())
            .map(|(i, &h)| (dist_sq(p, h), i, h))
            .filter(|(d, _, _)| *d <= max_sq)
            .min()
            .map(|(_, i, h)| (i, h))
    }

    /// Terrain-only path grid used to test whether ground/water under a structure box is
    /// buildable (never the structure-stamped grid, so buildings can stand flush even when
    /// sharing a 4 m path cell).
    fn site_terrain_grid(&self, t: &UnitType) -> &PathGrid {
        if t.role == Role::NavalFactory || t.ext.water_only || (t.domain == NavDomain::Naval && !t.role.is_structure())
        {
            &self.base_naval
        } else {
            &self.base_grid
        }
    }

    /// Standard keepout box around a mass deposit (matches FA's 2×2 extractor skirt).
    const fn mass_point_box(m: (i64, i64)) -> RectBox {
        RectBox::from_center(m.0, m.1, (SCALE, SCALE))
    }

    /// Standard keepout box around a hydrocarbon vent (matches FA's 6×6 hydro skirt).
    const fn hydro_point_box(h: (i64, i64)) -> RectBox {
        RectBox::from_center(h.0, h.1, (3 * SCALE, 3 * SCALE))
    }

    /// Active construction-site boxes (builders laying new structures, excluding in-place
    /// upgrades and enhancements).
    fn active_site_boxes(&self) -> impl Iterator<Item = RectBox> + '_ {
        self.units().filter_map(|u| {
            if !self.is_constructor(u) {
                return None;
            }
            if matches!(u.orders.front(), Some(UnitOrder::Upgrade(_) | UnitOrder::Enhance(_))) {
                return None;
            }
            let j = u.build.as_ref()?;
            let half = self.catalog.get(&j.unit_type).map(UnitType::box_half).unwrap_or((SCALE / 2, SCALE / 2));
            Some(RectBox::from_center(j.x, j.y, half))
        })
    }

    /// The footprint boxes of the structures `army`'s builders are laying right now (started
    /// sites, no in-place upgrades), ascending builder id. Read by the renderer for the build
    /// grid around a site; nothing in the simulation reads it.
    pub fn structure_site_boxes(&self, army: ArmyId) -> Vec<RectBox> {
        self.units()
            .filter(|u| u.alive && u.army == army && u.carried_by.is_none() && self.is_constructor(u))
            .filter(|u| !matches!(u.orders.front(), Some(UnitOrder::Upgrade(_) | UnitOrder::Enhance(_))))
            .filter_map(|u| {
                let j = u.build.as_ref()?;
                let t = self.catalog.get(&j.unit_type)?;
                t.role.is_structure().then(|| RectBox::from_center(j.x, j.y, t.box_half()))
            })
            .collect()
    }

    /// Phase 60: whether a structure of `type_id` may be placed at `(x, y)` using exact
    /// rectangular box-vs-box tests. Overlapping boxes are rejected; touching boxes are
    /// accepted so buildings can stand flush against each other.
    pub fn site_is_free(&self, type_id: &str, x: i64, y: i64) -> bool {
        let Some(t) = self.catalog.get(type_id) else {
            return false;
        };
        let half = t.box_half();
        let rect = RectBox::from_center(x, y, half);
        if rect.x0 < 0 || rect.z0 < 0 || rect.x1 > self.size.0 || rect.z1 > self.size.1 {
            return false;
        }
        let check_grid = self.site_terrain_grid(t);
        let nx = t.skirt_cells.0.max(1);
        let nz = t.skirt_cells.1.max(1);
        for iz in 0..nz {
            let cz = rect.z0 + iz as i64 * SCALE + SCALE / 2;
            for ix in 0..nx {
                let cx = rect.x0 + ix as i64 * SCALE + SCALE / 2;
                let (gx, gz) = check_grid.world_to_cell(cx, cz);
                if check_grid.is_blocked(gx, gz) {
                    return false;
                }
            }
        }
        let overlaps_structure =
            self.units().any(|u| u.role.is_structure() && u.carried_by.is_none() && rect.overlaps(&u.footprint_box()));
        if overlaps_structure || self.active_site_boxes().any(|b| rect.overlaps(&b)) {
            return false;
        }
        if t.role != Role::Extractor && self.mass_points.iter().any(|&m| rect.overlaps(&Self::mass_point_box(m))) {
            return false;
        }
        if t.role != Role::Hydro && self.hydro_points.iter().any(|&h| rect.overlaps(&Self::hydro_point_box(h))) {
            return false;
        }
        true
    }

    /// Phase 60: per-cell buildability grid for placing `type_id` centred at `(x, y)`.
    /// `grid.all_free()` is strictly equivalent to `self.site_is_free(type_id, x, y)`.
    pub fn site_cell_grid(&self, type_id: &str, x: i64, y: i64) -> Option<SiteCellGrid> {
        let t = self.catalog.get(type_id)?;
        let half = t.box_half();
        let rect = RectBox::from_center(x, y, half);
        let nx = t.skirt_cells.0.max(1);
        let nz = t.skirt_cells.1.max(1);
        let check_grid = self.site_terrain_grid(t);

        let mut blockers: Vec<RectBox> = Vec::new();
        for u in self.units() {
            if u.role.is_structure() && u.carried_by.is_none() {
                let b = u.footprint_box();
                if rect.overlaps(&b) {
                    blockers.push(b);
                }
            }
        }
        for b in self.active_site_boxes() {
            if rect.overlaps(&b) {
                blockers.push(b);
            }
        }
        if t.role != Role::Extractor {
            for &m in &self.mass_points {
                let b = Self::mass_point_box(m);
                if rect.overlaps(&b) {
                    blockers.push(b);
                }
            }
        }
        if t.role != Role::Hydro {
            for &h in &self.hydro_points {
                let b = Self::hydro_point_box(h);
                if rect.overlaps(&b) {
                    blockers.push(b);
                }
            }
        }

        let mut cells = Vec::with_capacity((nx * nz) as usize);
        for iz in 0..nz {
            let z0 = rect.z0 + iz as i64 * SCALE;
            let z1 = z0 + SCALE;
            let cz = z0 + SCALE / 2;
            for ix in 0..nx {
                let x0 = rect.x0 + ix as i64 * SCALE;
                let x1 = x0 + SCALE;
                let cx = x0 + SCALE / 2;
                let cb = RectBox { x0, z0, x1, z1 };
                let in_bounds = x0 >= 0 && z0 >= 0 && x1 <= self.size.0 && z1 <= self.size.1;
                let terrain_ok = in_bounds && {
                    let (gx, gz) = check_grid.world_to_cell(cx, cz);
                    !check_grid.is_blocked(gx, gz)
                };
                let clear = terrain_ok && !blockers.iter().any(|b| cb.overlaps(b));
                cells.push(clear);
            }
        }
        Some(SiteCellGrid { rect, nx, nz, cells })
    }

    /// Phase 60: snaps a candidate build position `(x, y)` to FA's build grid (extractors to
    /// nearest free mass point, hydros to nearest free hydro point, everything else to odd
    /// cell centres / even cell corners, clamped inside the map).
    pub fn snap_build_pos(&self, type_id: &str, x: i64, y: i64) -> (i64, i64) {
        let Some(t) = self.catalog.get(type_id) else {
            return self.clamp_to_map(x, y);
        };
        if t.role == Role::Extractor
            && let Some((_, p)) = self.snap_extractor(x, y)
        {
            return p;
        }
        if t.role == Role::Hydro
            && let Some((_, p)) = self.snap_hydro(x, y)
        {
            return p;
        }
        let (hx, hz) = t.box_half();
        let cx = x.clamp(hx, (self.size.0 - hx).max(hx));
        let cz = y.clamp(hz, (self.size.1 - hz).max(hz));
        let (mut sx, mut sz) = t.snap_pos(cx, cz);
        if sx - hx < 0 {
            sx += SCALE;
        } else if sx + hx > self.size.0 {
            sx -= SCALE;
        }
        if sz - hz < 0 {
            sz += SCALE;
        } else if sz + hz > self.size.1 {
            sz -= SCALE;
        }
        (sx, sz)
    }

    /// Phase 60: flush neighbour ring slots around live structure `anchor_id` for placing
    /// `build_type`, paired with whether each slot passes `site_is_free`.
    pub fn adjacency_ring_slots(&self, anchor_id: UnitId, build_type: &str) -> Vec<((i64, i64), bool)> {
        let (Some(anchor), Some(bt)) = (self.unit(anchor_id), self.catalog.get(build_type)) else {
            return Vec::new();
        };
        if !anchor.role.is_structure() || !bt.role.is_structure() {
            return Vec::new();
        }
        ring_slots_around_box(anchor.footprint_box(), bt.box_half())
            .into_iter()
            .map(|p| (p, self.site_is_free(build_type, p.0, p.1)))
            .collect()
    }

    /// Snap a requested extractor site to the nearest free mass point.
    pub fn snap_extractor(&self, x: i64, y: i64) -> Option<(usize, (i64, i64))> {
        self.nearest_free_mass_point((x, y), MASS_SNAP)
    }

    /// Snap a requested hydro site to the nearest free hydrocarbon marker.
    pub fn snap_hydro(&self, x: i64, y: i64) -> Option<(usize, (i64, i64))> {
        self.nearest_free_hydro_point((x, y), MASS_SNAP * 2)
    }

    // ----- input ---------------------------------------------------------------

    /// Queue a command for the next tick.
    pub fn issue(&mut self, army: ArmyId, cmd: Command) {
        self.pending.push((army, cmd));
    }

    /// Applies an external command directly (used by replay / lockstep turn sync).
    pub fn apply_command_direct(&mut self, army: ArmyId, cmd: Command) -> bool {
        let ok = self.army(army).is_some_and(|a| !a.defeated) && self.apply_command(army, cmd.bounded());
        if ok {
            self.commands_applied += 1;
            self.apm_log.push_back((self.tick, army));
            let cutoff = self.tick.saturating_sub(APM_WINDOW_TICKS);
            while self.apm_log.front().is_some_and(|&(t, _)| t < cutoff) {
                self.apm_log.pop_front();
            }
        } else {
            self.commands_rejected += 1;
        }
        ok
    }

    pub fn pending_commands(&self) -> usize {
        self.pending.len()
    }

    /// Commands queued for the next tick (read-only; used for order acknowledgements).
    pub fn pending_view(&self) -> &[(ArmyId, Command)] {
        &self.pending
    }

    pub fn drain_pending(&mut self) -> Vec<(ArmyId, Command)> {
        std::mem::take(&mut self.pending)
    }

    fn owned_mobiles(&self, army: ArmyId, ids: &[UnitId]) -> Vec<UnitId> {
        let mut v: Vec<UnitId> = ids
            .iter()
            .copied()
            .filter(|id| {
                self.unit(*id).is_some_and(|u| {
                    u.army == army && u.speed > 0 && (u.carried_by.is_none() || self.is_staging_docked(u))
                })
            })
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    fn owned_builders(&self, army: ArmyId, ids: &[UnitId]) -> Vec<UnitId> {
        let mut v: Vec<UnitId> = ids
            .iter()
            .copied()
            .filter(|id| {
                self.unit(*id).is_some_and(|u| u.army == army && u.role.is_builder() && u.carried_by.is_none())
            })
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Formation slot `i` of `n` around `(x, y)` (square grid, row-major).
    pub fn formation_slot(i: usize, n: usize, x: i64, y: i64) -> (i64, i64) {
        if n <= 1 {
            return (x, y);
        }
        let cols = (isqrt(n as i128) as usize).max(1);
        let cols = if cols * cols < n { cols + 1 } else { cols };
        let rows = n.div_ceil(cols);
        let c = (i % cols) as i64;
        let r = (i / cols) as i64;
        let ox = (c * 2 - (cols as i64 - 1)) * FORMATION_SPACING / 2;
        let oy = (r * 2 - (rows as i64 - 1)) * FORMATION_SPACING / 2;
        (x + ox, y + oy)
    }

    /// Pure integer `(cos, sin)` scaled by `SCALE` (1000) for `angle_mrad` (milliradians).
    fn cos_sin_mrad(angle_mrad: i64) -> (i64, i64) {
        const TWO_PI: i64 = 6283;
        const PI: i64 = 3142;
        const HALF_PI: i64 = 1571;
        let mut a = angle_mrad.rem_euclid(TWO_PI);
        if a > PI {
            a -= TWO_PI;
        }
        let (x, sin_sign, cos_sign) = if a >= 0 {
            if a <= HALF_PI { (a, 1i64, 1i64) } else { (PI - a, 1i64, -1i64) }
        } else if a >= -HALF_PI {
            (-a, -1i64, 1i64)
        } else {
            (PI + a, -1i64, -1i64)
        };
        let eval_sin = |u: i64| -> i64 {
            let s = SCALE as i128;
            let u128 = u as i128;
            let u2 = u128 * u128 / s;
            let u3 = u2 * u128 / s;
            let u5 = u3 * u2 / s;
            let u7 = u5 * u2 / s;
            ((u128 - u3 / 6 + u5 / 120 - u7 / 5040) as i64).clamp(0, SCALE)
        };
        let s = eval_sin(x) * sin_sign;
        let c = eval_sin((HALF_PI - x).max(0)) * cos_sign;
        (c, s)
    }

    /// Rotated formation slot around `(x, y)` oriented by `facing_mrad`.
    pub fn rotated_formation_slot(i: usize, n: usize, x: i64, y: i64, facing_mrad: i64, spacing: i64) -> (i64, i64) {
        if n <= 1 {
            return (x, y);
        }
        let sp = spacing.max(2 * SCALE);
        let cols = (isqrt(n as i128) as usize).max(1);
        let cols = if cols * cols < n { cols + 1 } else { cols };
        let rows = n.div_ceil(cols);
        let c = (i % cols) as i64;
        let r = (i / cols) as i64;
        let lx = (c * 2 - (cols as i64 - 1)) * sp / 2;
        let ly = (r * 2 - (rows as i64 - 1)) * sp / 2;
        let (cos_a, sin_a) = Self::cos_sin_mrad(facing_mrad);
        let rx = ((lx as i128 * cos_a as i128 - ly as i128 * sin_a as i128) / SCALE as i128) as i64;
        let ry = ((lx as i128 * sin_a as i128 + ly as i128 * cos_a as i128) / SCALE as i128) as i64;
        (x + rx, y + ry)
    }

    /// Phase 98: the `k`-th rally slot around `centre`: the centre, then rings of 6, 12, 18, …
    /// slots 3 m apart (cycling after 61 units).
    pub fn rally_spread_slot(centre: (i64, i64), k: u32) -> (i64, i64) {
        let mut k = (k % 61) as i64;
        if k == 0 {
            return centre;
        }
        let mut ring = 1i64;
        while k > 6 * ring {
            k -= 6 * ring;
            ring += 1;
        }
        let angle = (k - 1) * combat::TWO_PI_MRAD / (6 * ring) + ring * 260;
        let (c, sn) = Self::cos_sin_mrad(angle);
        let r = ring * FORMATION_SPACING;
        (centre.0 + c * r / SCALE, centre.1 + sn * r / SCALE)
    }

    /// Phase 98: rank of an aircraft in its block: short-ranged ones in front, long-ranged ones
    /// behind them, unarmed ones at the back.
    fn air_rank(u: &Unit) -> u8 {
        if u.weapons.is_empty() {
            2
        } else if u.max_range > 28 * SCALE {
            1
        } else {
            0
        }
    }

    /// Issue #44 (rules 58): what a surface unit does in a formation block, from its blueprint
    /// categories; without them (test catalogs, mods) from its weapons and shield.
    fn slot_role(&self, u: &Unit) -> formation::SlotRole {
        use formation::SlotRole as R;
        let cats = self.catalog.get(&u.type_id).map_or(&[][..], |t| &t.ext.categories);
        let has = |names: &[&str]| cats.iter().any(|c| names.contains(&c.as_str()));
        if u.domain == NavDomain::Naval {
            let ships: [(&[&str], R); 6] = [
                (&["T1SUBMARINE", "T2SUBMARINE"], R::Submarine),
                (&["FRIGATE", "LIGHTBOAT"], R::Frigate),
                (&["DESTROYER"], R::Destroyer),
                (&["BATTLESHIP"], R::Battleship),
                (&["CRUISER"], R::Cruiser),
                (&["NAVALCARRIER"], R::Carrier),
            ];
            let known = ships.iter().find(|(names, _)| has(names)).map(|s| s.1);
            return known.unwrap_or(if u.weapons.is_empty() || has(&["NUKESUB", "MOBILESONAR", "DEFENSIVEBOAT"]) {
                R::Auxiliary
            } else {
                R::Frigate
            });
        }
        let indirect = if cats.is_empty() {
            u.max_range > 28 * SCALE
        } else {
            has(&["ARTILLERY", "INDIRECTFIRE"]) || (!has(&["DIRECTFIRE"]) && u.max_range > 28 * SCALE)
        };
        if u.role.is_builder() {
            R::Engineer
        } else if u.role == Role::Experimental && !u.weapons.is_empty() {
            R::Experimental
        } else if u.shield_radius > 0 && u.weapons.is_empty() {
            R::Shield
        } else if u.weapons.is_empty() || has(&["SCOUT"]) {
            R::Utility
        } else if u.can_fire_aa && !u.can_fire_surface {
            R::AntiAir
        } else if indirect {
            R::Artillery
        } else {
            R::Direct
        }
    }

    /// Phase 98: `goal` if unit `id` can reach it on its layer, else the centre of the nearest
    /// reachable cell (a land unit sent into the sea stops on the shore, a ship sent inland at
    /// the coast, a hover unit to an unreachable plateau at its foot). Aircraft: unchanged.
    fn reachable_goal(&mut self, id: UnitId, goal: (i64, i64)) -> (i64, i64) {
        self.reachable_goal_avoiding(id, goal, &mut BTreeSet::new(), &BTreeSet::new())
    }

    /// [`Self::reachable_goal`] that never hands out a stand-in cell twice (`taken` collects
    /// the stand-ins of one command). Phase 190 (rules 35): nor a cell in `reserved` (the open
    /// cells the command's other slots already stand in), so a slot moved off a building does
    /// not land on top of a neighbour's slot (two units then fight over one spot every tick).
    fn reachable_goal_avoiding(
        &mut self,
        id: UnitId,
        goal: (i64, i64),
        taken: &mut BTreeSet<(u32, u32)>,
        reserved: &BTreeSet<(u32, u32)>,
    ) -> (i64, i64) {
        let Some((layer, pos)) = self.units.get(&id).and_then(|u| Self::unit_layer(u).map(|l| (l, (u.pos.x, u.pos.y))))
        else {
            return goal;
        };
        let hier = self.hierarchy(layer);
        let grid = self.layer_grid(layer);
        let Some(from) = hier.nearest_open(grid.world_to_cell(pos.0, pos.1), 3) else {
            return goal;
        };
        let gcell = grid.world_to_cell(goal.0, goal.1);
        match hier.nearest_reachable_avoiding(from, gcell, taken) {
            Some(c) if c != gcell => {
                let c = if reserved.is_empty() {
                    c
                } else {
                    let avoid: BTreeSet<(u32, u32)> = taken.union(reserved).copied().collect();
                    hier.nearest_reachable_avoiding(from, gcell, &avoid).filter(|&r| r != gcell).unwrap_or(c)
                };
                taken.insert(c);
                grid.cell_to_world(c.0, c.1)
            }
            _ => goal,
        }
    }

    /// Phase 98: group `Move` / `AttackMove` / `FormationMove`. Air, naval and other surface
    /// units each get a slot block around the destination (rows across the travel direction;
    /// surface units by [`Self::slot_role`] in the compact travel block for a `Move`, in the
    /// wide attack block for an `AttackMove`; `FormationMove` keeps its explicit line), slots
    /// are made reachable, and non-queued groups of two or more surface units march as one
    /// [`Formation`] at their slowest member's speed.
    fn group_move(
        &mut self,
        army: ArmyId,
        units: &[UnitId],
        dest: (i64, i64),
        attack: bool,
        shape: Option<(i64, i64)>,
        queue: bool,
    ) -> bool {
        let ids = self.owned_mobiles(army, units);
        if ids.is_empty() {
            return false;
        }
        let shaped: BTreeMap<UnitId, (i64, i64)> = match shape {
            Some((facing, spacing)) => ids
                .iter()
                .enumerate()
                .map(|(i, &id)| (id, Self::rotated_formation_slot(i, ids.len(), dest.0, dest.1, facing, spacing)))
                .collect(),
            None => BTreeMap::new(),
        };
        // 0 = surface (land / amphibious / hover), 1 = naval, 2 = air.
        let mut classes: [Vec<UnitId>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for &id in &ids {
            let k = match self.units[&id].domain {
                NavDomain::Air => 2,
                NavDomain::Naval => 1,
                _ => 0,
            };
            classes[k].push(id);
        }
        for (k, members) in classes.iter().enumerate() {
            if members.is_empty() {
                continue;
            }
            let info: Vec<(UnitId, (i64, i64), u8)> = members
                .iter()
                .map(|id| {
                    let u = &self.units[id];
                    (u.id, (u.pos.x, u.pos.y), Self::air_rank(u))
                })
                .collect();
            let centre = formation::centroid(info.iter().map(|i| i.1));
            let max_r = members.iter().map(|id| self.units[id].radius).max().unwrap_or(0);
            let spacing = shape.map_or((2 * max_r + SCALE).max(FORMATION_SPACING), |(_, sp)| sp.max(2 * SCALE));
            // Issue #44 (rules 58): the slots of a surface group and how far they reach.
            let roles: Vec<formation::SlotUnit> = members
                .iter()
                .map(|id| {
                    let u = &self.units[id];
                    formation::SlotUnit { id: u.id, pos: (u.pos.x, u.pos.y), role: self.slot_role(u), tier: u.tier }
                })
                .collect();
            let preset = if attack { formation::Preset::Attack } else { formation::Preset::Growth };
            let block = |at, fwd| formation::preset_slots(&roles, preset, k == 1, at, fwd, spacing);
            // Phase 190 (rules 35): a destination within the block's own extent keeps the
            // group's facing (the mean hull heading). The centroid -> destination direction
            // there only reflects the uneven last row, so every re-issued gather order turned
            // the block around and sent each member through it (the "shaking" hover block).
            let reach = if k == 2 || shape.is_some() {
                (isqrt(members.len() as i128).max(1) + 1) * spacing / 2
            } else {
                block(dest, (0, SCALE)).1
            };
            let near = reach + spacing;
            let in_place = dist_sq(centre, dest) <= (near as i128) * (near as i128);
            let fwd = if in_place {
                // The block's last facing (lowest member id that has one), else the mean hull
                // heading.
                let kept = members.iter().find_map(|id| self.units[id].block_facing);
                let (sx, sy) = members.iter().fold((0i64, 0i64), |(sx, sy), id| {
                    let (c, s) = Self::cos_sin_mrad(self.units[id].heading_mrad);
                    (sx + s, sy + c)
                });
                kept.unwrap_or_else(|| {
                    formation::unit_dir((0, 0), (sx, sy), formation::unit_dir(centre, dest, (0, SCALE)))
                })
            } else {
                formation::unit_dir(centre, dest, (0, SCALE))
            };
            let raw: Vec<(UnitId, (i64, i64))> = if shape.is_some() {
                members.iter().map(|id| (*id, shaped[id])).collect()
            } else if k == 2 {
                formation::layout_slots(&info, dest, fwd, spacing)
            } else {
                block(dest, fwd).0
            };
            let mut slots: Vec<formation::MemberStart> = Vec::with_capacity(raw.len());
            let mut taken = BTreeSet::new();
            let reserved: BTreeSet<(u32, u32)> = raw
                .iter()
                .filter_map(|&(id, (sx, sy))| {
                    let l = Self::unit_layer(self.units.get(&id)?)?;
                    let p = self.clamp_cmd(sx, sy);
                    let g = self.layer_grid(l);
                    let c = g.world_to_cell(p.0, p.1);
                    (!g.is_blocked(c.0, c.1)).then_some(c)
                })
                .collect();
            // Phase 190 (rules 39): stand-ins are handed out in slot order (not member order) and,
            // for a destination within the block's own extent (a gather / rally re-issued where
            // the block stands), a member already holding (or standing on) one of the command's
            // final slots keeps it, so the AI re-issuing the same move does not swap units
            // between stand-ins. Moves elsewhere hand out slots by layout as before.
            let n = raw.len();
            let mut by_slot: Vec<usize> = (0..n).collect();
            by_slot.sort_by_key(|&i| (raw[i].1, raw[i].0));
            let mut finals = vec![(0, 0); n];
            for i in by_slot {
                let (id, (sx, sy)) = raw[i];
                let p = self.clamp_cmd(sx, sy);
                finals[i] = self.reachable_goal_avoiding(id, p, &mut taken, &reserved);
            }
            let mut pick: Vec<Option<usize>> = vec![None; n];
            if !queue && in_place {
                let mut free = vec![true; n];
                let near = (spacing / 2) as i128;
                for (k, &(id, _)) in raw.iter().enumerate() {
                    let u = &self.units[&id];
                    let at = match u.orders.front() {
                        Some(UnitOrder::Move { x, y } | UnitOrder::AttackMove { x, y }) => Some((*x, *y)),
                        None if !u.moving => Some((u.pos.x, u.pos.y)),
                        _ => None,
                    };
                    let Some(at) = at else { continue };
                    if let Some(j) = (0..n)
                        .filter(|&j| free[j] && dist_sq(finals[j], at) <= near * near)
                        .min_by_key(|&j| (dist_sq(finals[j], at), j))
                    {
                        free[j] = false;
                        pick[k] = Some(j);
                    }
                }
                for k in 0..n {
                    if pick[k].is_none() {
                        let j = if free[k] { k } else { (0..n).find(|&j| free[j]).unwrap_or(k) };
                        free[j] = false;
                        pick[k] = Some(j);
                    }
                }
            }
            for (k, &(id, _)) in raw.iter().enumerate() {
                let p = finals[pick[k].unwrap_or(k)];
                let order =
                    if attack { UnitOrder::AttackMove { x: p.0, y: p.1 } } else { UnitOrder::Move { x: p.0, y: p.1 } };
                self.push_order(id, order, queue);
                let u = &self.units[&id];
                slots.push((id, p, (u.pos.x, u.pos.y)));
            }
            if queue || k == 2 || slots.len() < 2 {
                continue;
            }
            if shape.is_none() {
                for &(id, ..) in &slots {
                    self.units.get_mut(&id).unwrap().block_facing = Some(fwd);
                }
            }
            let layer = if k == 1 {
                NavLayer::Naval
            } else {
                let layers: Vec<NavLayer> = members.iter().filter_map(|id| Self::unit_layer(&self.units[id])).collect();
                if layers.contains(&NavLayer::Land) {
                    NavLayer::Land
                } else if layers.contains(&NavLayer::Amphibious) {
                    NavLayer::Amphibious
                } else {
                    NavLayer::Hover
                }
            };
            let speed = members.iter().map(|id| self.units[id].speed).min().unwrap_or(1);
            let dest_c = formation::centroid(slots.iter().map(|s| s.1));
            let mut f = Formation::new(army, layer, speed, spacing, &slots, dest_c, centre, fwd);
            f.anchor = self.clamp_to_map(f.anchor.0, f.anchor.1);
            f.trail[0].0 = f.anchor;
            let fid = self.next_formation;
            self.next_formation = self.next_formation.wrapping_add(1).max(1);
            for &(id, ..) in &slots {
                if let Some(u) = self.units.get_mut(&id) {
                    u.formation = fid;
                }
            }
            self.formations.insert(fid, f);
        }
        true
    }

    fn clamp_to_map(&self, x: i64, y: i64) -> (i64, i64) {
        (x.clamp(0, self.size.0), y.clamp(0, self.size.1))
    }

    /// SEB-8 (Phase 32 leftover): aircraft riding a staging platform / carrier
    /// hangar — as opposed to land cargo inside a transport. Orders launch it.
    fn is_staging_docked(&self, u: &Unit) -> bool {
        u.domain == NavDomain::Air
            && u.carried_by.is_some_and(|sid| {
                self.units
                    .get(&sid)
                    .is_some_and(|s| self.catalog.get(&s.type_id).is_some_and(|t| t.ext.staging.is_some()))
            })
    }

    fn push_order(&mut self, id: UnitId, order: UnitOrder, queue: bool) {
        let cancel_job = !queue && self.units.get(&id).is_some_and(|u| u.role.is_builder() && u.build.is_some());
        if cancel_job {
            self.cancel_build(id);
        }
        // SEB-8: ordering a staging-docked aircraft launches it (FA carrier /
        // staging launch); a fresh Dock order leaves it docked.
        if !matches!(order, UnitOrder::Dock(_)) && self.units.get(&id).is_some_and(|u| self.is_staging_docked(u)) {
            self.units.get_mut(&id).unwrap().carried_by = None;
        }
        if let Some(u) = self.units.get_mut(&id) {
            if !queue {
                u.orders.clear();
                u.path.clear();
                u.path_goal = None;
                u.path_snap = None;
                u.formation = 0;
                u.block_facing = None;
                u.air_breakoff_ticks = 0;
                u.salv.ferry_target = None;
                u.salv.swap = None;
            }
            u.orders.push_back(order);
        }
    }

    fn cancel_build(&mut self, id: UnitId) {
        let job = self.units.get_mut(&id).and_then(|u| u.build.take());
        if let Some(j) = job {
            if let Some(mp) = j.mass_point
                && self.mass_claims.get(mp).copied().flatten() == Some(id)
            {
                self.mass_claims[mp] = None;
            }
            if let Some(hp) = self.hydro_claims.iter().position(|&c| c == Some(id)) {
                self.hydro_claims[hp] = None;
            }
        }
    }

    /// Phase 70: transfers `ids` (owned by `from`) to the allied army `to`; returns how many
    /// units changed hands (carried cargo and drones included).
    fn give_units(&mut self, from: ArmyId, ids: &[UnitId], to: ArmyId) -> usize {
        if to == from || !self.army(to).is_some_and(|a| !a.defeated) || !self.are_allies(from, to) {
            return 0;
        }
        self.transfer_units(from, ids, to, false)
    }

    /// Moves `ids` (owned by `from`) to `to` with their cargo and drones. `on_defeat`
    /// (Phase 103 share conditions): any army, no unit cap, and the units do not count as
    /// given (share until death).
    fn transfer_units(&mut self, from: ArmyId, ids: &[UnitId], to: ArmyId, on_defeat: bool) -> usize {
        let mut ids: Vec<UnitId> = ids
            .iter()
            .copied()
            .filter(|id| {
                self.unit(*id).is_some_and(|u| {
                    u.alive
                        && u.army == from
                        && u.role != Role::Commander
                        && u.carried_by.is_none()
                        && u.drone_of.is_none()
                })
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let mut moved = 0;
        for id in ids {
            if !on_defeat && self.at_unit_cap(to) {
                break;
            }
            // The unit with everything it carries and its pod drones.
            let mut group = vec![id];
            let mut i = 0;
            while i < group.len() {
                let g = group[i];
                let mut more: Vec<UnitId> = self.units.get(&g).map(|u| u.cargo.clone()).unwrap_or_default();
                more.extend(self.pods_of(g));
                more.sort_unstable();
                for c in more {
                    if !group.contains(&c) {
                        group.push(c);
                    }
                }
                i += 1;
            }
            let mut moved_struct = false;
            for g in group {
                self.cancel_build(g);
                let Some(u) = self.units.get_mut(&g) else { continue };
                if !u.alive || u.army != from {
                    continue;
                }
                moved_struct |= u.role.is_structure();
                u.army = to;
                if !on_defeat && u.given_by.is_none() {
                    u.given_by = Some(from);
                }
                if u.carried_by.is_none() {
                    u.orders.clear();
                    u.path.clear();
                    u.path_goal = None;
                }
                u.production.clear();
                u.repeat_queue = false;
                u.rally = None;
                u.last_shot = None;
                // SEB-7: a change of owner wipes hostile capture progress.
                u.capture_progress = 0;
                moved += 1;
            }
            if moved_struct {
                self.adjacency_dirty = true;
            }
        }
        moved
    }

    fn apply_commands(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for (army, cmd) in pending {
            self.apply_command_direct(army, cmd);
        }
    }

    fn apply_command(&mut self, army: ArmyId, cmd: Command) -> bool {
        match cmd {
            Command::Move { units, x, y, queue } => self.group_move(army, &units, (x, y), false, None, queue),
            Command::FormationMove { units, x, y, facing_mrad, spacing, queue } => {
                self.group_move(army, &units, (x, y), false, Some((facing_mrad, spacing)), queue)
            }
            Command::AttackMove { units, x, y, queue } => self.group_move(army, &units, (x, y), true, None, queue),
            Command::Patrol { units, x, y, queue } => {
                let ids = self.owned_mobiles(army, &units);
                let n = ids.len();
                for (i, id) in ids.iter().enumerate() {
                    let (sx, sy) = Self::formation_slot(i, n, x, y);
                    let (sx, sy) = self.clamp_cmd(sx, sy);
                    let (sx, sy) = self.reachable_goal(*id, (sx, sy));
                    self.push_order(*id, UnitOrder::Patrol { x: sx, y: sy }, queue);
                }
                n > 0
            }
            Command::Attack { units, target, queue } => {
                let valid = self.unit(target).is_some_and(|t| {
                    !self.are_allies(army, t.army) && t.targetable_by(army) && !self.restricted(t.pos.x, t.pos.y)
                });
                if !valid {
                    return false;
                }
                let mut v: Vec<UnitId> = units
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.unit(*id).is_some_and(|u| {
                            u.army == army
                                && !u.weapons.is_empty()
                                && (u.carried_by.is_none() || self.is_staging_docked(u))
                        })
                    })
                    .collect();
                v.sort_unstable();
                v.dedup();
                for id in &v {
                    self.push_order(*id, UnitOrder::Attack(target), queue);
                }
                !v.is_empty()
            }
            Command::Stop { units } => {
                let mut any = false;
                let mut ids: Vec<UnitId> = units;
                ids.sort_unstable();
                ids.dedup();
                for id in ids {
                    if self.unit(id).is_some_and(|u| u.army == army) {
                        self.cancel_build(id);
                        if let Some(u) = self.units.get_mut(&id) {
                            u.orders.clear();
                            u.path.clear();
                            u.path_goal = None;
                            u.production.clear();
                            u.salv.ferry_target = None;
                            u.salv.swap = None;
                        }
                        any = true;
                    }
                }
                any
            }
            Command::Build { builder, unit_type, x, y, queue } => {
                let Some(b) = self.unit(builder) else {
                    return false;
                };
                if b.army != army || !self.is_constructor(b) || b.carried_by.is_some() {
                    return false;
                }
                let Some(fi) = self.army(army).map(|a| a.faction) else {
                    return false;
                };
                // Phase 203: the builder's blueprint decides (rules 40; the faction's slots
                // used to let any constructor place any of them).
                if !self.catalog.unit_may_build(fi, b, &unit_type) {
                    *self.build_rule_refusals.entry((army, unit_type)).or_default() += 1;
                    return false;
                }
                if !self.scripting && self.is_build_restricted(army, &unit_type) {
                    return false;
                }
                // Phase 122: the faction's construction rule hook (FA: every legal site).
                if !self.catalog.factions.get(fi).is_none_or(|f| f.mechanics().construction.allows_site()) {
                    return false;
                }
                if self.at_unit_cap(army) {
                    return false;
                }
                let target_role = self.catalog.get(&unit_type).map(|t| t.role);
                let (x, y) = if target_role == Some(Role::Extractor) {
                    match self.snap_extractor(x, y) {
                        Some((_, p)) => p,
                        None => return false,
                    }
                } else if target_role == Some(Role::Hydro) {
                    match self.snap_hydro(x, y) {
                        Some((_, p)) => p,
                        None => return false,
                    }
                } else {
                    self.clamp_to_map(x, y)
                };
                // Phase 67: build sites outside the mission's playable area are refused.
                if self.restricted(x, y) {
                    return false;
                }
                // Phase 124 / 126: root-network and control-field site gates.
                if !self.root_site_ok(army, Some(builder), &unit_type, x, y, true)
                    || !self.field_site_ok(army, Some(builder), &unit_type, x, y, true)
                {
                    return false;
                }
                self.push_order(builder, UnitOrder::Build { unit_type, x, y }, queue);
                true
            }
            Command::Produce { factory, unit_type, count } => {
                let fi = self.army(army).map(|a| a.faction).unwrap_or(usize::MAX);
                let ok = self.unit(factory).is_some_and(|u| {
                    u.army == army
                        && self.is_producer(u)
                        && (self.catalog.faction_can_produce(fi, &unit_type)
                            || self.catalog.builder_can_produce(&u.type_id, &unit_type))
                });
                if !ok
                    || count == 0
                    || self.at_unit_cap(army)
                    || (!self.scripting && self.is_build_restricted(army, &unit_type))
                {
                    return false;
                }
                if let Some(u) = self.units.get_mut(&factory) {
                    for _ in 0..count.min(50) {
                        u.production.push_back(unit_type.clone());
                    }
                }
                true
            }
            Command::Rally { factory, x, y } => {
                let p = self.clamp_cmd(x, y);
                let producer = self.unit(factory).is_some_and(|u| self.is_producer(u));
                match self.units.get_mut(&factory) {
                    Some(u) if u.alive && u.army == army && producer => {
                        u.rally = Some(p);
                        true
                    }
                    _ => false,
                }
            }
            Command::Reclaim { units, x, y, queue } => {
                let p = self.clamp_cmd(x, y);
                let mut ids: Vec<UnitId> = units
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.unit(*id).is_some_and(|u| {
                            u.army == army
                                && u.carried_by.is_none()
                                && (u.role.is_builder()
                                    // Phase 125: salvage units with `RECLAIM` (e.g. the Raft) reclaim too;
                                    // FA non-builders carrying the category are unaffected.
                                    || self.catalog.get(&u.type_id).is_some_and(|t| {
                                        !t.ext.salv.is_empty() && t.ext.categories.iter().any(|c| c == "RECLAIM")
                                    }))
                        })
                    })
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                for id in &ids {
                    self.push_order(*id, UnitOrder::Reclaim { x: p.0, y: p.1 }, queue);
                }
                !ids.is_empty()
            }
            Command::Repair { units, target, queue } => {
                if !self.unit(target).is_some_and(|t| self.are_allies(army, t.army) && t.carried_by.is_none()) {
                    return false;
                }
                let ids = self.owned_builders(army, &units);
                for id in &ids {
                    self.push_order(*id, UnitOrder::Repair(target), queue);
                }
                !ids.is_empty()
            }
            Command::Assist { units, target, queue } => {
                if !self
                    .unit(target)
                    .is_some_and(|t| self.are_allies(army, t.army) && (t.role.is_factory() || t.role.is_builder()))
                {
                    return false;
                }
                let ids: Vec<UnitId> =
                    self.owned_builders(army, &units).into_iter().filter(|&id| id != target).collect();
                for id in &ids {
                    self.push_order(*id, UnitOrder::Assist(target), queue);
                }
                !ids.is_empty()
            }
            Command::Capture { units, target, queue } => {
                // SEB-7: FA captures enemy structures (the 9 `Not Capturable`
                // blueprints are all mobile, so the structure rule excludes them).
                if !self.unit(target).is_some_and(|t| t.role.is_structure() && !self.are_allies(army, t.army)) {
                    return false;
                }
                let mut ids: Vec<UnitId> = units
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.unit(*id).is_some_and(|u| {
                            u.army == army
                                && u.carried_by.is_none()
                                && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.can_capture)
                        })
                    })
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                for id in &ids {
                    self.push_order(*id, UnitOrder::Capture(target), queue);
                }
                !ids.is_empty()
            }
            Command::Overcharge { unit, target } => {
                let ok_u =
                    self.unit(unit).is_some_and(|u| u.army == army && self.can_overcharge(u) && u.carried_by.is_none());
                let ok_t = self.unit(target).is_some_and(|t| !self.are_allies(army, t.army) && t.targetable_by(army));
                if !ok_u || !ok_t {
                    return false;
                }
                self.push_order(unit, UnitOrder::Overcharge(target), false);
                true
            }
            Command::Upgrade { unit, target_type } => {
                let Some(u) = self.unit(unit) else {
                    return false;
                };
                if u.army != army || self.catalog.get(&target_type).is_none() || u.carried_by.is_some() {
                    return false;
                }
                let expected = self.catalog.get(&u.type_id).and_then(|t| t.upgrades_to.as_ref());
                if expected.is_none_or(|e| !e.eq_ignore_ascii_case(&target_type)) {
                    return false;
                }
                let resolved_id = self
                    .catalog
                    .types
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(&target_type))
                    .cloned()
                    .unwrap_or(target_type);
                self.push_order(unit, UnitOrder::Upgrade(resolved_id), false);
                true
            }
            Command::LaunchMissile { unit, x, y } => {
                let Some(u) = self.unit(unit) else {
                    return false;
                };
                if u.army != army || u.silo_missiles == 0 || u.carried_by.is_some() {
                    return false;
                }
                let p = self.clamp_cmd(x, y);
                if u.role == Role::MissileSilo {
                    if let Some(u_mut) = self.units.get_mut(&unit) {
                        u_mut.orders.push_back(UnitOrder::LaunchMissile { x: p.0, y: p.1 });
                    }
                    return true;
                }
                // Phase 89: an enhancement launcher (ACU / SCU) fires at targets in its range.
                let Some(m) = u.enh.missile.as_ref() else {
                    return false;
                };
                if dist_sq((u.pos.x, u.pos.y), p) > (m.range as i128) * (m.range as i128) {
                    return false;
                }
                self.push_order(unit, UnitOrder::LaunchMissile { x: p.0, y: p.1 }, false);
                true
            }
            Command::Mutate { units, branch } => {
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                self.apply_mutate(army, &ids, branch)
            }
            Command::GateTransit { units, from_gate, to_gate, queue } => {
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                self.apply_gate_transit(army, &ids, from_gate, to_gate, queue)
            }
            Command::TetherNode { unit, target } => self.apply_tether_node(army, unit, target),
            Command::Deploy { units, deployed } => {
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                self.apply_deploy(army, &ids, deployed)
            }
            Command::SwapHardpoint { units, option } => {
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                self.apply_swap_hardpoint(army, &ids, option)
            }
            Command::ScrapUnit { units } => {
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                self.apply_scrap_units(army, &ids)
            }
            Command::Teleport { units, x, y } => {
                let p = self.clamp_cmd(x, y);
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                let mut any = false;
                for id in ids {
                    let Some(u) = self.unit(id) else {
                        continue;
                    };
                    if u.army != army || u.carried_by.is_some() || !self.can_teleport(u) {
                        continue;
                    }
                    if u.enh.layer.field.teleport_needs_field && !self.in_own_field(army, p) {
                        continue;
                    }
                    if u.enh.layer.field.teleport_cooldown > 0 && u.lay.field.gate_cooldown > 0 {
                        continue;
                    }
                    let max = self.catalog.get(&u.type_id).map(|t| t.ext.teleport.max_range).unwrap_or(0);
                    if max > 0 && dist_sq((u.pos.x, u.pos.y), p) > (max as i128) * (max as i128) {
                        continue;
                    }
                    self.push_order(id, UnitOrder::Teleport { x: p.0, y: p.1 }, false);
                    any = true;
                }
                any
            }
            Command::ToggleShield { units, enabled } => {
                let mut any = false;
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                for id in ids {
                    if let Some(u) = self.units.get_mut(&id)
                        && u.alive
                        && u.army == army
                        && u.shield_max_hp > 0
                    {
                        u.shield_on = enabled;
                        if !enabled {
                            u.shield_hp = 0;
                        }
                        any = true;
                    }
                }
                any
            }
            Command::ToggleProduction { units, enabled } => {
                // SEB-56 (Phase 100 leftover): FA script bit 4. Only own living
                // units whose blueprint carries the toggle cap switch.
                let mut any = false;
                let mut ids = units;
                ids.sort_unstable();
                ids.dedup();
                for id in ids {
                    let toggles = self.unit(id).is_some_and(|u| {
                        u.alive
                            && u.army == army
                            && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.production_toggle)
                    });
                    if toggles && let Some(u) = self.units.get_mut(&id) {
                        u.production_off = !enabled;
                        any = true;
                    }
                }
                any
            }
            Command::Load { units, transport, queue } => {
                let ok_t = self.unit(transport).is_some_and(|t| {
                    t.army == army
                        && t.carried_by.is_none()
                        && self.catalog.get(&t.type_id).is_some_and(|x| x.ext.transport.is_some())
                });
                if !ok_t {
                    return false;
                }
                let mut ids: Vec<UnitId> = units
                    .iter()
                    .copied()
                    .filter(|&id| {
                        id != transport
                            && self.unit(id).is_some_and(|u| {
                                u.army == army
                                    && u.carried_by.is_none()
                                    && u.speed > 0
                                    && self.catalog.get(&u.type_id).is_some_and(|x| x.ext.transport_class > 0)
                            })
                    })
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                if ids.is_empty() {
                    return false;
                }
                for id in &ids {
                    self.push_order(*id, UnitOrder::Board(transport), queue);
                }
                // An idle transport comes to meet its passengers halfway.
                let n = ids.len() as i64;
                let cx = ids.iter().filter_map(|id| self.unit(*id)).map(|u| u.pos.x).sum::<i64>() / n;
                let cy = ids.iter().filter_map(|id| self.unit(*id)).map(|u| u.pos.y).sum::<i64>() / n;
                if let Some(t) = self.units.get_mut(&transport)
                    && t.orders.is_empty()
                {
                    let mx = (t.pos.x + cx) / 2;
                    let my = (t.pos.y + cy) / 2;
                    t.orders.push_back(UnitOrder::Move { x: mx, y: my });
                }
                true
            }
            Command::Dock { units, staging, queue } => {
                if !self.is_staging_of(staging, army) {
                    return false;
                }
                let mut ids: Vec<UnitId> = units
                    .iter()
                    .copied()
                    .filter(|&id| {
                        self.unit(id).is_some_and(|u| {
                            u.army == army
                                && u.domain == NavDomain::Air
                                && u.speed > 0
                                && u.carried_by.is_none()
                                // SEB-8: FA `CANNOTUSEAIRSTAGING` (transports etc.).
                                && self.catalog.get(&u.type_id).is_none_or(|t| !t.ext.no_air_staging)
                        })
                    })
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                if ids.is_empty() {
                    return false;
                }
                for id in ids {
                    self.push_order(id, UnitOrder::Dock(staging), queue);
                }
                true
            }
            Command::SetFireState { units, state } => {
                let mut any = false;
                for id in units {
                    if let Some(u) = self.units.get_mut(&id).filter(|u| u.army == army && u.alive) {
                        u.fire_state = state;
                        any = true;
                    }
                }
                any
            }
            Command::SetBuildPaused { units, paused } => {
                let mut any = false;
                for id in units {
                    if let Some(u) = self.units.get_mut(&id).filter(|u| u.army == army && u.alive) {
                        u.build_paused = paused;
                        any = true;
                    }
                }
                any
            }
            Command::AttackGround { units, x, y, queue } => {
                let p = self.clamp_cmd(x, y);
                let mut v: Vec<UnitId> = units
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.unit(*id).is_some_and(|u| {
                            u.army == army
                                && u.can_fire_surface
                                && (u.carried_by.is_none() || self.is_staging_docked(u))
                        })
                    })
                    .collect();
                v.sort_unstable();
                v.dedup();
                for id in &v {
                    self.push_order(*id, UnitOrder::AttackGround { x: p.0, y: p.1 }, queue);
                }
                !v.is_empty()
            }
            Command::Guard { units, target, queue } => {
                if !self.unit(target).is_some_and(|t| t.alive && self.are_allies(army, t.army)) {
                    return false;
                }
                let mut v: Vec<UnitId> = units
                    .iter()
                    .copied()
                    .filter(|&id| {
                        id != target
                            && self.unit(id).is_some_and(|u| {
                                u.army == army && u.speed > 0 && (u.carried_by.is_none() || self.is_staging_docked(u))
                            })
                    })
                    .collect();
                v.sort_unstable();
                v.dedup();
                for id in &v {
                    self.push_order(*id, UnitOrder::Guard(target), queue);
                }
                !v.is_empty()
            }
            Command::Ping { kind, x, y } => {
                if kind > 2 {
                    return false;
                }
                let p = self.clamp_cmd(x, y);
                if self.pings.len() >= 32 {
                    self.pings.pop_front();
                }
                self.pings.push_back((self.tick, army, kind, p));
                true
            }
            Command::GiveUnits { units, to } => self.give_units(army, &units, to) > 0,
            Command::SetShare { to, resource, pct } => self.apply_set_share(army, to, resource, pct),
            Command::Gift { to, mass, energy } => self.apply_gift(army, to, [mass, energy]),
            Command::Ask { resource, amount } => self.apply_ask(army, resource, amount),
            Command::MoveWaypoint { units, index, x, y } => {
                let p = self.clamp_cmd(x, y);
                let mut any = false;
                for id in units {
                    let Some(u) = self.units.get_mut(&id).filter(|u| u.army == army && u.alive) else { continue };
                    let Some(o) = u.orders.get_mut(index as usize) else { continue };
                    match o {
                        UnitOrder::Move { x, y } | UnitOrder::AttackMove { x, y } | UnitOrder::Patrol { x, y } => {
                            (*x, *y) = p;
                            any = true;
                            if index == 0 {
                                u.path.clear();
                                u.path_goal = None;
                            }
                        }
                        _ => {}
                    }
                }
                any
            }
            Command::Ferry { transports, from, to, queue } => {
                let (from, to) = (self.clamp_cmd(from.0, from.1), self.clamp_cmd(to.0, to.1));
                let mut v: Vec<UnitId> = transports
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.unit(*id).is_some_and(|u| {
                            u.army == army
                                && u.carried_by.is_none()
                                && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.transport.is_some())
                        })
                    })
                    .collect();
                v.sort_unstable();
                v.dedup();
                for id in &v {
                    self.push_order(*id, UnitOrder::Ferry { from, to }, queue);
                }
                !v.is_empty()
            }
            Command::SetAutoRefuel { units, enabled } => {
                let mut any = false;
                for id in units {
                    if let Some(u) = self.units.get_mut(&id).filter(|u| u.army == army && u.alive) {
                        u.auto_refuel = enabled;
                        any = true;
                    }
                }
                any
            }
            Command::Unload { transports, x, y, queue } => {
                let p = self.clamp_cmd(x, y);
                let mut ids = transports;
                ids.sort_unstable();
                ids.dedup();
                let ids: Vec<UnitId> = ids
                    .into_iter()
                    .filter(|&id| {
                        self.unit(id).is_some_and(|t| {
                            t.army == army && self.catalog.get(&t.type_id).is_some_and(|x| x.ext.transport.is_some())
                        })
                    })
                    .collect();
                let n = ids.len();
                for (i, id) in ids.iter().enumerate() {
                    let (sx, sy) = Self::formation_slot(i, n, p.0, p.1);
                    let (sx, sy) = self.clamp_cmd(sx, sy);
                    self.push_order(*id, UnitOrder::Unload { x: sx, y: sy }, queue);
                }
                n > 0
            }
            Command::Enhance { unit, name } => {
                let Some(u) = self.unit(unit) else {
                    return false;
                };
                if u.army != army || u.carried_by.is_some() {
                    return false;
                }
                let Some(spec) = self.catalog.get(&u.type_id).and_then(|t| t.ext.enhancement(&name)) else {
                    return false;
                };
                if !Self::enhancement_allowed(&u.type_id, &u.enh, spec) {
                    return false;
                }
                self.push_order(unit, UnitOrder::Enhance(name), false);
                true
            }
            Command::SetRepeat { factories, enabled } => {
                let mut any = false;
                let mut ids = factories;
                ids.sort_unstable();
                ids.dedup();
                for id in ids {
                    let producer = self.unit(id).is_some_and(|u| self.is_producer(u));
                    if let Some(u) = self.units.get_mut(&id)
                        && u.alive
                        && u.army == army
                        && producer
                    {
                        u.repeat_queue = enabled;
                        any = true;
                    }
                }
                any
            }
            Command::CancelProduce { factory, unit_type, count } => {
                let producer = self.unit(factory).is_some_and(|u| self.is_producer(u));
                let Some(u) = self.units.get_mut(&factory) else {
                    return false;
                };
                if !u.alive || u.army != army || !producer || count == 0 {
                    return false;
                }
                let mut left = count.min(500);
                let mut i = u.production.len();
                while i > 0 && left > 0 {
                    i -= 1;
                    if u.production[i] == unit_type {
                        u.production.remove(i);
                        left -= 1;
                    }
                }
                let cancel_active = left > 0
                    && !matches!(u.orders.front(), Some(UnitOrder::Upgrade(_)))
                    && u.build.as_ref().is_some_and(|j| j.unit_type == unit_type);
                if cancel_active {
                    self.cancel_build(factory);
                    left -= 1;
                }
                left < count.min(500)
            }
        }
    }

    // ----- simulation ----------------------------------------------------------

    fn next_rng(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn spawn_unit(&mut self, army: ArmyId, type_id: &str, pos: (i64, i64)) -> Option<UnitId> {
        let t = self.catalog.get(type_id)?.clone();
        // Phase 32: a finished egg hatches straight into its unit.
        if let Some(h) = t.ext.hatch.as_deref()
            && h != t.id
            && self.catalog.get(h).is_some()
        {
            return self.spawn_unit(army, h, pos);
        }
        let id = self.next_id;
        self.next_id += 1;
        // SEB-46: nothing installed at spawn, so script-gated stuns start off.
        let weapons: Vec<WeaponState> = t
            .weapons
            .iter()
            .map(|w| WeaponState {
                stun: if w.stun_gated_by.is_some() { None } else { w.stun },
                ..WeaponState::from_type(w)
            })
            .collect();
        if weapons.iter().any(|w| w.energy_debt > 0) {
            self.weapon_charge_active = true;
        }
        let can_aa = weapons.iter().any(|w| w.anti_air);
        let can_surf = weapons.iter().any(|w| w.anti_surface);
        let shield_init = t.shield_max_hp;
        if t.role.is_structure() {
            self.adjacency_dirty = true;
            if t.speed_per_tick == 0 {
                self.walls_dirty = true;
            }
        }
        let spawn_pods = t.ext.pods.clone();
        let start_deployed = t.ext.salv.deploy.as_ref().is_some_and(|d| d.start_deployed);
        let init_radar = if t.ext.salv.deploy.as_ref().is_some_and(|d| d.mode == DeployMode::Radar && !start_deployed) {
            0
        } else {
            t.radar_radius
        };
        let has_salv = !t.ext.salv.is_empty();
        self.units.insert(
            id,
            Unit {
                id,
                army,
                type_id: t.id.clone(),
                role: t.role,
                tier: t.tier,
                domain: t.domain,
                pos: Vec2 { x: pos.0, y: pos.1 },
                altitude: if t.domain == NavDomain::Air { t.elevation } else { 0 },
                hp: t.max_hp,
                max_hp: t.max_hp,
                alive: true,
                weapons,
                speed: t.speed_per_tick,
                radius: t.radius,
                half_extents: t.box_half(),
                max_range: t.max_range(),
                can_fire_aa: can_aa,
                can_fire_surface: can_surf,
                vision_radius: t.vision_radius,
                radar_radius: init_radar,
                sonar_radius: t.sonar_radius,
                shield_hp: shield_init,
                shield_max_hp: t.shield_max_hp,
                shield_radius: t.shield_radius,
                shield_on: t.shield_max_hp > 0,
                shield_recharge_cd: 0,
                vet_kills: 0,
                vet_level: 0,
                eco_rank: 0,
                eco_progress: 0,
                hydro_point: None,
                silo_missiles: 0,
                silo_progress: 0,
                adj: AdjState::NEUTRAL,
                maint_eco: [t.ext.maint_mass_per_tick, t.ext.maint_energy_per_tick],
                maint_stalled: false,
                turret_yaw_mrad: 0,
                bench_held: false,
                moving: false,
                orders: VecDeque::new(),
                path: VecDeque::new(),
                path_goal: None,
                build: None,
                production: VecDeque::new(),
                rally: None,
                mass_point: None,
                last_shot: None,
                last_shot_slot: NO_BP_SLOT,
                last_hit_by: None,
                last_hit_by_unit: None,
                carried_by: None,
                given_by: None,
                cargo: Vec::new(),
                repeat_queue: false,
                enh: EnhancementState {
                    regen_per_tick: t.ext.regen_per_sec / TICK_HZ as i64,
                    auras: t.ext.auras.clone(),
                    ..EnhancementState::default()
                },
                radar_stealth: false,
                cloaked: false,
                omni_radius: t.ext.intel.omni_radius,
                shield_personal: false,
                shield_upkeep: t.shield_energy_upkeep,
                shield_regen: t.shield_regen_per_tick,
                intercept_cd: 0,
                intercept_torp_cd: 0,
                oc_pause: 0,
                oc_debt: 0,
                intel_off: 0,
                shield_low: 0,
                econ_frac: 0,
                still_ticks: 0,
                formation: 0,
                block_facing: None,
                path_snap: None,
                rolloff_n: 0,
                omni_mask: 0,
                height: t.size[1].max(SCALE / 4),
                vel: (0, 0),
                fuel: t.ext.fuel_ticks,
                auto_refuel: t.ext.fuel_ticks > 0,
                drone_of: None,
                pod_slot: None,
                remote_view: None,
                pod_timer: 0,
                stunned: 0,
                untargetable: t.ext.untargetable,
                fire_state: FireState::FireAtWill,
                build_paused: false,
                production_off: false,
                eco: [t.mass_per_tick, t.energy_per_tick, t.storage_mass, t.storage_energy],
                cur_speed: 0,
                heading_mrad: 0,
                heading_init: false,
                bank_mrad: 0,
                air_breakoff_ticks: 0,
                motion: t.motion,
                buffs: Vec::new(),
                teleport_progress: 0,
                teleport_frac: 0,
                capture_progress: 0,
                shield_timing: t.ext.shield_timing,
                shield_regen_wait: 0,
                shield_refill: false,
                invulnerable: false,
                no_wreck: false,
                lay: UnitLayers::default(),
                salv: UnitSalvage { deployed: start_deployed, ..UnitSalvage::default() },
            },
        );
        self.layers_note_spawn(army, !t.ext.layer.is_empty());
        self.fields_note_spawn(army, !t.ext.layer.field.is_empty());
        self.salvage_note_spawn(army, has_salv);
        // Phase 31: a finished engineering station comes with its pod drones.
        for pod in spawn_pods {
            self.spawn_pod(id, &pod);
        }
        // Phase 33: an orbital launch centre puts its satellite into orbit.
        if let Some(sat) = t.ext.satellite.clone() {
            self.spawn_pod(id, &sat);
        }
        Some(id)
    }

    /// Phase 31: spawns pod drone `pod_type` docked at station `station`.
    fn spawn_pod(&mut self, station: UnitId, pod_type: &str) -> Option<UnitId> {
        let (army, pos) = self.units.get(&station).map(|s| (s.army, (s.pos.x, s.pos.y)))?;
        let pid = self.spawn_unit(army, pod_type, pos)?;
        let p = self.units.get_mut(&pid).unwrap();
        p.drone_of = Some(station);
        p.auto_refuel = false;
        Some(pid)
    }

    /// SEB-9: spawns the shoulder-pod drone of enhancement `name` on `id`, if it is
    /// a pod enhancement.
    fn spawn_pod_for_enh(&mut self, id: UnitId, type_id: &str, name: &str) {
        if let Some(pod) = abilities::pod_spawn_for(type_id, name)
            && let Some(pid) = self.spawn_pod(id, pod)
        {
            self.units.get_mut(&pid).unwrap().pod_slot = Some(name.to_string());
        }
    }

    /// Phase 31: live pod drones of station `sid`.
    pub fn pods_of(&self, sid: UnitId) -> Vec<UnitId> {
        self.units.values().filter(|u| u.alive && u.drone_of == Some(sid)).map(|u| u.id).collect()
    }

    /// Phase 31: work an engineering station at `p` with radius `r` should pick up for
    /// `army`: the nearest allied construction (builder site, factory, in-place upgrade) in
    /// range, else the nearest damaged allied surface unit — ties by id.
    fn station_target(&self, sid: UnitId, army: ArmyId, p: (i64, i64), r: i64) -> Option<UnitOrder> {
        let lim = (r as i128) * (r as i128);
        let mut assist: Option<(i128, UnitId)> = None;
        let mut repair: Option<(i128, UnitId)> = None;
        for u in self.units.values() {
            if !u.alive
                || u.id == sid
                || u.carried_by.is_some()
                || u.drone_of.is_some()
                || !self.are_allies(army, u.army)
            {
                continue;
            }
            if let Some(j) = &u.build {
                let site = if u.role.is_builder() { (j.x, j.y) } else { (u.pos.x, u.pos.y) };
                let d = dist_sq(p, site);
                if d <= lim && assist.is_none_or(|(bd, bid)| (d, u.id) < (bd, bid)) {
                    assist = Some((d, u.id));
                }
            } else if u.hp < u.max_hp && u.domain != NavDomain::Air {
                let d = dist_sq(p, (u.pos.x, u.pos.y));
                if d <= lim && repair.is_none_or(|(bd, bid)| (d, u.id) < (bd, bid)) {
                    repair = Some((d, u.id));
                }
            }
        }
        assist.map(|(_, id)| UnitOrder::Assist(id)).or(repair.map(|(_, id)| UnitOrder::Repair(id)))
    }

    /// Phase 31 engineering stations (ascending id): pods die with their station; stations
    /// rebuild missing pods (pod build time at the station's rate, paid on completion);
    /// every second an idle-or-finished station (or each of its pods) re-targets the nearest
    /// allied construction / damaged unit in its radius. Pods fly out to work and return to
    /// the station when idle; work outside the radius is dropped.
    fn step_eng_stations(&mut self) {
        if !self.units.values().any(|u| u.role == Role::EngStation || u.drone_of.is_some()) {
            return;
        }
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for &id in &ids {
            let Some(parent) = self.units[&id].drone_of else { continue };
            if !self.units.get(&parent).is_some_and(|s| s.alive) {
                self.units.get_mut(&id).unwrap().hp = 0;
            }
        }
        let retarget = self.tick.is_multiple_of(TICK_HZ);
        for &sid in &ids {
            let Some(s) =
                self.units.get(&sid).filter(|s| s.alive && s.role == Role::EngStation && s.carried_by.is_none())
            else {
                continue;
            };
            let (army, sp, upgrading) =
                (s.army, (s.pos.x, s.pos.y), matches!(s.orders.front(), Some(UnitOrder::Upgrade(_))));
            let Some(t) = self.catalog.get(&s.type_id) else { continue };
            let (pods_spec, radius, rate) = (t.ext.pods.clone(), t.build_range, t.build_rate.max(1));
            // Rebuild missing pods.
            let live = self.pods_of(sid);
            if !upgrading && live.len() < pods_spec.len() {
                let pod_type = pods_spec[live.len()].clone();
                let (work, cm, ce) =
                    self.catalog.get(&pod_type).map_or((1, 0, 0), |p| (p.build_work, p.cost_mass, p.cost_energy));
                // SEB-54 (Phase 97 leftover): FA `TPodTowerUnit.RebuildingPodState`
                // pays the pod cost progressively — one tick's share at the army's
                // efficiency (`GetResourceConsumed()`) per tick — and finishes when
                // paid, so a stall slows the rebuild instead of gating a lump sum.
                let work = work.max(1);
                let step = |total: i64| (total as i128 * rate as i128 / work as i128).max(0) as i64;
                let (step_m, step_e) = (step(cm), step(ce));
                let f =
                    if step_m <= 0 && step_e <= 0 { EFF_FULL } else { self.armies[army as usize].draw(step_m, step_e) };
                let st = self.units.get_mut(&sid).unwrap();
                // Pod stations run no other `econ_frac` consumer (no shield, silo,
                // spawner or teleporter on an FA pod station), so the shared
                // fraction accumulator is unambiguous here.
                st.econ_frac += f;
                if st.econ_frac >= EFF_FULL {
                    st.econ_frac -= EFF_FULL;
                    st.pod_timer = st.pod_timer.saturating_add(1);
                }
                if st.pod_timer as i64 * rate >= work {
                    st.pod_timer = 0;
                    st.econ_frac = 0;
                    self.spawn_pod(sid, &pod_type);
                }
            }
            if !retarget || upgrading {
                continue;
            }
            let target = self.station_target(sid, army, sp, radius);
            let workers: Vec<UnitId> = if pods_spec.is_empty() { vec![sid] } else { self.pods_of(sid) };
            for wid in workers {
                let w = self.units.get_mut(&wid).unwrap();
                let busy = matches!(w.orders.front(), Some(UnitOrder::Assist(t) | UnitOrder::Repair(t)) if Some(*t) == target.as_ref().and_then(|o| match o { UnitOrder::Assist(x) | UnitOrder::Repair(x) => Some(*x), _ => None }));
                if busy {
                    continue;
                }
                w.orders.clear();
                w.path.clear();
                w.path_goal = None;
                match &target {
                    Some(o) => w.orders.push_back(o.clone()),
                    None if wid != sid && dist_sq((w.pos.x, w.pos.y), sp) > (2 * SCALE as i128).pow(2) => {
                        w.orders.push_back(UnitOrder::Move { x: sp.0, y: sp.1 });
                    }
                    None => {}
                }
            }
        }
    }

    pub fn rebuild_spatial(&mut self) {
        self.rebuild_spatial_with(true);
    }

    /// Rules 54: `intel` = also build the intel oracle (needed by the acquisition passes; the
    /// end-of-tick rebuild skips it, the next tick rebuilds before anything reads it).
    fn rebuild_spatial_with(&mut self, intel: bool) {
        let mut snaps = Vec::with_capacity(self.units.len());
        let allies = if intel { self.intel_allies() } else { [0; MAX_ARMIES] };
        let mut sens = Vec::with_capacity(if intel { self.units.len() } else { 0 });
        for u in self.units.values().filter(|u| u.alive && u.carried_by.is_none()) {
            if intel {
                sens.push(intel_gate::Sensor::of(u, allies.get(u.army as usize).copied().unwrap_or(0)));
            }
            let team = self.armies.get(u.army as usize).map(|a| a.team).unwrap_or(u.army);
            // One catalog lookup per unit (it feeds type_idx and tpl), not one per field.
            let ct = self.catalog.get(&u.type_id);
            snaps.push(UnitSpatialSnap {
                id: u.id,
                army: u.army,
                team,
                domain: u.domain,
                x: u.pos.x,
                y: u.pos.y,
                radius: u.radius,
                hx: u.half_extents.0,
                hz: u.half_extents.1,
                speed: u.speed,
                is_struct: u.is_immobile_structure() || u.salv.deployed || u.salv.deploy_timer > 0,
                is_wall: u.role == Role::Wall,
                height: u.height,
                untargetable: u.untargetable,
                can_fire_aa: u.can_fire_aa,
                can_fire_surface: u.can_fire_surface,
                surface_naval_only: u.can_fire_surface
                    && u.weapons.iter().filter(|w| w.anti_surface).all(|w| w.naval_only),
                max_range: if self.deploy_blocks_fire(u) { 0 } else { u.max_range },
                min_range: u.weapons.iter().map(|w| w.fire.min_range).min().unwrap_or(0),
                cloaked: u.cloaked,
                omni_mask: u.omni_mask,
                radar_stealth: u.radar_stealth,
                moving: u.moving,
                vel: u.vel,
                type_idx: ct.map(|t| t.type_idx).unwrap_or(u32::MAX),
                tpl: ct.map(|t| t.target_priority_list).unwrap_or(u32::MAX),
            });
        }
        let spatial = Arc::make_mut(&mut self.spatial);
        spatial.rebuild_with_teams(snaps.iter().enumerate().map(|(i, s)| (i as u32, s.x, s.y, s.team)));
        // Rules 54 (SEB-139): who has intel on each entry (automatic acquisition needs it).
        self.intel_oracle = Arc::new(if intel {
            let _p = crate::profiler::scope("spatial.intel");
            self.intel_oracle(&snaps, sens, allies)
        } else {
            intel_gate::IntelOracle::off()
        });
        self.snap_reach = SnapReach::of(&snaps);
        self.spatial_snap = Arc::new(snaps);
    }

    fn recompute_caps(&mut self) {
        let mut caps = vec![(0i64, 0i64); self.armies.len()];
        for u in self.units.values().filter(|u| u.alive) {
            caps[u.army as usize].0 += u.eco[2];
            caps[u.army as usize].1 += u.eco[3];
        }
        for (a, eco) in self.mission_eco.iter().enumerate().take(self.armies.len()) {
            caps[a].0 += eco[2];
            caps[a].1 += eco[3];
        }
        for (a, (m, e)) in self.armies.iter_mut().zip(caps) {
            a.mass_cap = m;
            a.energy_cap = e;
        }
    }

    /// Recomputes FA structure adjacency multipliers whenever structure layout or ownership changed.
    ///
    /// Uses an O(S log S) 1-D sweep-line over completed alive structure skirt boxes (`RectBox::touches_edge`,
    /// never diagonal corners or gaps), strictly deterministic in ascending `UnitId` order.
    pub fn sync_adjacency(&mut self) {
        if !self.adjacency_dirty {
            return;
        }
        self.recompute_adjacency();
    }

    fn recompute_adjacency(&mut self) {
        let mut entries: Vec<(UnitId, ArmyId, RectBox)> = self
            .units
            .values()
            .filter(|u| u.alive && u.role.is_structure() && u.carried_by.is_none())
            .map(|u| (u.id, u.army, u.footprint_box()))
            .collect();
        if entries.is_empty() {
            self.adjacency_dirty = false;
            return;
        }
        // Sort by left edge x0 (tie-break by id) for a deterministic 1-D sweep-line.
        entries.sort_unstable_by_key(|&(id, _, r)| (r.x0, id));
        let mut neighbours: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
        for i in 0..entries.len() {
            let (id_a, army_a, rect_a) = entries[i];
            for &(id_b, army_b, rect_b) in &entries[i + 1..] {
                if rect_b.x0 > rect_a.x1 {
                    break;
                }
                if army_a == army_b && rect_a.touches_edge(&rect_b) {
                    neighbours.entry(id_a).or_default().push(id_b);
                    neighbours.entry(id_b).or_default().push(id_a);
                }
            }
        }
        let has_fields = self.fields().is_some();
        let struct_ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| u.alive && u.role.is_structure() && u.carried_by.is_none())
            .map(|u| u.id)
            .collect();
        let mut rof_changed: Vec<UnitId> = Vec::new();
        for id in struct_ids {
            let (army, role, eco1, type_id, old_rof_ppm) = {
                let u = &self.units[&id];
                (u.army, u.role, u.eco[1], u.type_id.clone(), u.adj.effective_rof_ppm())
            };
            let mut new_adj = AdjState::NEUTRAL;
            if let Some(mut nb_ids) = neighbours.remove(&id)
                && let Some(ut) = self.catalog.get(&type_id)
            {
                nb_ids.sort_unstable();
                let givers: Vec<&UnitType> = nb_ids
                    .iter()
                    .filter_map(|nid| self.units.get(nid).and_then(|o| self.catalog.get(&o.type_id)))
                    .collect();
                new_adj = self.catalog.adjacency.compute_state(ut, &givers);
                // Phase 126: Lattice power generators (Cores) gain extra energy production next to live field nodes.
                if has_fields
                    && role == Role::Generator
                    && eco1 > 0
                    && let Some(rule) = self.field_rule(army)
                    && rule.node_adj_energy_pct > 0
                {
                    let mut node_bonus_pct = 0i64;
                    for &nid in &nb_ids {
                        if let Some(o) = self.units.get(&nid)
                            && o.role == Role::NetworkNode
                            && self.catalog.get(&o.type_id).is_some_and(|ot| fields::field_radius_of(ot, o) > 0)
                        {
                            node_bonus_pct += rule.node_adj_energy_pct;
                        }
                    }
                    if node_bonus_pct > 0 {
                        new_adj.energy_prod_ppm += node_bonus_pct.min(50) * 10_000;
                    }
                }
            }
            if let Some(u) = self.units.get_mut(&id) {
                u.adj = new_adj;
                if u.adj.effective_rof_ppm() != old_rof_ppm {
                    rof_changed.push(id);
                }
            }
        }
        self.adjacency_dirty = false;
        for id in rof_changed {
            self.refresh_abilities(id);
        }
    }

    /// Advance one fixed tick. Every phase is strictly ordered by ascending ID.
    pub fn step(&mut self) {
        if self.result.is_some() {
            return;
        }
        use crate::profiler::scope;
        let _p = scope("sim.tick");
        self.tick += 1;
        let _ = self.next_rng();
        {
            let _p = scope("sim.commands");
            self.apply_commands();
        }
        for u in self.units.values_mut() {
            u.stunned = u.stunned.saturating_sub(1);
        }
        // Phase 124: cocoons (inert without layered units).
        self.step_cocoons();
        if self.adjacency_dirty {
            let _p = scope("sim.adjacency");
            self.sync_adjacency();
        }
        {
            let _p = scope("sim.economy");
            self.step_income();
            self.step_shields();
            self.step_enhancements();
            self.step_abilities();
            self.step_silos();
            self.step_weapon_charge();
        }
        {
            let _p = scope("sim.fields");
            self.step_fields();
            self.step_gates();
        }
        {
            let _p = scope("sim.construction");
            self.step_eng_stations();
            self.step_construction();
            self.sync_walls();
        }
        if self.adjacency_dirty {
            let _p = scope("sim.adjacency");
            self.sync_adjacency();
        }
        {
            let _p = scope("sim.layers");
            self.step_layers();
            self.step_salvage();
        }
        {
            let _p = scope("sim.spatial");
            self.rebuild_spatial();
        }
        // Phase 29: per-tick ground velocity (for target leading) = position delta over the
        // movement, separation and transport passes. Phase 59: start positions are kept
        // aside so `vel` still holds last tick's velocity while the flight model leads targets.
        let start: Vec<(UnitId, (i64, i64))> = self.units.values().map(|u| (u.id, (u.pos.x, u.pos.y))).collect();
        {
            let _p = scope("sim.movement");
            self.step_movement();
        }
        {
            let _p = scope("sim.separation");
            self.step_separation();
            self.resolve_footprints();
        }
        {
            let _p = scope("sim.transport");
            self.step_transport();
            self.step_ferries();
            self.step_staging();
        }
        for (id, p) in start {
            if let Some(u) = self.units.get_mut(&id) {
                u.vel = (u.pos.x - p.0, u.pos.y - p.1);
                if u.role.is_structure() && u.vel != (0, 0) {
                    self.adjacency_dirty = true;
                }
            }
        }
        // Phase 126: drones that stepped outside a control field lose power immediately so they
        // cannot fire a parting shot and stop cleanly within 1 tick.
        self.refresh_drone_power();
        {
            let _p = scope("sim.intel");
            self.step_intel();
        }
        {
            let _p = scope("sim.spatial");
            self.rebuild_spatial();
        }
        {
            let _p = scope("sim.weapons");
            self.step_weapons();
        }
        {
            let _p = scope("sim.projectiles");
            self.step_projectiles();
        }
        {
            let _p = scope("sim.cleanup");
            self.step_cleanup();
        }
        if self.adjacency_dirty {
            let _p = scope("sim.adjacency");
            self.sync_adjacency();
        }
        if let Some(mut m) = self.mission.take() {
            let _p = scope("sim.mission");
            self.scripting = true;
            m.step(self);
            self.scripting = false;
            if let Some(r) = m.outcome {
                self.result = Some(r);
            }
            self.mission = Some(m);
        }
        if self.result.is_none()
            && let Some(mut md) = self.mode.take()
        {
            let _p = scope("sim.mode");
            self.scripting = true;
            md.step(self);
            self.scripting = false;
            if let Some(r) = md.outcome {
                self.result = Some(r);
            }
            self.mode = Some(md);
        }
        if self.result.is_none()
            && let Some(mut ms) = self.map_script.take()
        {
            let _p = scope("sim.map_script");
            self.scripting = true;
            ms.step(self);
            self.scripting = false;
            if let Some(r) = ms.outcome {
                self.result = Some(r);
            }
            self.map_script = Some(ms);
        }
        {
            let _p = scope("sim.spatial");
            self.rebuild_spatial_with(false);
        }
    }

    pub fn run(&mut self, n: u64) {
        for _ in 0..n {
            if self.result.is_some() {
                break;
            }
            self.step();
        }
    }

    fn step_income(&mut self) {
        // Storage caps, gross production and structure maintenance upkeep (ascending ID order).
        let n_armies = self.armies.len();
        let mut caps = vec![(0i64, 0i64); n_armies];
        let mut income = vec![(0i64, 0i64); n_armies];
        let mut maint_units: Vec<UnitId> = Vec::new();
        // Phase 197: rank progress earned this tick `(unit, base milli produced)` and the
        // bonus credited per army `(mass, energy)`. Empty with the option off.
        let ranks_on = self.options.eco_ranks;
        // Phase 277: income multipliers (integer, 1 = identity); production only, never costs.
        let mult_m = i64::from(self.options.mass_income_mult.clamp(INCOME_MULT_MIN, INCOME_MULT_MAX));
        let mult_e = i64::from(self.options.energy_income_mult.clamp(INCOME_MULT_MIN, INCOME_MULT_MAX));
        let mut rank_progress: Vec<(UnitId, i64)> = Vec::new();
        let mut rank_gains = vec![(0i64, 0i64); n_armies];
        for u in self.units.values().filter(|u| u.alive) {
            let a = u.army as usize;
            caps[a].0 += u.eco[2];
            caps[a].1 += u.eco[3];
            let has_maint = u.maint_eco[0] > 0 || u.maint_eco[1] > 0 || u.eco[0] < 0 || u.eco[1] < 0;
            let rank = if ranks_on { u.eco_rank } else { 0 };
            // Phase 197: a paused (switched-off) or stunned building earns no progress.
            // SEB-56: a production-toggled-off building neither produces nor earns.
            let ranks_here = ranks_on
                && !u.build_paused
                && !u.production_off
                && u.stunned == 0
                && self.catalog.get(&u.type_id).is_some_and(|t| t.eco_rank_rate().is_some());
            if u.eco[1] > 0 && !u.production_off && !self.deploy_blocks_power(u) {
                let scaled = AdjState::scale_prod(u.eco[1], u.adj.energy_prod_ppm);
                let credited = eco_rank_scale(scaled, rank);
                income[a].1 += credited * mult_e;
                rank_gains[a].1 += credited - scaled;
                if ranks_here {
                    rank_progress.push((u.id, u.eco[1]));
                }
            }
            if u.eco[0] > 0 && !u.production_off && !has_maint {
                let scaled = AdjState::scale_prod(u.eco[0], u.adj.mass_prod_ppm);
                let credited = eco_rank_scale(scaled, rank);
                income[a].0 += credited * mult_m;
                rank_gains[a].0 += credited - scaled;
                if ranks_here {
                    rank_progress.push((u.id, u.eco[0]));
                }
            }
            if has_maint {
                maint_units.push(u.id);
            }
            // Phase 18: Resource Allocation enhancements.
            income[a].0 += u.enh.mass_per_tick * mult_m;
            income[a].1 += u.enh.energy_per_tick * mult_e;
        }
        // Phase 71: storage and income of the mission's base managers.
        for (a, eco) in self.mission_eco.iter().enumerate().take(n_armies) {
            caps[a].0 += eco[2];
            caps[a].1 += eco[3];
            income[a].0 += eco[0] * mult_m;
            income[a].1 += eco[1] * mult_e;
        }
        // Phase 195: gross production (before upkeep) — what team shares are a percentage of.
        let mut gross = income.clone();
        // Credit gross energy and unconditional mass income before deducting maintenance upkeep,
        // so full storage does not clip incoming energy before paying structure upkeep.
        for (i, a) in self.armies.iter_mut().enumerate() {
            a.mass_cap = caps[i].0;
            a.energy_cap = caps[i].1;
            a.mass += income[i].0;
            a.energy += income[i].1;
            // Phase 152: this tick's efficiency (stored incl. this income / last tick's requests).
            a.open_economy_tick();
        }
        // Non-shield structure maintenance (extractors, fabricators, radar, sonar, stealth, optics).
        // Phase 152: every consumer is paid the army's efficiency fraction (FA
        // `GetResourceConsumed()`); production that needs the upkeep (extractors, fabricators)
        // scales with it, and intel switches off below a full fraction for
        // `Intel.ReactivateTime` while still drawing (`Unit.lua` `IntelWatchThread`).
        let check_intel = self.tick.is_multiple_of(5);
        for id in maint_units {
            // SEB-56: a production-toggled-off unit pays no upkeep and makes
            // nothing (FA `OnProductionPaused`); it is off, not stalled.
            if self.units[&id].production_off {
                if let Some(u) = self.units.get_mut(&id) {
                    u.maint_stalled = false;
                }
                continue;
            }
            let (army, eco0, maint_m, maint_e, adj, intel, reactivate, rank, eligible) = {
                let u = &self.units[&id];
                let t = self.catalog.get(&u.type_id);
                let intel = u.radar_radius > 0
                    || u.omni_radius > 0
                    || u.sonar_radius > 0
                    // SEB-9: a scrying Eye stalls its satellite on shortfall, like radar.
                    || t.is_some_and(|t| t.ext.remote_viewing.is_some())
                    || t.is_some_and(|t| {
                        let i = &t.ext.intel;
                        i.radar_stealth
                            || i.cloak
                            || i.stealth_field_radius > 0
                            || i.cloak_field_radius > 0
                            || i.jam_radius.1 > 0
                    });
                let reactivate = t.map(|t| t.ext.intel.reactivate_ticks).unwrap_or(100);
                // Phase 197: rank of a maintenance producer (0 with the option off);
                // paused, production-toggled-off or stunned producers earn nothing.
                let eligible = ranks_on
                    && !u.build_paused
                    && !u.production_off
                    && u.stunned == 0
                    && t.is_some_and(|t| t.eco_rank_rate().is_some());
                let rank = if eligible { u.eco_rank } else { 0 };
                (u.army, u.eco[0], u.maint_eco[0], u.maint_eco[1], u.adj, intel, reactivate, rank, eligible)
            };
            let eco1 = self.units[&id].eco[1];
            let need_m = AdjState::scale_maint(maint_m + (-eco0).max(0), adj.mass_maint_ppm);
            let need_e = AdjState::scale_maint(maint_e + (-eco1).max(0), adj.energy_maint_ppm);
            let a = &mut self.armies[army as usize];
            let (m0, e0) = (a.mass, a.energy);
            let f = a.draw(need_m, need_e);
            // `income_*` stays net of the upkeep paid (as when fabricators carried a negative
            // `energy_per_tick`): the AI, HUD, coach and missions read it so.
            income[army as usize].0 -= m0 - a.mass;
            income[army as usize].1 -= e0 - a.energy;
            if eco0 > 0 {
                let full_m = AdjState::scale_prod(eco0, adj.mass_prod_ppm);
                let prod_m = ((full_m as i128 * f as i128) / EFF_FULL as i128) as i64;
                // Phase 197: the rank bonus scales what upkeep-scaled production
                // actually credits; progress counts the base output actually made
                // (the efficiency fraction of the blueprint rate), so a stalled
                // extractor or fabricator earns nothing.
                let credited = eco_rank_scale(prod_m, rank);
                let paid = credited * mult_m;
                income[army as usize].0 += paid;
                gross[army as usize].0 += paid;
                a.mass += paid;
                rank_gains[army as usize].0 += credited - prod_m;
                if eligible && f > 0 {
                    let base_made = ((eco0 as i128 * f as i128) / EFF_FULL as i128) as i64;
                    if base_made > 0 {
                        rank_progress.push((id, base_made));
                    }
                }
            }
            if let Some(u) = self.units.get_mut(&id) {
                if intel {
                    if u.intel_off > 0 {
                        u.intel_off -= 1;
                    } else if check_intel && f < EFF_FULL {
                        u.intel_off = reactivate;
                    }
                    u.maint_stalled = u.intel_off > 0;
                } else {
                    u.maint_stalled = f < EFF_FULL;
                }
            }
        }
        // Phase 195: team shares move after production and upkeep, before the storage clamp.
        self.transfer_team_shares(&gross, &mut income);
        let mut overflow = vec![(0i64, 0i64); n_armies];
        for (i, (a, (m, e))) in self.armies.iter_mut().zip(income).enumerate() {
            a.income_mass = m;
            a.income_energy = e;
            a.mass_from_income += m.max(0);
            let (want_m, want_e) = (a.mass, a.energy);
            a.mass = want_m.clamp(0, a.mass_cap.max(0));
            a.energy = want_e.clamp(0, a.energy_cap.max(0));
            overflow[i] = ((want_m - a.mass).clamp(0, m.max(0)), (want_e - a.energy).clamp(0, e.max(0)));
        }
        self.share_overflow(&overflow);
        // Phase 197: credit rank gains and apply the progress earned this tick.
        // Progress counts base output only, so the bonus never speeds up later ranks;
        // thresholds come from each type's own blueprint rate.
        if ranks_on {
            for (i, a) in self.armies.iter_mut().enumerate() {
                a.eco_rank_gain_mass += rank_gains[i].0;
                a.eco_rank_gain_energy += rank_gains[i].1;
            }
            for (id, made) in rank_progress {
                let mut ups: Vec<((i64, i64, i64), ArmyId, u8)> = Vec::new();
                if let Some(u) = self.units.get_mut(&id)
                    && u.alive
                    && u.eco_rank < ECO_RANK_MAX
                    && let Some((mpt, ept)) = self.catalog.get(&u.type_id).and_then(|t| t.eco_rank_rate())
                {
                    u.eco_progress += made;
                    while let Some(th) = eco_rank_threshold(mpt + ept, u.eco_rank) {
                        if u.eco_progress < th {
                            break;
                        }
                        u.eco_progress -= th;
                        u.eco_rank += 1;
                        ups.push(((u.pos.x, u.pos.y, SCALE), u.army, u.eco_rank));
                    }
                }
                for (pos, army, rank) in ups {
                    self.emit_event(SimEvent::EcoRankUp { pos, army, rank });
                }
            }
        }
        self.step_wells();
    }

    /// Phase 18 team economy: income that did not fit in a full storage flows to allied
    /// (same team, undefeated) armies, split evenly in ascending army order; whatever no
    /// ally can store is lost, exactly like FA's resource overflow sharing.
    fn share_overflow(&mut self, overflow: &[(i64, i64)]) {
        for (src, &(om, oe)) in overflow.iter().enumerate() {
            if om <= 0 && oe <= 0 {
                continue;
            }
            let team = self.armies[src].team;
            let allies: Vec<usize> = self
                .armies
                .iter()
                .enumerate()
                .filter(|(i, a)| *i != src && a.team == team && !a.defeated)
                .map(|(i, _)| i)
                .collect();
            if allies.is_empty() {
                continue;
            }
            for (left0, is_mass) in [(om, true), (oe, false)] {
                let mut left = left0;
                let k = allies.len() as i64;
                for (n, &ai) in allies.iter().enumerate() {
                    if left <= 0 {
                        break;
                    }
                    // Even split; what a full ally cannot take rolls over to the next.
                    let share = left / (k - n as i64).max(1);
                    let a = &mut self.armies[ai];
                    let (cur, cap) = if is_mass { (&mut a.mass, a.mass_cap) } else { (&mut a.energy, a.energy_cap) };
                    let room = (cap - *cur).max(0);
                    let give = share.min(room).max(0);
                    *cur += give;
                    left -= give;
                    // Phase 260 telemetry (not hashed).
                    let ov = &mut self.team_shares.overflow_in;
                    if ov.len() <= ai {
                        ov.resize(ai + 1, [0, 0]);
                    }
                    ov[ai][usize::from(!is_mass)] += give;
                }
            }
        }
    }

    /// Shield upkeep, regeneration and recharge (Phase 89: FA `shield.lua` timing from the
    /// blueprint). A shield collapsed by damage recharges for `ShieldRechargeTime` and comes
    /// back full; an energy stall takes it down for `ShieldEnergyDrainRechargeTime` with its
    /// health kept; regeneration waits `ShieldRegenStartTime` after each hit. Upkeep is paid
    /// while recharging too, and a stall pauses the recharge.
    fn step_shields(&mut self) {
        let ids: Vec<UnitId> = self.units.values().filter(|u| u.shield_max_hp > 0).map(|u| u.id).collect();
        for id in ids {
            let (army, max_sh, upkeep, on, cd) = match self.units.get(&id) {
                Some(u) if u.alive && u.shield_max_hp > 0 => (
                    u.army,
                    u.shield_max_hp,
                    AdjState::scale_maint(u.shield_upkeep, u.adj.energy_maint_ppm),
                    u.shield_on,
                    u.shield_recharge_cd,
                ),
                _ => continue,
            };
            if !on {
                continue;
            }
            // Phase 152: upkeep is paid at the army's efficiency (`shield.lua` reads
            // `GetResourceConsumed()`).
            let a = &mut self.armies[army as usize];
            let f = if upkeep > 0 { a.draw(0, upkeep) } else { EFF_FULL };
            let starved = f < EFF_FULL && a.energy <= 0;
            let Some(u) = self.units.get_mut(&id) else { continue };
            if cd > 0 {
                // `ChargingUp`: progress += fraction per tick, for both the damage and the
                // energy-drain recharge.
                u.econ_frac += f;
                while u.econ_frac >= EFF_FULL && u.shield_recharge_cd > 0 {
                    u.econ_frac -= EFF_FULL;
                    u.shield_recharge_cd -= 1;
                }
                if u.shield_recharge_cd == 0 {
                    u.econ_frac = 0;
                    if u.shield_refill {
                        u.shield_hp = max_sh;
                    }
                    u.shield_hp = u.shield_hp.max(1);
                    u.shield_refill = false;
                }
                continue;
            }
            // `OnState`: a fraction below 1 with nothing stored on two ticks running takes the
            // shield down (`EnergyDrainRechargeState`), health kept.
            u.shield_low = if starved { u.shield_low.saturating_add(1) } else { 0 };
            if u.shield_low >= 2 {
                u.shield_low = 0;
                u.econ_frac = 0;
                u.shield_recharge_cd = u.shield_timing.drain_recharge_ticks.max(1);
                u.shield_refill = false;
                continue;
            }
            if u.shield_regen_wait > 0 {
                u.shield_regen_wait -= 1;
            } else if u.shield_hp < max_sh {
                u.shield_hp = (u.shield_hp + u.shield_regen).min(max_sh);
            }
        }
    }

    fn step_silos(&mut self) {
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let (army, missiles, progress, cm, ce, pos, adj) = match self.units.get(&id) {
                Some(u) if u.alive && u.role == Role::MissileSilo && u.silo_missiles < 4 => {
                    let t = self.catalog.get(&u.type_id);
                    (
                        u.army,
                        u.silo_missiles,
                        u.silo_progress,
                        t.map(|x| x.missile_cost_mass).unwrap_or(250 * SCALE),
                        t.map(|x| x.missile_cost_energy).unwrap_or(5_000 * SCALE),
                        (u.pos.x, u.pos.y, u.altitude),
                        u.adj,
                    )
                }
                // Phase 18: strategic missile defense builds its interceptor ammo.
                Some(u)
                    if u.alive
                        && u.role == Role::MissileDefense
                        && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.ammo_cap > u.silo_missiles) =>
                {
                    (
                        u.army,
                        u.silo_missiles,
                        u.silo_progress,
                        ANTI_NUKE_COST_MASS,
                        ANTI_NUKE_COST_ENERGY,
                        (u.pos.x, u.pos.y, u.altitude),
                        u.adj,
                    )
                }
                _ => continue,
            };
            let _ = missiles;
            let step_m = AdjState::scale_build_step((cm / 150).max(SCALE), adj.mass_build_ppm);
            let step_e = AdjState::scale_build_step((ce / 150).max(10 * SCALE), adj.energy_build_ppm);
            // Phase 152: missile construction is paid at the army's efficiency; partial
            // payments add up to a step.
            let f = self.armies[army as usize].draw(step_m, step_e);
            let whole = {
                let Some(u) = self.units.get_mut(&id) else { continue };
                u.econ_frac += f;
                let whole = u.econ_frac >= EFF_FULL;
                if whole {
                    u.econ_frac -= EFF_FULL;
                }
                whole
            };
            if whole {
                let next_p = progress + 1;
                if next_p >= 150 {
                    if let Some(u) = self.units.get_mut(&id) {
                        u.silo_missiles += 1;
                        u.silo_progress = 0;
                    }
                    self.emit_event(SimEvent::BuildSpark { pos, army });
                } else if let Some(u) = self.units.get_mut(&id) {
                    u.silo_progress = next_p;
                }
            }
        }
    }

    /// Recharges energy-hungry weapons (`EnergyRequired` / `EnergyDrainPerSecond` in FA
    /// `defaultweapons.lua` L132-164). Fast-paths out immediately when no weapon has debt.
    fn step_weapon_charge(&mut self) {
        if !self.weapon_charge_active {
            return;
        }
        let mut any_left = false;
        for u in self.units.values_mut() {
            if !u.alive || u.carried_by.is_some() {
                continue;
            }
            let a = &mut self.armies[u.army as usize];
            // Phase 152: Overcharge pause and its post-shot drain (`EnergyDrainPerSecond`).
            if u.oc_pause > 0 {
                u.oc_pause -= 1;
                any_left = true;
            }
            if u.oc_debt > 0 {
                let rate = self
                    .catalog
                    .get(&u.type_id)
                    .and_then(|t| t.ext.overcharge)
                    .unwrap_or(OverchargeSpec::FA_ACU)
                    .drain_per_tick;
                // Phase 152: an economy event, paid at the army's efficiency.
                let need = u.oc_debt.min(rate);
                let f = a.draw(0, need);
                u.oc_debt -= (need as i128 * f as i128 / EFF_FULL as i128) as i64;
                any_left = true;
            }
            for w in &mut u.weapons {
                if w.energy_debt > 0 {
                    let rate = if w.energy_drain_per_tick > 0 { w.energy_drain_per_tick } else { w.energy_debt };
                    let need = w.energy_debt.min(rate);
                    let f = a.draw(0, need);
                    w.energy_debt -= (need as i128 * f as i128 / EFF_FULL as i128) as i64;
                    if w.energy_debt > 0 {
                        any_left = true;
                    }
                }
            }
        }
        self.weapon_charge_active = any_left;
    }

    fn new_job(
        &mut self,
        army: ArmyId,
        builder_rate: i64,
        unit_type: &str,
        x: i64,
        y: i64,
        mp: Option<usize>,
    ) -> Option<BuildJob> {
        let t = self.catalog.get(unit_type)?;
        let cost_mass = self.wreck_discounted_mass(army, (x, y), t.cost_mass);
        let project =
            ConstructionProject::new(self.next_project, cost_mass, t.cost_energy, t.build_work, builder_rate.max(1));
        self.next_project += 1;
        Some(BuildJob { unit_type: unit_type.to_string(), x, y, project, mass_point: mp })
    }

    fn progress_job_with_adj(
        armies: &mut [Army],
        army: ArmyId,
        job: &mut BuildJob,
        own_rate: i64,
        assist_rate: i64,
        mass_ppm: i64,
        energy_ppm: i64,
    ) -> bool {
        let own = own_rate.max(0);
        let assist = assist_rate.max(0);
        let total = (own + assist).max(1);
        let blend = |ppm: i64| -> i64 {
            if ppm == ADJ_PPM || assist == 0 {
                ppm
            } else {
                ((own as i128 * ppm as i128 + assist as i128 * ADJ_PPM as i128 + (total as i128) / 2) / total as i128)
                    as i64
            }
        };
        let saved = job.project.build_rate;
        job.project.build_rate = total;
        // Phase 152: paid at the army's efficiency like every other consumer.
        let done = project_draw(&mut armies[army as usize], &mut job.project, blend(mass_ppm), blend(energy_ppm));
        job.project.build_rate = saved;
        done
    }

    fn complete_upgrade(&mut self, id: UnitId, target_type: &str) {
        let Some(new_t) = self.catalog.get(target_type).cloned() else {
            return;
        };
        let Some(u) = self.units.get_mut(&id) else {
            return;
        };
        let old_max = u.max_hp.max(1);
        let new_hp = ((u.hp as i128 * new_t.max_hp as i128) / old_max as i128).max(1).min(new_t.max_hp as i128) as i64;
        let was_immobile_struct = u.is_immobile_structure();
        let was_struct = u.role.is_structure();
        u.type_id = new_t.id.clone();
        u.role = new_t.role;
        u.tier = new_t.tier;
        u.domain = new_t.domain;
        u.speed = new_t.speed_per_tick;
        u.cur_speed = u.cur_speed.min(u.speed);
        u.motion = new_t.motion;
        u.max_hp = new_t.max_hp;
        u.hp = new_hp;
        u.shield_max_hp = new_t.shield_max_hp;
        u.shield_radius = new_t.shield_radius;
        u.shield_upkeep = new_t.shield_energy_upkeep;
        u.shield_regen = new_t.shield_regen_per_tick;
        u.shield_personal = false;
        // Phase 89: the new blueprint's shield timing, regen and auras.
        u.shield_timing = new_t.ext.shield_timing;
        u.enh.regen_per_tick = new_t.ext.regen_per_sec / TICK_HZ as i64;
        u.enh.auras = new_t.ext.auras.clone();
        u.omni_radius = new_t.ext.intel.omni_radius;
        if new_t.shield_max_hp > 0 {
            u.shield_on = true;
            u.shield_hp = new_t.shield_max_hp;
        }
        u.max_range = new_t.max_range();
        u.radius = new_t.radius;
        u.half_extents = new_t.box_half();
        u.height = new_t.size[1].max(SCALE / 4);
        u.eco = [new_t.mass_per_tick, new_t.energy_per_tick, new_t.storage_mass, new_t.storage_energy];
        // Phase 197: an in-place upgrade is a new building — its economy rank restarts
        // at 0 (a captured or gifted building keeps its rank; a rebuilt wreck is a
        // fresh spawn and also starts at 0).
        u.eco_rank = 0;
        u.eco_progress = 0;
        u.maint_eco = [new_t.ext.maint_mass_per_tick, new_t.ext.maint_energy_per_tick];
        u.maint_stalled = false;
        u.adj = AdjState::NEUTRAL;
        if was_immobile_struct || (new_t.role.is_structure() && new_t.speed_per_tick == 0) {
            self.walls_dirty = true;
        }
        if was_struct || new_t.role.is_structure() {
            self.adjacency_dirty = true;
        }
        u.vision_radius = new_t.vision_radius;
        u.radar_radius = new_t.radar_radius;
        u.sonar_radius = new_t.sonar_radius;
        // Phase 125: clamp carried hold to the upgraded type's capacity and keep valid hardpoints.
        let new_hold_cap = new_t.ext.salv.hold_cap.max(u.enh.salv.hold_cap);
        if u.salv.hold > new_hold_cap {
            u.salv.hold = new_hold_cap;
        }
        if new_t.ext.salv.deploy.is_none() {
            u.salv.deployed = false;
            u.salv.deploy_timer = 0;
            u.salv.deploy_target = false;
        }
        u.salv.hardpoint = 0;
        u.salv.swap = None;
        u.weapons = new_t.weapons.iter().map(WeaponState::from_type).collect();
        if u.weapons.iter().any(|w| w.energy_debt > 0) {
            self.weapon_charge_active = true;
        }
        u.can_fire_aa = u.weapons.iter().any(|w| w.anti_air);
        u.can_fire_surface = u.weapons.iter().any(|w| w.anti_surface);
        let ev_pos = (u.pos.x, u.pos.y, u.altitude);
        let ev_army = u.army;
        self.emit_event(SimEvent::UpgradeComplete { pos: ev_pos, army: ev_army });
    }

    /// Phase 18: enhancement maintenance (stealth / cloak / jammer / teleporter energy) and
    /// enhancement regeneration. Inert for units without enhancements.
    fn step_enhancements(&mut self) {
        let ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| u.alive && (u.enh.upkeep_per_tick > 0 || u.enh.regen_per_tick > 0))
            .map(|u| u.id)
            .collect();
        for id in ids {
            let (army, upkeep, regen) = {
                let u = &self.units[&id];
                (u.army, u.enh.upkeep_per_tick, u.enh.regen_per_tick)
            };
            // Phase 152: enhancement upkeep (stealth / cloak / jammer ...) is intel upkeep in FA
            // (`ShouldWatchIntel` counts enhancement maintenance): paid at the army's
            // efficiency, and a shortfall switches the unit's intel off for
            // `Intel.ReactivateTime` (default 10 s) while it keeps drawing.
            let f = if upkeep > 0 { self.armies[army as usize].draw(0, upkeep) } else { EFF_FULL };
            let reactivate =
                self.catalog.get(&self.units[&id].type_id).map(|t| t.ext.intel.reactivate_ticks).unwrap_or(100);
            let check = self.tick.is_multiple_of(5);
            let u = self.units.get_mut(&id).unwrap();
            if upkeep > 0 {
                if u.intel_off > 0 {
                    u.intel_off -= 1;
                } else if check && f < EFF_FULL {
                    u.intel_off = reactivate;
                }
            }
            u.enh.stalled = u.intel_off > 0;
            // SEB-9: 0 hp is dead in FA — regen never resurrects a unit awaiting cleanup.
            if regen > 0 && u.hp > 0 && u.hp < u.max_hp {
                u.hp = (u.hp + regen).min(u.max_hp);
            }
        }
    }

    /// Phase 89: teleport charging and warping, enhancement missile launchers building
    /// their missiles, auras applying their buffs, and timed buffs wearing off. Ascending
    /// unit ids; inert for units without these abilities.
    fn step_abilities(&mut self) {
        let tick = self.tick;
        let mut teleporting = Vec::new();
        let mut launchers = Vec::new();
        let mut aura_units = Vec::new();
        let mut expiring = Vec::new();
        for u in self.units.values().filter(|u| u.alive) {
            if matches!(u.orders.front(), Some(UnitOrder::Teleport { .. })) {
                teleporting.push(u.id);
            } else if u.teleport_progress > 0 {
                expiring.push(u.id);
            }
            if u.enh.missile.as_ref().is_some_and(|m| u.silo_missiles < m.storage) {
                launchers.push(u.id);
            }
            if u.enh.auras.iter().any(|a| tick.is_multiple_of(a.period_ticks.max(1) as u64)) {
                aura_units.push(u.id);
            }
            if u.buffs.iter().any(|b| b.expires <= tick) {
                expiring.push(u.id);
            }
        }

        // Teleport: FA drains `energy` evenly over `ticks` (an energy stall pauses the
        // charge), then warps the unit; it cannot move meanwhile.
        for id in teleporting {
            let Some(u) = self.units.get(&id) else { continue };
            let Some(UnitOrder::Teleport { x, y }) = u.orders.front().cloned() else { continue };
            let spec = self.catalog.get(&u.type_id).map(|t| t.ext.teleport).unwrap_or_default();
            if !self.can_teleport(u)
                || u.carried_by.is_some()
                || (u.enh.layer.field.teleport_needs_field && !self.in_own_field(u.army, (x, y)))
                || (u.enh.layer.field.teleport_cooldown > 0 && u.lay.field.gate_cooldown > 0)
            {
                let u = self.units.get_mut(&id).unwrap();
                u.orders.pop_front();
                u.teleport_progress = 0;
                u.teleport_frac = 0;
                continue;
            }
            let (army, p, ticks, tp_cd, is_node) = (
                u.army,
                u.teleport_progress as i64,
                spec.ticks.max(1) as i64,
                u.enh.layer.field.teleport_cooldown,
                self.catalog.get(&u.type_id).is_some_and(|t| fields::field_radius_of(t, u) > 0),
            );
            let cost = spec.energy * (p + 1) / ticks - spec.energy * p / ticks;
            // SEB-54 (Phase 97 leftover): FA `InitiateTeleportThread` waits for the
            // `TeleportDrain` economy event — the charge advances as the drain is
            // paid, so a stall slows it instead of pausing it all-or-nothing. Own
            // accumulator: teleporters often recharge a shield meanwhile, and that
            // uses the shared `econ_frac`.
            let f = if cost > 0 { self.armies[army as usize].draw(0, cost) } else { EFF_FULL };
            let u = self.units.get_mut(&id).unwrap();
            u.teleport_frac += f;
            if u.teleport_frac < EFF_FULL {
                continue;
            }
            u.teleport_frac -= EFF_FULL;
            u.teleport_progress += 1;
            if (u.teleport_progress as i64) < ticks {
                continue;
            }
            let from = (u.pos.x, u.pos.y, u.altitude);
            let dest = self.walkable_near(id, (x, y));
            let u = self.units.get_mut(&id).unwrap();
            u.orders.pop_front();
            u.teleport_progress = 0;
            u.teleport_frac = 0;
            u.pos = Vec2 { x: dest.0, y: dest.1 };
            u.path.clear();
            u.path_goal = None;
            u.cur_speed = 0;
            u.moving = false;
            if tp_cd > 0 {
                u.lay.field.gate_cooldown = tp_cd;
            }
            let to = (dest.0, dest.1, u.altitude);
            if is_node {
                self.fields_mark_dirty();
            }
            self.emit_event(SimEvent::Teleported { from, to, army });
        }

        // Enhancement launchers build missiles at the unit's build rate (FA silo build).
        for id in launchers {
            let Some(u) = self.units.get(&id) else { continue };
            if u.stunned > 0 || u.build_paused || u.carried_by.is_some() {
                continue;
            }
            let Some(m) = u.enh.missile.clone() else { continue };
            let rate = self.unit_build_stats(u).map(|r| r.0).unwrap_or(0).max(1);
            let (army, p) = (u.army, u.silo_progress.min(m.work));
            let next = (p + rate).min(m.work);
            let work = m.work.max(1);
            let cm = m.cost_mass * next / work - m.cost_mass * p / work;
            let ce = m.cost_energy * next / work - m.cost_energy * p / work;
            // Phase 152: paid at the army's efficiency, progress in proportion.
            let f = self.armies[army as usize].draw(cm, ce);
            let u = self.units.get_mut(&id).unwrap();
            let work = (next - p) as i128 * f as i128 + u.econ_frac as i128;
            u.econ_frac = (work % EFF_FULL as i128) as i64;
            let next = p + (work / EFF_FULL as i128) as i64;
            if next == p {
                continue;
            }
            if next >= m.work {
                u.silo_missiles += 1;
                u.silo_progress = 0;
            } else {
                u.silo_progress = next;
            }
        }

        // Auras: own (or allied) units in range matching the category filter get the buffs.
        let mut refresh: Vec<UnitId> = Vec::new();
        for src in aura_units {
            let Some(u) = self.units.get(&src) else { continue };
            if u.carried_by.is_some() {
                continue;
            }
            let (army, sp) = (u.army, (u.pos.x, u.pos.y));
            let auras: Vec<AuraSpec> =
                u.enh.auras.iter().filter(|a| tick.is_multiple_of(a.period_ticks.max(1) as u64)).cloned().collect();
            for aura in auras {
                let defs: Vec<Arc<BuffDef>> = aura.buffs.iter().filter_map(|r| self.catalog.resolve_buff(r)).collect();
                let r2 = (aura.radius as i128) * (aura.radius as i128);
                let targets: Vec<UnitId> =
                    self.units
                        .values()
                        .filter(|t| {
                            t.alive
                                && t.carried_by.is_none()
                                && (t.id != src || aura.include_self)
                                && (t.army == army || (aura.allies && self.are_allies(army, t.army)))
                                && dist_sq(sp, (t.pos.x, t.pos.y)) <= r2
                                && (aura.categories.is_empty()
                                    || self.catalog.get(&t.type_id).is_some_and(|ty| {
                                        ty.ext.categories.iter().any(|c| aura.categories.contains(c))
                                    }))
                        })
                        .map(|t| t.id)
                        .collect();
                for tid in targets {
                    for d in &defs {
                        if self.apply_buff(tid, d) {
                            refresh.push(tid);
                        }
                    }
                }
            }
        }
        for id in expiring {
            if let Some(u) = self.units.get_mut(&id) {
                let before = u.buffs.len();
                u.buffs.retain(|b| b.expires > tick);
                if !matches!(u.orders.front(), Some(UnitOrder::Teleport { .. })) {
                    u.teleport_progress = 0;
                    u.teleport_frac = 0;
                }
                if u.buffs.len() != before {
                    refresh.push(id);
                }
            }
        }
        refresh.sort_unstable();
        refresh.dedup();
        for id in refresh {
            self.refresh_abilities(id);
        }
    }

    /// Phase 89: puts timed buff `def` on unit `id` following its `Stacks` rule. Returns
    /// whether the unit's stats need recomputing (a re-applied buff only extends its time).
    fn apply_buff(&mut self, id: UnitId, def: &Arc<BuffDef>) -> bool {
        let tick = self.tick;
        let Some(u) = self.units.get_mut(&id) else {
            return false;
        };
        let expires = if def.duration_ticks == 0 { u64::MAX } else { tick + def.duration_ticks as u64 };
        let same_type = |b: &ActiveBuff| b.def.buff_type == def.buff_type;
        match def.stacks {
            BuffStacks::Ignore if u.buffs.iter().any(same_type) => false,
            BuffStacks::Stack | BuffStacks::Ignore => {
                u.buffs.push(ActiveBuff { def: Arc::clone(def), expires });
                true
            }
            BuffStacks::Replace => {
                let n_same = u.buffs.iter().filter(|b| same_type(b)).count();
                if n_same == 1
                    && let Some(b) = u.buffs.iter_mut().find(|b| b.def.name == def.name && same_type(b))
                {
                    b.expires = expires;
                    return false;
                }
                u.buffs.retain(|b| !same_type(b));
                u.buffs.push(ActiveBuff { def: Arc::clone(def), expires });
                true
            }
        }
    }

    /// Phase 18: finish enhancement `name` on unit `id` (install or remove), then refold
    /// every installed enhancement's effects into the unit.
    fn complete_enhancement(&mut self, id: UnitId, name: &str) {
        let type_id = self.units.get(&id).map(|u| u.type_id.clone()).unwrap_or_default();
        let Some(spec) = self
            .units
            .get(&id)
            .and_then(|u| self.catalog.get(&u.type_id))
            .and_then(|t| t.ext.enhancement(name))
            .cloned()
        else {
            return;
        };
        // SEB-9: shoulder-pod drones coexist with everything in their slot and never
        // evict — or get evicted by — same-slot occupants.
        let is_pod = |n: &str| abilities::is_pod_enh(&type_id, n);
        let Some(u) = self.units.get_mut(&id) else {
            return;
        };
        if spec.is_removal() {
            // FA `RemoveEnhancements` drops exactly the listed enhancements (removing a
            // drone never takes the shield with it).
            u.enh.installed.retain(|(_, n)| !spec.removes.contains(n));
        } else if is_pod(&spec.name) {
            u.enh.installed.retain(|(_, n)| *n != spec.name);
            u.enh.installed.push((spec.slot.clone(), spec.name.clone()));
        } else {
            u.enh.installed.retain(|(s, n)| *s != spec.slot || is_pod(n));
            u.enh.installed.push((spec.slot.clone(), spec.name.clone()));
        }
        u.enh.installed.sort();
        let ev = (u.pos.x, u.pos.y, u.altitude + 2 * SCALE);
        let army = u.army;
        let is_struct = u.role.is_structure();
        self.refresh_abilities(id);
        // SEB-9: pod install spawns its drone; a pod remove kills every linked drone
        // (FA kills both ACU drones on either remove).
        if !spec.is_removal() {
            self.spawn_pod_for_enh(id, &type_id, name);
        } else if spec.removes.iter().any(|n| is_pod(n)) {
            let linked: Vec<UnitId> = self.pods_of(id);
            for pid in linked {
                self.units.get_mut(&pid).unwrap().hp = 0;
            }
        }
        if is_struct {
            self.adjacency_dirty = true;
        }
        self.emit_event(SimEvent::UpgradeComplete { pos: ev, army });
    }

    /// Phase 89: whether unit `u` may teleport (blueprint `RULEUCC_Teleport` or an installed
    /// teleporter enhancement).
    pub fn can_teleport(&self, u: &Unit) -> bool {
        u.enh.teleport || self.catalog.get(&u.type_id).is_some_and(|t| t.ext.teleport_cap)
    }

    /// Phase 89: recomputes every ability-derived stat of unit `id` from its blueprint, its
    /// installed enhancements and its timed buffs: buffs (FA `BuffCalculate` over max health,
    /// regen, build rate, vision / omni / radar, production, speed and per-weapon damage /
    /// splash / range / rate of fire), enhancement weapons and missile launcher, shield,
    /// intel, fields, teleport and auras. HP bonuses apply as deltas so veterancy survives.
    fn refresh_abilities(&mut self, id: UnitId) {
        let catalog = &self.catalog;
        let Some(u) = self.units.get_mut(&id) else {
            return;
        };
        let Some(t) = catalog.get(&u.type_id) else {
            return;
        };
        let installed = |name: &str| u.enh.installed.iter().any(|(_, n)| n == name);
        let specs: Vec<&EnhancementSpec> = u.enh.installed.iter().filter_map(|(_, n)| t.ext.enhancement(n)).collect();
        let mut defs: Vec<Arc<BuffDef>> = Vec::new();
        for r in specs.iter().flat_map(|s| s.buffs.iter()) {
            if let Some(d) = catalog.resolve_buff(r) {
                defs.push(d);
            }
        }
        defs.extend(u.buffs.iter().map(|b| Arc::clone(&b.def)));
        let mods: Vec<&BuffMod> = defs.iter().flat_map(|d| d.mods.iter()).collect();
        let of = |a: BuffAffect| mods.iter().copied().filter(move |m| m.affect == a);

        let mut st = EnhancementState {
            installed: u.enh.installed.clone(),
            stalled: u.enh.stalled,
            auras: t.ext.auras.clone(),
            ..EnhancementState::default()
        };
        let build_rate = (buff_calc(t.build_rate * SCALE, of(BuffAffect::BuildRate)) + SCALE / 2).div_euclid(SCALE);
        st.build_rate = if build_rate != t.build_rate { build_rate.max(0) } else { 0 };
        for s in &specs {
            st.layer = st.layer.max(&s.layer);
            st.salv = st.salv.max(s.salv);
            st.engineering_tier = st.engineering_tier.max(s.engineering_tier);
            st.upkeep_per_tick += s.upkeep_per_tick;
            st.radar_stealth |= s.radar_stealth;
            st.cloak |= s.cloak;
            st.jammer_radius = st.jammer_radius.max(s.jammer_radius);
            st.stealth_field_radius = st.stealth_field_radius.max(s.stealth_field_radius);
            st.cloak_field_radius = st.cloak_field_radius.max(s.cloak_field_radius);
            st.teleport |= s.teleport;
            st.auras.extend(s.auras.iter().cloned());
        }
        st.missile = t.ext.enh_missiles.iter().find(|(e, _)| installed(e)).map(|(_, m)| m.clone());
        if st.missile.as_ref().map(|m| &m.label) != u.enh.missile.as_ref().map(|m| &m.label) {
            // FA empties the silo when the launcher changes (TML → Billy) or is removed.
            u.silo_missiles = 0;
            u.silo_progress = 0;
        }

        let health_bonus = buff_calc(t.max_hp, of(BuffAffect::MaxHealth)) - t.max_hp;
        let delta = health_bonus - u.enh.health_bonus;
        u.max_hp = (u.max_hp + delta).max(1);
        if delta > 0 {
            u.hp += delta;
        }
        // SEB-9: the floor keeps a debuffed unit alive, but never resurrects the dying.
        if u.hp > 0 {
            u.hp = u.hp.clamp(1, u.max_hp);
        }
        st.health_bonus = health_bonus;
        let regen_per_sec = if of(BuffAffect::RegenPercent).next().is_some() {
            // FA `RegenPercent` replaces the regen rate with a share of max health.
            buff_calc(u.max_hp, of(BuffAffect::RegenPercent))
        } else {
            buff_calc(t.ext.regen_per_sec, of(BuffAffect::Regen))
        };
        st.regen_per_tick = regen_per_sec.max(0) / TICK_HZ as i64;
        let per_sec = |v: i64| v * TICK_HZ as i64;
        st.mass_per_tick = (buff_calc(per_sec(t.mass_per_tick), of(BuffAffect::MassProduction))
            - per_sec(t.mass_per_tick))
            / TICK_HZ as i64;
        st.energy_per_tick = (buff_calc(per_sec(t.energy_per_tick), of(BuffAffect::EnergyProduction))
            - per_sec(t.energy_per_tick))
            / TICK_HZ as i64;
        u.vision_radius = buff_calc(t.vision_radius, of(BuffAffect::VisionRadius)).max(0);
        u.omni_radius = buff_calc(t.ext.intel.omni_radius, of(BuffAffect::OmniRadius)).max(0);
        let radar_folded = t
            .ext
            .salv
            .deploy
            .as_ref()
            .is_some_and(|d| d.mode == DeployMode::Radar && (!u.salv.deployed || u.salv.deploy_timer > 0));
        u.radar_radius = if radar_folded { 0 } else { buff_calc(t.radar_radius, of(BuffAffect::RadarRadius)).max(0) };
        let move_mult = buff_calc(SCALE, of(BuffAffect::MoveMult)).max(0);
        u.speed = t.speed_per_tick * move_mult / SCALE;

        let old_cd: Vec<u32> = u.weapons.iter().map(|w| w.cooldown).collect();
        let old_yaw: Vec<i64> = u.weapons.iter().map(|w| w.yaw).collect();
        let old_debt: Vec<i64> = u.weapons.iter().map(|w| w.energy_debt).collect();
        let old_unpack: Vec<(u32, u32)> = u.weapons.iter().map(|w| (w.unpacked, w.idle_unpacked)).collect();
        let adj_rof_ppm = u.adj.effective_rof_ppm();
        // Phase 125: modular hardpoint loadout replaces the blueprint's base weapons.
        let base_weapons: &[WeaponType] = t
            .ext
            .salv
            .hardpoints
            .as_ref()
            .and_then(|hp| hp.options.get(u.salv.hardpoint as usize))
            .map(|o| o.weapons.as_slice())
            .unwrap_or(&t.weapons);
        let enabled = base_weapons.iter().chain(t.ext.enh_weapons.iter().filter(|(e, _)| installed(e)).map(|(_, w)| w));
        u.weapons = enabled
            .enumerate()
            .map(|(i, w)| {
                let on = |a: BuffAffect| mods.iter().copied().filter(move |m| m.affect == a && m.applies_to(&w.label));
                let damage = buff_calc(w.damage, on(BuffAffect::Damage)).max(1);
                let splash = buff_calc(w.splash_radius, on(BuffAffect::DamageRadius)).max(0);
                let r = buff_calc(w.range, on(BuffAffect::MaxRadius)).max(0);
                let rof_val = buff_calc(SCALE, on(BuffAffect::RateOfFire));
                // Phase 97 + FA adjacency: rate-of-fire buffs scale the whole fire cycle
                // (`RateOfFire` Mult < 1 = faster; never shorter than the cycle's salvo).
                let combined_rof_ppm =
                    ((rof_val as i128 * adj_rof_ppm as i128 + (SCALE as i128) / 2) / SCALE as i128) as i64;
                let reset = if combined_rof_ppm != ADJ_PPM && combined_rof_ppm > 0 {
                    ((i64::from(w.reset) * combined_rof_ppm + ADJ_PPM / 2) / ADJ_PPM)
                        .max(i64::from(w.burst.last_offset()) + 1)
                        .min(i64::from(u32::MAX)) as u32
                } else {
                    w.reset
                };
                WeaponState {
                    damage,
                    range_sq: (r as i128) * (r as i128),
                    reset,
                    cooldown: old_cd.get(i).copied().unwrap_or(0).min(reset),
                    splash_radius: splash,
                    yaw: old_yaw.get(i).copied().unwrap_or(0),
                    energy_debt: old_debt.get(i).copied().unwrap_or(0),
                    unpacked: old_unpack.get(i).map_or(0, |u| u.0.min(w.fire.unpack_ticks)),
                    idle_unpacked: old_unpack.get(i).map_or(0, |u| u.1),
                    // SEB-46: script-gated stuns stay off until the unlock installs.
                    stun: match &w.stun_gated_by {
                        Some(e) if !installed(e) => None,
                        _ => w.stun,
                    },
                    ..WeaponState::from_type(w)
                }
            })
            .collect();
        // Torpedo-only units (subs) range with their torpedoes; others with their guns.
        u.max_range = u
            .weapons
            .iter()
            .filter(|w| !w.naval_only)
            .map(|w| isqrt(w.range_sq))
            .max()
            .or_else(|| u.weapons.iter().map(|w| isqrt(w.range_sq)).max())
            .unwrap_or(0);
        u.can_fire_aa = u.weapons.iter().any(|w| w.anti_air);
        u.can_fire_surface = u.weapons.iter().any(|w| w.anti_surface);

        match specs.iter().rev().find_map(|s| s.shield.as_ref()) {
            Some(s) => {
                let fresh = u.shield_max_hp != s.max_hp;
                u.shield_max_hp = s.max_hp;
                u.shield_radius = s.radius;
                u.shield_regen = s.regen_per_tick;
                u.shield_upkeep = s.upkeep_per_tick;
                u.shield_personal = s.personal;
                u.shield_timing = s.timing;
                if fresh {
                    u.shield_on = true;
                    u.shield_hp = s.max_hp;
                    u.shield_recharge_cd = 0;
                    u.shield_regen_wait = 0;
                }
            }
            None => {
                if u.shield_max_hp != t.shield_max_hp || u.shield_radius != t.shield_radius {
                    // An enhancement shield was removed: back to the blueprint's.
                    u.shield_max_hp = t.shield_max_hp;
                    u.shield_radius = t.shield_radius;
                    u.shield_hp = u.shield_hp.min(t.shield_max_hp);
                    u.shield_on = t.shield_max_hp > 0;
                    u.shield_recharge_cd = 0;
                }
                u.shield_regen = t.shield_regen_per_tick;
                u.shield_upkeep = t.shield_energy_upkeep;
                u.shield_personal = false;
                u.shield_timing = t.ext.shield_timing;
            }
        }
        u.enh = st;
        self.fields_mark_dirty();
    }

    /// `(build_rate, build_range)` of a unit including Phase 18 enhancement overrides.
    fn unit_build_stats(&self, u: &Unit) -> Option<(i64, i64)> {
        self.catalog.get(&u.type_id).map(|t| {
            let rate = if u.enh.build_rate > 0 { u.enh.build_rate } else { t.build_rate };
            (rate, t.build_range.max(u.enh.layer.build_range))
        })
    }

    fn step_construction(&mut self) {
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        // Phase 18 unit cap: live units + started constructions per army (only when capped).
        let mut cap_counts: Vec<u32> = vec![0; self.armies.len()];
        if self.options.unit_cap > 0 {
            for u in self.units.values().filter(|u| u.alive) {
                cap_counts[u.army as usize] += 1 + u32::from(Self::job_spawns_unit(u));
            }
        }
        let cap = self.options.unit_cap;
        let capped = |counts: &[u32], army: ArmyId| cap > 0 && counts[army as usize] >= cap;

        // Pre-compute allied build-rate assist contributions in ascending ID order.
        let mut assist_bonus: BTreeMap<UnitId, i64> = BTreeMap::new();
        for &id in &ids {
            let Some(u) = self.units.get(&id) else { continue };
            if !u.alive || !(u.role.is_builder() || u.role == Role::EngStation) || u.carried_by.is_some() {
                continue;
            }
            if let Some(UnitOrder::Assist(target_id)) = u.orders.front()
                && let Some(target) = self.units.get(target_id).filter(|t| t.alive && self.are_allies(u.army, t.army))
            {
                let (br, brange) = self.unit_build_stats(u).unwrap_or((0, 0));
                let reach = (brange + target.radius + u.radius) as i128;
                if dist_sq((u.pos.x, u.pos.y), (target.pos.x, target.pos.y)) <= reach * reach {
                    *assist_bonus.entry(*target_id).or_insert(0) += br;
                }
            }
        }

        for id in ids {
            // Phase 54: plain mobile units with nothing to build skip the whole pass.
            if self.units.get(&id).is_some_and(|u| {
                u.role == Role::Mobile
                    && u.build.is_none()
                    && u.production.is_empty()
                    && !matches!(
                        u.orders.front(),
                        Some(
                            UnitOrder::Build { .. }
                                | UnitOrder::Repair(_)
                                | UnitOrder::Assist(_)
                                | UnitOrder::Reclaim { .. }
                                | UnitOrder::Upgrade(_)
                                | UnitOrder::Enhance(_)
                                | UnitOrder::LaunchMissile { .. }
                        )
                    )
            }) {
                continue;
            }
            let (alive, role, army, pos, radius, rate, head, adj, silocnt, type_id) = match self.units.get(&id) {
                Some(u) => (
                    u.alive && u.carried_by.is_none(),
                    u.role,
                    u.army,
                    (u.pos.x, u.pos.y),
                    u.radius,
                    self.unit_build_stats(u),
                    u.orders.front().cloned(),
                    u.adj,
                    u.silo_missiles,
                    u.type_id.clone(),
                ),
                None => continue,
            };
            if !alive
                || self.units[&id].stunned > 0
                || self.units[&id].build_paused
                || self.units[&id].lay.field.unpowered
            {
                continue;
            }

            // Missile launch execution for MissileSilo (Phase 89: and enhancement launchers).
            let launcher = self.units[&id].enh.missile.clone();
            if (role == Role::MissileSilo || launcher.is_some())
                && let Some(UnitOrder::LaunchMissile { x, y }) = head
            {
                self.units.get_mut(&id).unwrap().orders.pop_front();
                if silocnt > 0 {
                    self.units.get_mut(&id).unwrap().silo_missiles -= 1;
                    let ut = self.catalog.get(&type_id);
                    let emp_break = ut.is_some_and(|t| t.ext.layer.field.emp_shield_break);
                    let outer = if launcher.is_none() || role == Role::MissileSilo {
                        ut.map(|t| t.ext.missile_outer).unwrap_or_default()
                    } else {
                        (0, 0)
                    };
                    let (is_nuke, dmg, spl, missile_stun) = match &launcher {
                        Some(m) if role != Role::MissileSilo => (m.nuke, m.damage, m.splash, None),
                        _ => (
                            ut.is_some_and(|t| t.tier >= 3),
                            ut.map(|t| t.missile_damage).unwrap_or(6_000 * SCALE),
                            ut.map(|t| t.missile_splash).unwrap_or(4 * SCALE),
                            ut.and_then(|t| t.missile_stun),
                        ),
                    };
                    self.spawn_projectile_full(
                        army,
                        Vec2 { x: pos.0, y: pos.1 },
                        Vec2 { x, y },
                        if is_nuke { 8 * SCALE / TICK_HZ as i64 } else { 14 * SCALE / TICK_HZ as i64 },
                        dmg,
                        spl,
                        if is_nuke { ShellClass::Nuke } else { ShellClass::Missile },
                        false,
                    );
                    // Rules 53: the launcher gets the credit for the kills.
                    if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
                        p.shooter = id;
                    }
                    if outer.0 > 0
                        && let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1))
                    {
                        p.outer = outer;
                    }
                    if let Some((ticks, radius, tiers, disallow)) = missile_stun
                        && let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1))
                    {
                        p.stun_ticks = ticks;
                        p.stun_radius = radius;
                        p.shell.stun_tiers = tiers;
                        p.shell.stun_disallow = disallow;
                        if emp_break {
                            p.emp_shield_break = true;
                        }
                    }
                    self.emit_event(SimEvent::MissileLaunched {
                        pos: (pos.0, pos.1, 4 * SCALE),
                        is_nuke,
                        army,
                        source: id,
                    });
                }
                continue;
            }

            // In-place upgrades (Factories, Extractors, Shields, Radars)
            if let Some(UnitOrder::Upgrade(target_type)) = head.as_ref()
                && !role.is_builder()
            {
                // SEB-136: only an actual upgrade job may complete as one. A factory
                // mid-production finishes its current unit first via the normal
                // production path below (which starts nothing new while Upgrade heads
                // the orders); completing the adopted production job as the upgrade
                // used to morph the factory into the produced unit.
                let foreign = self.units[&id].build.as_ref().is_some_and(|j| j.unit_type != *target_type);
                let producer = role.is_factory() || self.catalog.get(&type_id).is_some_and(|t| t.ext.mobile_factory);
                if foreign && producer {
                    // Fall through to the factory branch: the current item finishes and
                    // rolls out, queued items wait, the upgrade starts from zero after.
                } else {
                    if foreign {
                        // A non-producer's stale job (e.g. a superseded enhancement)
                        // can never become this upgrade: drop it like a builder's
                        // cancelled job rather than adopt it.
                        self.cancel_build(id);
                    }
                    let own_upg_rate = rate.map(|r| r.0).unwrap_or(15).max(15);
                    let assist = assist_bonus.get(&id).copied().unwrap_or(0);
                    let upg_rate = own_upg_rate + assist;
                    if self.units[&id].build.is_none() {
                        let job = self.new_job(army, upg_rate, target_type, pos.0, pos.1, None);
                        self.units.get_mut(&id).unwrap().build = job;
                    }
                    if let Some(mut job) = self.units.get_mut(&id).unwrap().build.take() {
                        if Self::progress_job_with_adj(
                            &mut self.armies,
                            army,
                            &mut job,
                            own_upg_rate,
                            assist,
                            adj.mass_build_ppm,
                            adj.energy_build_ppm,
                        ) {
                            debug_assert_eq!(
                                job.unit_type, *target_type,
                                "only the upgrade job completes as an upgrade"
                            );
                            let done_tid = job.unit_type.clone();
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                            self.complete_upgrade(id, &done_tid);
                        } else {
                            self.units.get_mut(&id).unwrap().build = Some(job);
                        }
                    }
                    continue;
                }
            }

            let Some((build_rate, build_range)) = rate else {
                continue;
            };
            // FA adjacency (`EnergyActive` / `MassActive`) reduces resource cost, never build rate.
            let mut own_rate = build_rate;
            let mut eff_assist = assist_bonus.get(&id).copied().unwrap_or(0);
            // Phase 71: build-rate bonus of a mission base manager's army.
            if let Some(eco) = self.mission_eco.get(army as usize)
                && eco[4] > 0
            {
                own_rate = own_rate * eco[4] / 100;
                eff_assist = eff_assist * eco[4] / 100;
            }

            let (mobile_factory, mobile_builder) =
                self.catalog.get(&type_id).map_or((false, false), |t| (t.ext.mobile_factory, t.ext.mobile_builder));
            // Phase 124: severed structures (and builders working outside the roots) work slower.
            if self.layers.is_some() {
                let site = match &head {
                    Some(UnitOrder::Build { unit_type, x, y }) => Some((unit_type.as_str(), *x, *y)),
                    _ => None,
                };
                let pct = self.root_rate_pct(&self.units[&id], site);
                if pct != 100 {
                    own_rate = (own_rate * pct / 100).max(1);
                    if eff_assist > 0 {
                        eff_assist = (eff_assist * pct / 100).max(1);
                    }
                }
            }
            // Phase 125: unanchored mobile crawler factories produce at their moving build rate.
            if self.salvage_active {
                let pct = self.crawler_build_rate_pct(&self.units[&id]);
                if pct != 100 {
                    own_rate = (own_rate * pct / 100).max(1);
                    if eff_assist > 0 {
                        eff_assist = (eff_assist * pct / 100).max(1);
                    }
                }
            }
            if role.is_factory() || mobile_factory {
                // SEB-136: while an Upgrade order heads the queue the current item
                // finishes, but nothing new starts (FA: the queue waits out the
                // upgrade and resumes on the upgraded factory).
                let upgrading = matches!(head, Some(UnitOrder::Upgrade(_)));
                if self.units[&id].build.is_none() && !capped(&cap_counts, army) && !upgrading {
                    let next = self.units.get_mut(&id).unwrap().production.pop_front();
                    if let Some(tid) = next {
                        let job = self.new_job(army, build_rate, &tid, pos.0, pos.1, None);
                        if job.is_some() && cap > 0 {
                            cap_counts[army as usize] += 1;
                        }
                        self.units.get_mut(&id).unwrap().build = job;
                    }
                }
                let mut job = match self.units.get_mut(&id).unwrap().build.take() {
                    Some(j) => j,
                    None => continue,
                };
                if Self::progress_job_with_adj(
                    &mut self.armies,
                    army,
                    &mut job,
                    own_rate,
                    eff_assist,
                    adj.mass_build_ppm,
                    adj.energy_build_ppm,
                ) {
                    let half_z = self.units[&id].half_extents.1.max(radius);
                    let exit = (pos.0, (pos.1 + half_z + 2 * SCALE).min(self.size.1));
                    // Phase 18 repeat-build: the finished unit goes back to the queue's end.
                    if let Some(f) = self.units.get_mut(&id)
                        && f.repeat_queue
                    {
                        f.production.push_back(job.unit_type.clone());
                    }
                    if let Some(nid) = self.spawn_unit(army, &job.unit_type, exit) {
                        // Phase 29: roll off onto open ground when the exit is built over.
                        let free = self.walkable_near(nid, exit);
                        // Phase 190 (rules 35): never into a pocket of the base that its
                        // buildings' skirts seal off from the rest of the map.
                        let free = self.unpocketed(nid, free);
                        if let Some(nu) = self.units.get_mut(&nid) {
                            nu.pos = Vec2 { x: free.0, y: free.1 };
                        }
                        self.armies[army as usize].units_built += 1;
                        // Phase 98: roll-offs spread over a ring of slots around the rally
                        // point (default: 8 m past the exit) so they never block the exit.
                        let (rally, k) = {
                            let f = self.units.get_mut(&id).unwrap();
                            f.rolloff_n = f.rolloff_n.wrapping_add(1);
                            (f.rally, f.rolloff_n - 1)
                        };
                        let centre = rally.unwrap_or((exit.0, (exit.1 + 8 * SCALE).min(self.size.1)));
                        let spot = Self::rally_spread_slot(centre, k);
                        let spot = self.clamp_to_map(spot.0, spot.1);
                        let spot = self.walkable_near(nid, spot);
                        let spot = self.reachable_goal(nid, spot);
                        let u = self.units.get_mut(&nid).unwrap();
                        if u.salv.deployed {
                            // Phase 125: factory-produced deployables roll off folded so they
                            // reach the rally point before unfolding.
                            u.salv.deployed = false;
                            if self
                                .catalog
                                .get(&u.type_id)
                                .and_then(|t| t.ext.salv.deploy.as_ref())
                                .is_some_and(|d| d.mode == salvage::DeployMode::Radar)
                            {
                                u.radar_radius = 0;
                            }
                        }
                        u.orders.push_back(UnitOrder::Move { x: spot.0, y: spot.1 });
                    }
                } else {
                    if self.tick.is_multiple_of(4) {
                        self.emit_event(SimEvent::BuildSpark { pos: (pos.0, pos.1, 2 * SCALE), army });
                    }
                    self.units.get_mut(&id).unwrap().build = Some(job);
                }
            } else if role.is_builder()
                || role == Role::EngStation
                || mobile_builder
                || matches!(head, Some(UnitOrder::Enhance(_) | UnitOrder::Reclaim { .. }))
            {
                // Phase 89: any unit with blueprint `Enhancements` installs them in place.
                match head {
                    Some(UnitOrder::Build { unit_type, x, y }) => {
                        let target_r = self.catalog.get(&unit_type).map(|t| t.radius).unwrap_or(0);
                        let reach = (build_range + target_r + radius) as i128;
                        if dist_sq(pos, (x, y)) > reach * reach {
                            continue;
                        }
                        if self.units[&id].build.is_none() && capped(&cap_counts, army) {
                            // Phase 18 unit cap: wait in place until a slot frees up.
                            continue;
                        }
                        // Phase 190 (rules 35): not while the builder stands on the site.
                        if self.units[&id].build.is_none() && self.site_walk_off(id, &unit_type, (x, y)).is_some() {
                            continue;
                        }
                        // Phase 124 / 126: roots / control field must cover the site.
                        if self.units[&id].build.is_none()
                            && self.layers.is_some()
                            && (!self.root_site_ok(army, Some(id), &unit_type, x, y, false)
                                || !self.field_site_ok(army, Some(id), &unit_type, x, y, false))
                        {
                            if !self.root_site_ok(army, Some(id), &unit_type, x, y, true)
                                || !self.field_site_ok(army, Some(id), &unit_type, x, y, true)
                            {
                                self.units.get_mut(&id).unwrap().orders.pop_front();
                            }
                            continue;
                        }
                        if self.units[&id].build.is_none() {
                            if cap > 0 {
                                cap_counts[army as usize] += 1;
                            }
                            let target_role = self.catalog.get(&unit_type).map(|t| t.role);
                            let is_mex = target_role == Some(Role::Extractor);
                            let is_hydro = target_role == Some(Role::Hydro);
                            let mp = if is_mex {
                                self.mass_points
                                    .iter()
                                    .position(|&m| m == (x, y))
                                    .filter(|&i| self.mass_claims[i].is_none())
                            } else {
                                None
                            };
                            let hp = if is_hydro {
                                self.hydro_points
                                    .iter()
                                    .position(|&h| h == (x, y))
                                    .filter(|&i| self.hydro_claims.get(i).copied().flatten().is_none())
                            } else {
                                None
                            };
                            let valid = if is_mex {
                                mp.is_some()
                            } else if is_hydro {
                                hp.is_some()
                            } else {
                                self.site_is_free(&unit_type, x, y)
                            };
                            if !valid {
                                self.units.get_mut(&id).unwrap().orders.pop_front();
                                continue;
                            }
                            if let Some(i) = mp {
                                self.mass_claims[i] = Some(id);
                            }
                            if let Some(i) = hp {
                                self.hydro_claims[i] = Some(id);
                            }
                            let job = self.new_job(army, build_rate, &unit_type, x, y, mp);
                            self.units.get_mut(&id).unwrap().build = job;
                        }
                        let Some(mut job) = self.units.get_mut(&id).unwrap().build.take() else {
                            continue;
                        };
                        if Self::progress_job_with_adj(
                            &mut self.armies,
                            army,
                            &mut job,
                            own_rate,
                            eff_assist,
                            adj.mass_build_ppm,
                            adj.energy_build_ppm,
                        ) {
                            if let Some(sid) = self.spawn_unit(army, &job.unit_type, (job.x, job.y)) {
                                self.armies[army as usize].units_built += 1;
                                if let Some(i) = job.mass_point {
                                    self.mass_claims[i] = Some(sid);
                                    self.units.get_mut(&sid).unwrap().mass_point = Some(i);
                                }
                                if let Some(i) = self.hydro_claims.iter().position(|&c| c == Some(id)) {
                                    self.hydro_claims[i] = Some(sid);
                                    self.units.get_mut(&sid).unwrap().hydro_point = Some(i);
                                }
                            }
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                        } else {
                            if self.tick.is_multiple_of(4) {
                                self.emit_event(SimEvent::BuildSpark { pos: (job.x, job.y, 2 * SCALE), army });
                            }
                            self.units.get_mut(&id).unwrap().build = Some(job);
                        }
                    }
                    Some(UnitOrder::Reclaim { x, y }) => {
                        let reach = build_range + 4 * SCALE;
                        let base_gain = (build_rate.max(1) * 400).max(SCALE / 5);
                        let gain = if self.salvage_active {
                            let mult = self.unit_reclaim_mult_pct(&self.units[&id]);
                            if mult != 100 { (base_gain * mult / 100).max(SCALE / 5) } else { base_gain }
                        } else {
                            base_gain
                        };
                        match self.reclaim_target((x, y)) {
                            Some((ReclaimKind::Wreck, wid, wpos))
                                if dist_sq(pos, wpos) <= (reach as i128) * (reach as i128) =>
                            {
                                let avail = self.wrecks[&wid].mass_left;
                                let harvested = self.harvest_reclaim_mass(id, army, avail, gain);
                                if harvested > 0 {
                                    let w = self.wrecks.get_mut(&wid).unwrap();
                                    w.mass_left -= harvested;
                                    if w.mass_left <= 0 {
                                        self.wrecks.remove(&wid);
                                    }
                                }
                            }
                            Some((ReclaimKind::Unit, tid, tpos))
                                if tid != id && dist_sq(pos, tpos) <= (reach as i128) * (reach as i128) =>
                            {
                                // Phase 34: a live unit drains back into its mass cost; fully
                                // reclaimed units vanish (no wreck, no kill credit).
                                let hold_cap = self.unit_hold_cap(&self.units[&id]);
                                let free_hold =
                                    if hold_cap > 0 { (hold_cap - self.units[&id].salv.hold).max(0) } else { i64::MAX };
                                if free_hold > 0 {
                                    let cost = self
                                        .units
                                        .get(&tid)
                                        .and_then(|t| self.catalog.get(&t.type_id))
                                        .map_or(SCALE, |t| t.cost_mass.max(SCALE));
                                    let t = self.units.get_mut(&tid).unwrap();
                                    let eff_gain = gain.min(free_hold);
                                    let hp_loss = ((t.max_hp as i128 * eff_gain as i128) / cost as i128).max(1) as i64;
                                    let taken = hp_loss.min(t.hp);
                                    let value = ((cost as i128 * taken as i128) / t.max_hp.max(1) as i128) as i64;
                                    t.hp -= taken;
                                    let gone = t.hp <= 0;
                                    if gone {
                                        t.alive = false;
                                        t.hp = 0;
                                    }
                                    let structure = t.role.is_structure();
                                    let _ = self.harvest_reclaim_mass(id, army, value, value);
                                    if gone {
                                        self.units.get_mut(&id).unwrap().orders.pop_front();
                                        if structure {
                                            self.walls_dirty = true;
                                            self.adjacency_dirty = true;
                                        }
                                    }
                                }
                            }
                            Some((ReclaimKind::Prop, pid, ppos))
                                if dist_sq(pos, ppos) <= (reach as i128) * (reach as i128) =>
                            {
                                // Phase 34: props drain mass and energy at the wreck rate
                                // (energy ten times faster, matching its lower value).
                                let (avail_m, avail_e) = {
                                    let pr = &self.props[&pid];
                                    (pr.mass, pr.energy)
                                };
                                let dm = self.harvest_reclaim_mass(id, army, avail_m, gain);
                                let hold_full = avail_m > 0 && dm == 0;
                                let de = if hold_full { 0 } else { avail_e.min(gain * 10) };
                                if dm > 0 || de > 0 {
                                    let (done, src) = {
                                        let pr = self.props.get_mut(&pid).unwrap();
                                        pr.mass -= dm;
                                        pr.energy -= de;
                                        (pr.mass <= 0 && pr.energy <= 0, pr.src_xz)
                                    };
                                    if de > 0 {
                                        let a = &mut self.armies[army as usize];
                                        a.energy = (a.energy + de).min(a.energy_cap.max(a.energy));
                                    }
                                    if done {
                                        self.props.remove(&pid);
                                        self.props_gone.push(src);
                                    }
                                }
                            }
                            Some(_) => {}
                            None => {
                                self.units.get_mut(&id).unwrap().orders.pop_front();
                            }
                        }
                    }
                    Some(UnitOrder::Repair(tid)) => {
                        let tinfo = self
                            .unit(tid)
                            .filter(|t| self.are_allies(army, t.army))
                            .map(|t| ((t.pos.x, t.pos.y), t.radius, t.hp, t.max_hp, t.type_id.clone()));
                        let Some((tpos, tr, thp, tmax, ttype)) = tinfo else {
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                            continue;
                        };
                        // SEB-9: repair cannot resurrect — a 0-hp target dies at cleanup.
                        if thp >= tmax || thp <= 0 {
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                            continue;
                        }
                        let reach = (build_range + tr + radius) as i128;
                        if dist_sq(pos, tpos) > reach * reach {
                            continue;
                        }
                        let (cost_m, cost_e, work_total) = self
                            .catalog
                            .get(&ttype)
                            .map(|t| (t.cost_mass, t.cost_energy, t.build_work.max(1)))
                            .unwrap_or((100, 100, 100));
                        let need_hp = tmax - thp;
                        let step_work = build_rate.max(1);
                        let mut dummy = ConstructionProject::new(0, cost_m, cost_e, work_total, step_work);
                        let _ = project_draw(&mut self.armies[army as usize], &mut dummy, ADJ_PPM, ADJ_PPM);
                        let heal = ((tmax as i128 * dummy.progress as i128) / work_total as i128).max(1) as i64;
                        let actual_heal = heal.min(need_hp);
                        if let Some(t) = self.units.get_mut(&tid) {
                            t.hp = (t.hp + actual_heal).min(t.max_hp);
                            if t.hp >= t.max_hp {
                                self.units.get_mut(&id).unwrap().orders.pop_front();
                            }
                        }
                    }
                    Some(UnitOrder::Assist(tid)) => {
                        if !self.unit(tid).is_some_and(|t| self.are_allies(army, t.army)) {
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                        }
                    }
                    Some(UnitOrder::Capture(tid)) => {
                        // SEB-7: capture work accrues on the target at this capturer's
                        // build rate; at the target's build_work it transfers with its
                        // pods and cargo (FA's pod-transfer capture). Free: FA capture
                        // costs no resources, only time.
                        let tinfo = self
                            .unit(tid)
                            .filter(|t| !self.are_allies(army, t.army))
                            .map(|t| ((t.pos.x, t.pos.y), t.radius, t.army, t.type_id.clone()));
                        let Some((tpos, tr, tarmy, ttype)) = tinfo else {
                            // Dead, or no longer an enemy (captured, lent away).
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                            continue;
                        };
                        let reach = (build_range + tr + radius) as i128;
                        if dist_sq(pos, tpos) > reach * reach {
                            continue;
                        }
                        let work_total = self.catalog.get(&ttype).map(|t| t.build_work.max(1)).unwrap_or(100);
                        let done = {
                            let t = self.units.get_mut(&tid).unwrap();
                            t.capture_progress += build_rate.max(1);
                            t.capture_progress >= work_total
                        };
                        if !done {
                            continue;
                        }
                        if self.at_unit_cap(army) {
                            // No room: hold the finished progress and retry.
                            continue;
                        }
                        self.transfer_units(tarmy, &[tid], army, true);
                        if self.unit(tid).is_some_and(|t| t.army == army) {
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                        }
                        // Else someone else took it first; the order stays and the
                        // (reset) progress restarts against the new owner.
                    }
                    Some(UnitOrder::Enhance(name)) => {
                        // Phase 18: in-place ACU/SCU enhancement, paid like construction.
                        if self.units[&id].build.is_none() {
                            let spec = self
                                .catalog
                                .get(&type_id)
                                .and_then(|t| t.ext.enhancement(&name))
                                .filter(|s| Self::enhancement_allowed(&type_id, &self.units[&id].enh, s))
                                .map(|s| (s.cost_mass, s.cost_energy, s.build_work));
                            let Some((cm, ce, work)) = spec else {
                                self.units.get_mut(&id).unwrap().orders.pop_front();
                                continue;
                            };
                            let project = ConstructionProject::new(self.next_project, cm, ce, work, build_rate.max(1));
                            self.next_project += 1;
                            self.units.get_mut(&id).unwrap().build = Some(BuildJob {
                                unit_type: name.clone(),
                                x: pos.0,
                                y: pos.1,
                                project,
                                mass_point: None,
                            });
                        }
                        let Some(mut job) = self.units.get_mut(&id).unwrap().build.take() else {
                            continue;
                        };
                        if Self::progress_job_with_adj(
                            &mut self.armies,
                            army,
                            &mut job,
                            own_rate,
                            eff_assist,
                            adj.mass_build_ppm,
                            adj.energy_build_ppm,
                        ) {
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                            self.complete_enhancement(id, &name);
                        } else {
                            if self.tick.is_multiple_of(4) {
                                self.emit_event(SimEvent::BuildSpark { pos: (pos.0, pos.1, 2 * SCALE), army });
                            }
                            self.units.get_mut(&id).unwrap().build = Some(job);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Integer step toward `goal`, capped at `speed`, never overshooting.
    fn approach(pos: &mut Vec2, goal: (i64, i64), speed: i64) {
        let dx = goal.0 - pos.x;
        let dy = goal.1 - pos.y;
        let d = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
        if d <= speed {
            pos.x = goal.0;
            pos.y = goal.1;
            return;
        }
        pos.x += ((dx as i128) * (speed as i128) / (d as i128)) as i64;
        pos.y += ((dy as i128) * (speed as i128) / (d as i128)) as i64;
    }

    /// Phase 59: arrival radius for winged aircraft waypoints (cannot stop on a dime).
    fn winged_arrival_r(speed: i64) -> i64 {
        (speed * 3).max(6 * SCALE)
    }

    fn reached_waypoint(u: &Unit, goal: (i64, i64)) -> bool {
        if u.motion.winged {
            let r = Self::winged_arrival_r(u.speed) as i128;
            dist_sq((u.pos.x, u.pos.y), goal) <= r * r
        } else {
            (u.pos.x, u.pos.y) == goal
        }
    }

    /// Phase 59: smooth integer roll/bank update from heading rate (mrad/tick) and `Air.BankFactor`.
    fn update_air_bank(u: &mut Unit, delta_yaw: i64, max_bank: i64) {
        let bf = u.motion.bank_factor_milli;
        let target_bank = if bf <= 0 {
            0
        } else {
            let rate_mrad_s = (delta_yaw as i128) * (TICK_HZ as i128);
            let factor_milli = (320i128 * (bf.clamp(100, 6_000) as i128)) / 1_000;
            ((rate_mrad_s * factor_milli) / 1_000).clamp(-(max_bank as i128), max_bank as i128) as i64
        };
        let err = target_bank - u.bank_mrad;
        if err.abs() <= 1 {
            u.bank_mrad = target_bank;
        } else {
            u.bank_mrad += err / 2;
        }
    }

    /// Phase 98: unit `id` is within a step of `goal` but a friendly unit already stands on it:
    /// close enough (two units can never share one point, they would jostle forever).
    fn goal_taken(&self, id: UnitId, goal: (i64, i64)) -> bool {
        let Some(u) = self.units.get(&id) else { return false };
        let reach = u.radius + SCALE;
        if dist_sq((u.pos.x, u.pos.y), goal) > (reach as i128) * (reach as i128) {
            return false;
        }
        let mut taken = false;
        self.spatial.for_each_in_radius(goal.0, goal.1, self.snap_reach.movers(u.domain == NavDomain::Air), |i| {
            let o = &self.spatial_snap[i as usize];
            if o.id != id
                && o.army == u.army
                && !o.is_struct
                && o.domain == u.domain
                && dist_sq((o.x, o.y), goal) <= (o.radius as i128) * (o.radius as i128)
            {
                taken = true;
            }
        });
        taken
    }

    /// Phase 98: `to`, unless that steps from an open cell of `g` onto a blocked one: then the
    /// x-only or z-only part of the step if that stays open, else `from`.
    fn guard_step(g: &PathGrid, from: (i64, i64), to: (i64, i64)) -> (i64, i64) {
        let open = |p: (i64, i64)| {
            let c = g.world_to_cell(p.0, p.1);
            !g.is_blocked(c.0, c.1)
        };
        if open(to) || !open(from) {
            to
        } else if open((to.0, from.1)) {
            (to.0, from.1)
        } else if open((from.0, to.1)) {
            (from.0, to.1)
        } else {
            from
        }
    }

    /// Rules 52 (SEB-134): the speed (per tick) a unit of top speed `max_speed` keeps while its
    /// hull is `ang` mrad off the direction it is steering for: full speed within 20°, a third
    /// of it at 60° (Phase 59), a sixth at 120°; beyond that it turns on the spot. (Rules
    /// 28..51 pivoted from 60°, which stopped every unit at every corner of a path.)
    fn turn_speed(max_speed: i64, ang: i64) -> i64 {
        let low = (max_speed / 3).max(1);
        let lower = (max_speed / 6).max(1);
        if ang > CORNER_PIVOT_MRAD {
            0
        } else if ang <= 349 {
            max_speed
        } else if ang <= 1_047 {
            low + (max_speed - low) * (1_047 - ang) / (1_047 - 349)
        } else {
            lower + (low - lower) * (CORNER_PIVOT_MRAD - ang) / (CORNER_PIVOT_MRAD - 1_047)
        }
    }

    /// Phase 151 (rules 28), rules 52: the speed cap (per tick) the path ahead of `u` imposes,
    /// looking at most `horizon` along it: it must be able to brake with `brake` to a stop at the
    /// final goal (`exit` = [`GoalExit::Stop`]) or at a corner beyond [`CORNER_PIVOT_MRAD`]
    /// (it pivots there), and to the [`Skirmish::turn_speed`] of any shallower corner on the way
    /// (rules 52: it slows into a corner and rounds it instead of stopping).
    fn path_speed_cap(u: &Unit, exit: GoalExit, horizon: i64, brake: i64, max_speed: i64) -> Option<i64> {
        let mut from = (u.pos.x, u.pos.y);
        let mut d: i64 = 0;
        let mut cap: Option<i64> = None;
        let n = u.path.len();
        let b = brake.max(1);
        let mut tighten = |c: i64| cap = Some(cap.map_or(c, |x| x.min(c)));
        for (i, &wp) in u.path.iter().enumerate() {
            d += isqrt(dist_sq(from, wp));
            let next = if i + 1 < n {
                Some(u.path[i + 1])
            } else {
                match exit {
                    GoalExit::Stop => {
                        tighten(Self::braking_speed(d, brake));
                        return cap;
                    }
                    GoalExit::Through => return cap,
                    GoalExit::Then(p) => Some(p),
                }
            };
            if let Some(nx) = next
                && nx != wp
                && wp != from
            {
                let a = combat::atan2_mrad(wp.0 - from.0, wp.1 - from.1);
                let c = combat::atan2_mrad(nx.0 - wp.0, nx.1 - wp.1);
                let ang = combat::wrap_mrad(c - a).abs();
                if ang > CORNER_PIVOT_MRAD {
                    tighten(Self::braking_speed(d, brake));
                    return cap;
                }
                if ang > 349 {
                    let vc = Self::turn_speed(max_speed, ang) as i128;
                    let extra = (vc * (vc + b as i128) / (2 * b as i128)) as i64;
                    tighten(Self::braking_speed(d + extra, brake));
                }
            }
            if d > horizon {
                return cap;
            }
            from = wp;
        }
        cap
    }

    /// Phase 151 (rules 28): highest speed (per tick) from which braking by `brake` per tick
    /// stops within `dist` (moves `v, v - b, .., b`: `v (v + b) / 2b <= dist`).
    fn braking_speed(dist: i64, brake: i64) -> i64 {
        let b = brake.max(1) as i128;
        let v = (isqrt(b * b + 8 * b * dist.max(0) as i128) as i128 - b) / 2;
        (v as i64).max(dist.min(brake)).max(1)
    }

    /// Phase 152 (rules 34): how much faster than its moving slot a formation member `d`
    /// behind it may run: `d / 10` per tick (Phase 98), but never faster than it can brake
    /// to the slot's speed within `d` with its `MaxBrake` (farust design).
    fn formation_catch_up(d: i64, brake: i64) -> i64 {
        Self::braking_speed(d, brake).min(d / 10)
    }

    /// Moves unit `id` along its path towards `goal` at up to `cap` (Phase 98: formation
    /// speed matching); true once it stands on `goal`. `exit` says what follows the goal
    /// (Phase 151: the unit brakes into a stop with `MaxBrake`).
    fn advance_along_path(&mut self, id: UnitId, goal: (i64, i64), cap: i64, exit: GoalExit) -> bool {
        let (max_x, max_y) = self.size;
        let grid = Self::unit_layer(&self.units[&id]).map(|l| Arc::clone(self.layer_grid(l)));
        let outside_pct = if self.units[&id].lay.field.unpowered {
            self.field_rule(self.units[&id].army).map(|r| r.outside_speed_pct).unwrap_or(50)
        } else {
            100
        };
        let obs = ObstacleView {
            boxes: &self.obstacles,
            cells: &self.obstacle_cells,
            grid: &self.base_grid,
            size: self.size,
        };
        let u = self.units.get_mut(&id).unwrap();
        u.moving = true;
        if (u.pos.x, u.pos.y) == goal {
            u.path.clear();
            u.path_goal = None;
            u.moving = false;
            u.cur_speed = (u.cur_speed - u.motion.brake_per_tick.max(1)).max(0);
            return true;
        }
        let clearance = u.radius.clamp(0, FOOTPRINT_CLEARANCE);
        let mut max_speed = u.speed.min(cap);
        // Phase 124: enemy biomass underfoot.
        if u.lay.slow_pct > 0 {
            max_speed = max_speed * (100 - u.lay.slow_pct) / 100;
        }
        // Phase 126: unpowered drone returning to a field moves at OutsideSpeedPct (50 %).
        if outside_pct != 100 {
            max_speed = (max_speed * outside_pct / 100).max(1);
        }
        if max_speed <= 0 {
            return false;
        }
        if let Some(back) = u.path.back_mut() {
            *back = goal;
        } else {
            u.path.push_back(goal);
        }
        // Drop any already-reached leading waypoints so heading aims at the next leg.
        while u.path.len() > 1 && u.path.front() == Some(&(u.pos.x, u.pos.y)) {
            u.path.pop_front();
        }
        // Rules 52 (SEB-134): a corner of at most 120° is rounded instead of driven to its tip.
        // Within the distance at which an arc of the unit's turning radius (`speed / turn rate`)
        // would begin, the unit aims at the leg after the corner, provided the straight line
        // to it is open (a unit-wide strip), so it keeps its speed through shallow corners and
        // never brakes, pivots and re-accelerates at every waypoint.
        if u.path.len() >= 2
            && let Some(g) = &grid
        {
            let cur = (u.pos.x, u.pos.y);
            let (w0, w1) = (u.path[0], u.path[1]);
            if w0 != cur && w1 != w0 {
                let a = combat::atan2_mrad(w0.0 - cur.0, w0.1 - cur.1);
                let b = combat::atan2_mrad(w1.0 - w0.0, w1.1 - w0.1);
                let theta = combat::wrap_mrad(b - a).abs();
                if theta <= CORNER_PIVOT_MRAD {
                    let omega = u.motion.turn_rate_mrad.max(1);
                    let radius = u.cur_speed.max(max_speed / 2).max(1) * 1_000 / omega;
                    let leg = isqrt(dist_sq(w0, w1));
                    let (cos_h, sin_h) = Self::cos_sin_mrad(theta / 2);
                    let reach = (radius * sin_h / cos_h.max(1)).min(leg / 2).max(0);
                    if reach > 0
                        && dist_sq(cur, w0) <= (reach as i128) * (reach as i128)
                        && formation::line_clear_wide(g, cur, w1, hpath::SMOOTH_MARGIN)
                    {
                        u.path.pop_front();
                    }
                }
            }
        }
        let wp = *u.path.front().unwrap();
        let dx = wp.0 - u.pos.x;
        let dy = wp.1 - u.pos.y;
        // Phase 59: blueprint turn rate + acceleration ramp-up for ground/hover/naval units.
        let mut pivoting = false;
        if dx != 0 || dy != 0 {
            let desired = combat::atan2_mrad(dx, dy);
            // Phase 151 (rules 28): a fresh unit turns from its spawn facing at its turn rate
            // (it used to snap to the first move's direction).
            u.heading_init = true;
            let turn = u.motion.turn_rate_mrad.max(1);
            let diff = combat::wrap_mrad(desired - u.heading_mrad);
            u.heading_mrad = combat::wrap_mrad(u.heading_mrad + diff.clamp(-turn, turn));
            let rem_diff = combat::wrap_mrad(desired - u.heading_mrad).abs();
            // Within 20°: full speed; 20°..120°: corner smoothly; beyond: pivot toward waypoint.
            let mut target_speed = Self::turn_speed(max_speed, rem_diff);
            // A unit that is (nearly) standing still turns on the spot beyond 60° as before
            // (rules 28); only a unit already rolling carves a wider corner.
            let standing_turn = rem_diff > 1_047 && u.cur_speed * 4 < max_speed;
            if standing_turn {
                target_speed = 0;
            }
            let accel = u.motion.accel_per_tick.max(1);
            let brake = u.motion.brake_per_tick.max(1);
            // Phase 151 (rules 28): brake into the goal and into corners it must pivot at with
            // `MaxBrake` instead of halting from full speed within one tick.
            let horizon = max_speed * (max_speed + brake) / (2 * brake) + 2 * max_speed;
            if let Some(cap) = Self::path_speed_cap(u, exit, horizon, brake, max_speed) {
                target_speed = target_speed.min(cap);
            }
            if u.cur_speed < target_speed {
                u.cur_speed = (u.cur_speed + accel).min(target_speed);
            } else {
                u.cur_speed = (u.cur_speed - brake).max(target_speed);
            }
            // Turning on the spot: no travel along the path until within 60° (sub-step
            // corrections to a waypoint closer than one full-speed step still apply).
            let far = dist_sq((u.pos.x, u.pos.y), wp) > (max_speed as i128) * (max_speed as i128);
            pivoting = (rem_diff > CORNER_PIVOT_MRAD || standing_turn) && far;
        }
        let mut budget = if pivoting { 0 } else { u.cur_speed.min(max_speed) };
        // Phase 151 (rules 28): a unit turning on the spot keeps its momentum along its hull
        // heading while it brakes, instead of stopping dead.
        if pivoting && u.cur_speed > 0 {
            let (c, s) = Self::cos_sin_mrad(u.heading_mrad);
            let step = u.cur_speed.min(max_speed) as i128;
            let to = (
                (u.pos.x + (step * s as i128 / SCALE as i128) as i64).clamp(0, max_x),
                (u.pos.y + (step * c as i128 / SCALE as i128) as i64).clamp(0, max_y),
            );
            let to = match &grid {
                Some(g) => Self::guard_step(g, (u.pos.x, u.pos.y), to),
                None => to,
            };
            u.pos = Vec2 { x: to.0, y: to.1 };
        }
        while budget > 0 {
            let Some(&wp) = u.path.front() else {
                break;
            };
            let before = u.pos;
            Self::approach(&mut u.pos, wp, budget);
            // Phase 98: never step from an open cell onto a blocked one (corner clipping of
            // off-centre legs); slide along the edge on the free axis instead.
            if let Some(g) = &grid {
                let p = Self::guard_step(g, (before.x, before.y), (u.pos.x, u.pos.y));
                if p != (u.pos.x, u.pos.y) {
                    // The plan runs into a blocked cell (built over, or a stale leg): re-plan.
                    u.path_goal = None;
                    u.pos = Vec2 { x: p.0, y: p.1 };
                    break;
                }
            }
            // Phase 190 (rules 35): never step into a structure's / site's footprint; slide
            // along its face toward the corner that leads on to the waypoint instead. A goal
            // inside the box is as close as the unit gets: it arrives at the face.
            if let Some((q, goal_inside)) = obs.slide((before.x, before.y), (u.pos.x, u.pos.y), wp, clearance) {
                let q = match &grid {
                    Some(g) if Self::guard_step(g, (before.x, before.y), q) != q => (before.x, before.y),
                    _ => q,
                };
                u.pos = Vec2 { x: q.0, y: q.1 };
                if goal_inside && wp == goal && u.path.len() <= 1 {
                    u.path.clear();
                    u.path_goal = None;
                    u.moving = false;
                    u.cur_speed = 0;
                    return true;
                }
                break;
            }
            let moved = isqrt(dist_sq((before.x, before.y), (u.pos.x, u.pos.y)));
            budget -= moved.max(1);
            if (u.pos.x, u.pos.y) == wp {
                u.path.pop_front();
            } else {
                break;
            }
        }
        if (u.pos.x, u.pos.y) == goal {
            u.path.clear();
            u.path_goal = None;
            true
        } else {
            false
        }
    }

    /// Phase 190 (rules 35): ground builder `id` heading for the site `goal` of its front
    /// `Build` order is out of build reach by at most [`BUILD_SHORTCUT`], and the straight line
    /// that brings it half a metre inside reach stays on open cells of its layer's grid
    /// (structures included) and outside every structure / site footprint. FA's builders close
    /// such gaps straight; farust's 4 m grid forbids the diagonal between two blocked cells, so
    /// the path walked around the whole base (40 m for a 4 m step in a dense base).
    fn build_shortcut(&self, id: UnitId, goal: (i64, i64)) -> bool {
        let Some(u) = self.units.get(&id) else { return false };
        let Some(UnitOrder::Build { unit_type, x, y }) = u.orders.front() else { return false };
        if (*x, *y) != goal || u.domain == NavDomain::Air {
            return false;
        }
        let Some(layer) = Self::unit_layer(u) else { return false };
        let target_r = self.catalog.get(unit_type).map(|t| t.radius).unwrap_or(0);
        let range = self.catalog.get(&u.type_id).map(|t| t.build_range).unwrap_or(0);
        let p = (u.pos.x, u.pos.y);
        let need = isqrt(dist_sq(p, goal)) - (range + target_r + u.radius);
        if need <= 0 || need > BUILD_SHORTCUT {
            return false;
        }
        let g = self.layer_grid(layer);
        let c = u.radius.clamp(0, FOOTPRINT_CLEARANCE);
        let len = need + SCALE / 2;
        let n = len / (SCALE / 2) + 1;
        (1..=n).all(|k| {
            let mut q = Vec2 { x: p.0, y: p.1 };
            Self::approach(&mut q, goal, len * k / n);
            let cell = g.world_to_cell(q.x, q.y);
            !g.is_blocked(cell.0, cell.1) && self.obstacles_at((q.x, q.y), c).next().is_none()
        })
    }

    /// Phase 190 (rules 35): one straight step of ground unit `id` toward `goal` past the end of
    /// its snapped path: guarded by the terrain-only grid of its layer, and never into a
    /// structure's or construction site's footprint (it stops at the edge instead).
    fn final_approach(&mut self, id: UnitId, goal: (i64, i64)) {
        let Some(u) = self.units.get(&id) else { return };
        let Some(layer) = Self::unit_layer(u) else { return };
        let from = (u.pos.x, u.pos.y);
        let step = u.speed.min(u.cur_speed + u.motion.accel_per_tick.max(1));
        let c = u.radius.clamp(0, FOOTPRINT_CLEARANCE);
        let mut to = Vec2 { x: from.0, y: from.1 };
        Self::approach(&mut to, goal, step);
        let to = Self::guard_step(self.base_layer_grid(layer), from, (to.x, to.y));
        let blocked = to == from || self.obstacles_at(to, c).next().is_some();
        let u = self.units.get_mut(&id).unwrap();
        if blocked {
            u.cur_speed = (u.cur_speed - u.motion.brake_per_tick.max(1)).max(0);
            return;
        }
        u.pos = Vec2 { x: to.0, y: to.1 };
        u.cur_speed = step;
        u.moving = true;
        // The hull turns toward the target at its blueprint turn rate.
        let desired = combat::atan2_mrad(to.0 - from.0, to.1 - from.1);
        let turn = u.motion.turn_rate_mrad.max(1);
        u.heading_mrad =
            combat::wrap_mrad(u.heading_mrad + combat::wrap_mrad(desired - u.heading_mrad).clamp(-turn, turn));
        u.heading_init = true;
    }

    /// Phase 59: aircraft movement & flight model (winged passes/dogfights, gunship strafe
    /// circles, and hover/VTOL cruise/landing).
    fn advance_air(&mut self, id: UnitId, intent: MoveIntent) {
        let (max_x, max_y) = self.size;
        let outside_pct = if self.units[&id].lay.field.unpowered {
            self.field_rule(self.units[&id].army).map(|r| r.outside_speed_pct).unwrap_or(50)
        } else {
            100
        };
        let u = self.units.get_mut(&id).unwrap();
        let max_v = if outside_pct != 100 { (u.speed * outside_pct / 100).max(1) } else { u.speed };
        if max_v <= 0 {
            return;
        }
        u.moving = true;
        let accel = u.motion.accel_per_tick.max(1);
        let brake = u.motion.brake_per_tick.max(1);

        // 1. Fixed-wing aircraft (`Air.Winged == true`): bombers make runs, fighters dogfight.
        if u.motion.winged {
            let min_v = u.motion.min_speed_per_tick.min(max_v).max(1);
            match intent {
                MoveIntent::Land { goal } => {
                    u.air_breakoff_ticks = 0;
                    let dx = goal.0 - u.pos.x;
                    let dy = goal.1 - u.pos.y;
                    let d = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
                    let desired = combat::atan2_mrad(dx, dy);
                    // Phase 151 (rules 28): turn from the spawn facing, never snap.
                    u.heading_init = true;
                    let close = d <= 30 * SCALE;
                    let omega =
                        if close { (u.motion.turn_rate_mrad * 4).max(500) } else { u.motion.turn_rate_mrad.max(1) };
                    let diff = combat::wrap_mrad(desired - u.heading_mrad);
                    let delta_yaw = diff.clamp(-omega, omega);
                    u.heading_mrad = combat::wrap_mrad(u.heading_mrad + delta_yaw);
                    Self::update_air_bank(u, delta_yaw, 800);
                    let target_v = if close { (max_v / 3).max(SCALE / 2).min(max_v) } else { max_v };
                    if u.cur_speed < target_v {
                        u.cur_speed = (u.cur_speed + accel).min(target_v);
                    } else {
                        u.cur_speed = (u.cur_speed - brake).max(target_v);
                    }
                    if close && d <= u.cur_speed {
                        u.pos.x = goal.0;
                        u.pos.y = goal.1;
                    } else {
                        let (cos_h, sin_h) = Self::cos_sin_mrad(u.heading_mrad);
                        let sx = ((u.cur_speed as i128) * (sin_h as i128) / (SCALE as i128)) as i64;
                        let sy = ((u.cur_speed as i128) * (cos_h as i128) / (SCALE as i128)) as i64;
                        u.pos.x = (u.pos.x + sx).clamp(0, max_x);
                        u.pos.y = (u.pos.y + sy).clamp(0, max_y);
                    }
                }
                MoveIntent::Waypoint { goal } => {
                    u.air_breakoff_ticks = 0;
                    let dx = goal.0 - u.pos.x;
                    let dy = goal.1 - u.pos.y;
                    let d = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
                    let desired = combat::atan2_mrad(dx, dy);
                    u.heading_init = true;
                    let omega = u.motion.turn_rate_mrad.max(1);
                    let diff = combat::wrap_mrad(desired - u.heading_mrad);
                    // Dubins anti-orbit check: if waypoint lies inside the minimum turning
                    // circle, fly straight briefly to clear it instead of circling forever.
                    let eff_v = u.cur_speed.max(min_v);
                    let turn_r = (eff_v as i128) * 1_000 / (omega as i128);
                    let (_, sin_d) = Self::cos_sin_mrad(diff.abs());
                    let inside_circle = (d as i128) * (SCALE as i128) < 2 * turn_r * (sin_d as i128);
                    let delta_yaw = if inside_circle && diff.abs() > 700 { 0 } else { diff.clamp(-omega, omega) };
                    u.heading_mrad = combat::wrap_mrad(u.heading_mrad + delta_yaw);
                    Self::update_air_bank(u, delta_yaw, 800);
                    let target_v = if diff.abs() <= 500 || delta_yaw == 0 {
                        max_v
                    } else {
                        min_v + (max_v - min_v) * (3_142 - diff.abs()).max(0) / 3_142
                    };
                    if u.cur_speed < target_v {
                        u.cur_speed = (u.cur_speed + accel).min(target_v);
                    } else {
                        u.cur_speed = (u.cur_speed - brake).max(target_v);
                    }
                    let (cos_h, sin_h) = Self::cos_sin_mrad(u.heading_mrad);
                    let sx = ((u.cur_speed as i128) * (sin_h as i128) / (SCALE as i128)) as i64;
                    let sy = ((u.cur_speed as i128) * (cos_h as i128) / (SCALE as i128)) as i64;
                    u.pos.x = (u.pos.x + sx).clamp(0, max_x);
                    u.pos.y = (u.pos.y + sy).clamp(0, max_y);
                    if Self::reached_waypoint(u, goal)
                        && matches!(u.orders.front(), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. }))
                    {
                        u.orders.pop_front();
                    }
                }
                MoveIntent::Engage { goal, target_vel, target_air } => {
                    let is_bomber_run = u.motion.bomber && !target_air;
                    // Phase 259 (rules 44): a bomb run steers for where the target will be when
                    // the string lands, and extends past it far enough to turn and line up a
                    // run as long as the bombs are thrown.
                    let bomb_run = is_bomber_run
                        .then(|| {
                            u.weapons.iter().find(|w| w.fire.bomb.is_some()).map(|w| {
                                let lead = i64::from(bomb_fall_ticks(u.altitude.max(SCALE)))
                                    + i64::from(w.burst.last_offset() / 2);
                                (lead, isqrt(w.range_sq))
                            })
                        })
                        .flatten();
                    let lead_ticks = match bomb_run {
                        Some((lead, _)) => lead,
                        None if target_air => 4,
                        None => 2,
                    };
                    let tp = (
                        (goal.0 + target_vel.0 * lead_ticks).clamp(0, max_x),
                        (goal.1 + target_vel.1 * lead_ticks).clamp(0, max_y),
                    );
                    let tx = tp.0 - u.pos.x;
                    let ty = tp.1 - u.pos.y;
                    let d = isqrt((tx as i128) * (tx as i128) + (ty as i128) * (ty as i128));
                    u.heading_init = true;
                    let (cos_h, sin_h) = Self::cos_sin_mrad(u.heading_mrad);
                    let ahead = (tx as i128) * (sin_h as i128) + (ty as i128) * (cos_h as i128);
                    // Trigger break-off pass after dropping ordnance or overshooting target.
                    if u.air_breakoff_ticks == 0 {
                        let trigger =
                            u.motion.break_off_trigger.max(if is_bomber_run { 18 * SCALE } else { 12 * SCALE });
                        let break_dist =
                            u.motion.break_off_dist.max(if is_bomber_run { 25 * SCALE } else { 8 * SCALE });
                        let passed = ahead <= 0 || d <= u.cur_speed.max(3 * SCALE);
                        let bomber_dropped =
                            is_bomber_run && u.weapons.iter().any(|w| w.anti_surface && w.cooldown > 0);
                        if d <= trigger && (passed || bomber_dropped) {
                            let min_t = if is_bomber_run { 14 } else { 5 };
                            // Phase 259: past the target by the bomb reach plus a turn diameter.
                            let (break_dist, max_t) = match bomb_run {
                                Some((_, reach)) => {
                                    let omega = u.motion.combat_turn_mrad.max(u.motion.turn_rate_mrad).max(1);
                                    let turn_d = 2 * max_v.max(1) * 1_000 / omega;
                                    (break_dist.max(reach + turn_d), 100)
                                }
                                None => (break_dist, 50),
                            };
                            let ticks = (break_dist / max_v.max(1)).clamp(min_t, max_t) as u16;
                            u.air_breakoff_ticks = ticks;
                        }
                    }
                    // Cancel break-off early if flying straight into a map edge.
                    let edge_margin = (25 * SCALE).min(max_x / 4).min(max_y / 4);
                    let hitting_edge = (u.pos.x < edge_margin && sin_h < 0)
                        || (u.pos.x > max_x - edge_margin && sin_h > 0)
                        || (u.pos.y < edge_margin && cos_h < 0)
                        || (u.pos.y > max_y - edge_margin && cos_h > 0);
                    if hitting_edge {
                        u.air_breakoff_ticks = 0;
                    }
                    // Phase 259: a bomb string under way flies straight, so it falls along one
                    // line (turning after the release dragged it off a crossing target).
                    let string_under_way =
                        bomb_run.is_some() && u.weapons.iter().any(|w| w.fire.bomb.is_some() && w.shot_idx > 0);
                    let (delta_yaw, target_v) = if u.air_breakoff_ticks > 0 {
                        u.air_breakoff_ticks -= 1;
                        (0, max_v)
                    } else if string_under_way {
                        (0, u.cur_speed)
                    } else {
                        let desired = combat::atan2_mrad(tx, ty);
                        let diff = combat::wrap_mrad(desired - u.heading_mrad);
                        let omega = u.motion.combat_turn_mrad.max(u.motion.turn_rate_mrad).max(1);
                        let dyaw = diff.clamp(-omega, omega);
                        let tv = min_v + (max_v - min_v) * (3_142 - diff.abs()).max(0) / 3_142;
                        (dyaw, tv)
                    };
                    u.heading_mrad = combat::wrap_mrad(u.heading_mrad + delta_yaw);
                    Self::update_air_bank(u, delta_yaw, 800);
                    if u.cur_speed < target_v {
                        u.cur_speed = (u.cur_speed + accel).min(target_v);
                    } else {
                        u.cur_speed = (u.cur_speed - brake).max(target_v);
                    }
                    let (cos_n, sin_n) = Self::cos_sin_mrad(u.heading_mrad);
                    let sx = ((u.cur_speed as i128) * (sin_n as i128) / (SCALE as i128)) as i64;
                    let sy = ((u.cur_speed as i128) * (cos_n as i128) / (SCALE as i128)) as i64;
                    u.pos.x = (u.pos.x + sx).clamp(0, max_x);
                    u.pos.y = (u.pos.y + sy).clamp(0, max_y);
                }
            }
            return;
        }

        // 2. Circling gunships in combat: strafe-circle around the target at weapon range.
        if u.motion.circling_air
            && let MoveIntent::Engage { goal, .. } = intent
        {
            u.air_breakoff_ticks = 0;
            let rx = u.pos.x - goal.0;
            let ry = u.pos.y - goal.1;
            let d = isqrt((rx as i128) * (rx as i128) + (ry as i128) * (ry as i128));
            if d <= u.max_range.max(12 * SCALE) {
                let orbit_r = (u.max_range * 3 / 4).clamp(6 * SCALE, 18 * SCALE);
                let (urx, ury) = if d > 0 {
                    (
                        ((rx as i128) * (SCALE as i128) / (d as i128)) as i64,
                        ((ry as i128) * (SCALE as i128) / (d as i128)) as i64,
                    )
                } else {
                    let (c, s) = Self::cos_sin_mrad(u.heading_mrad);
                    (s, c)
                };
                let sign = if u.id & 1 == 0 { 1 } else { -1 };
                let (utx, uty) = (-ury * sign, urx * sign);
                let steer = (
                    (goal.0
                        + ((urx as i128 * orbit_r as i128 + utx as i128 * (orbit_r * 2 / 3) as i128) / SCALE as i128)
                            as i64)
                        .clamp(0, max_x),
                    (goal.1
                        + ((ury as i128 * orbit_r as i128 + uty as i128 * (orbit_r * 2 / 3) as i128) / SCALE as i128)
                            as i64)
                        .clamp(0, max_y),
                );
                let dx = steer.0 - u.pos.x;
                let dy = steer.1 - u.pos.y;
                let desired = combat::atan2_mrad(dx, dy);
                u.heading_init = true;
                let omega = u.motion.turn_rate_mrad.max(1);
                // SEB-11: circling turns at `CirclingTurnMult` × the turn rate.
                let circle_omega = (omega as i128 * u.motion.circling_turn_mult_milli as i128 / 1000).max(1) as i64;
                let delta_yaw = combat::wrap_mrad(desired - u.heading_mrad).clamp(-circle_omega, circle_omega);
                u.heading_mrad = combat::wrap_mrad(u.heading_mrad + delta_yaw);
                Self::update_air_bank(u, delta_yaw, 350);
                let target_v = (max_v * 2 / 3).max(u.motion.min_speed_per_tick).min(max_v).max(1);
                if u.cur_speed < target_v {
                    u.cur_speed = (u.cur_speed + accel).min(target_v);
                } else {
                    u.cur_speed = (u.cur_speed - brake).max(target_v);
                }
                Self::approach(&mut u.pos, steer, u.cur_speed);
                return;
            }
        }

        // 3. Hover / VTOL aircraft (transports, CZAR, Novax, pod drones, gunship cruise):
        // smooth acceleration & turn rate with exact point arrival.
        // Phase 152 (rules 32): the ground velocity is steered, it never jumps. FA's engine
        // flies these craft with two controllers (`MohoEngine.dll` field help): `Air.KMove` /
        // `KMoveDamping` for "horizontal motion" and `KTurn` / `KTurnDamping` for "heading
        // changes". The old model moved straight at the point while only the hull turned, so
        // a queued corner swung the velocity 90° within one tick (a full-speed sideways
        // slide). Now last tick's velocity changes by at most the craft's acceleration
        // (`MaxAirspeed × KMove`, the Phase 59 value) per tick: the craft flies the turn.
        u.air_breakoff_ticks = 0;
        let goal = intent.goal();
        let dx = goal.0 - u.pos.x;
        let dy = goal.1 - u.pos.y;
        if dx != 0 || dy != 0 {
            let desired = combat::atan2_mrad(dx, dy);
            u.heading_init = true;
            let omega = u.motion.turn_rate_mrad.max(1);
            let delta_yaw = combat::wrap_mrad(desired - u.heading_mrad).clamp(-omega, omega);
            u.heading_mrad = combat::wrap_mrad(u.heading_mrad + delta_yaw);
            Self::update_air_bank(u, delta_yaw, 350);
            let rem_diff = combat::wrap_mrad(desired - u.heading_mrad).abs();
            let mut target_v = if rem_diff > 1_571 { (max_v / 2).max(1) } else { max_v };
            let d = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
            // Last tick's ground velocity (a push or a carried leg may have left it above top
            // speed: cap it).
            let mut v = (u.vel.0 as i128, u.vel.1 as i128);
            let sp = isqrt(v.0 * v.0 + v.1 * v.1) as i128;
            if sp > max_v as i128 {
                v = (v.0 * max_v as i128 / sp, v.1 * max_v as i128 / sp);
            }
            let sp = sp.min(max_v as i128);
            // Phase 151 (rules 28): brake into a landing point or the end of a move with
            // `MaxBrake` instead of halting from cruise speed in one tick. Phase 152: a craft
            // hovering over its attack target (`Engage` in this branch: CZAR-style
            // `HoverOverAttack`, non-circling gunships) brakes onto it as well.
            let stops = matches!(intent, MoveIntent::Land { .. } | MoveIntent::Engage { .. })
                || (matches!(u.orders.front(), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. }))
                    && !matches!(u.orders.get(1), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. })));
            // Travelling more than 60° off the point's bearing (it was overflown, or lies inside
            // the turning circle): only as fast as still stops on it, so the craft turns back
            // onto the point instead of circling it.
            let off_bearing = sp > 0 && 2 * (v.0 * dx as i128 + v.1 * dy as i128) < sp * d as i128;
            if stops || off_bearing {
                target_v = target_v.min(Self::braking_speed(d, brake.max(accel)));
            }
            let want = (dx as i128 * target_v as i128 / d as i128, dy as i128 * target_v as i128 / d as i128);
            let lim = if (target_v as i128) < sp { brake.max(accel) } else { accel } as i128;
            let mut dv = (want.0 - v.0, want.1 - v.1);
            let dvl = isqrt(dv.0 * dv.0 + dv.1 * dv.1) as i128;
            if dvl > lim {
                dv = (dv.0 * lim / dvl, dv.1 * lim / dvl);
            }
            let nv = (v.0 + dv.0, v.1 + dv.1);
            let ns2 = nv.0 * nv.0 + nv.1 * nv.1;
            u.cur_speed = isqrt(ns2);
            // This tick's step passes the point (it lies within the step's length) within a
            // quarter of one tick's velocity change of its line: the craft is put on it. A craft
            // lined up on the point flies an exact line to it, so this only absorbs rounding; a
            // point just beyond the step's end is reached on the next tick, so braking steps
            // are never lengthened.
            let along = dx as i128 * nv.0 + dy as i128 * nv.1;
            let tol = (lim / 4).max(2);
            let reach = if ns2 > 0 {
                let c = (nv.0 * along / ns2, nv.1 * along / ns2);
                (0..=ns2).contains(&along) && dist_sq((c.0 as i64, c.1 as i64), (dx, dy)) <= tol * tol
            } else {
                d as i128 <= tol
            };
            if reach {
                u.pos.x = goal.0;
                u.pos.y = goal.1;
                // Phase 151 (rules 28): reaching a queued move's point mid-tick carries the rest
                // of the tick's travel on (along the velocity) — no speed dip at waypoints.
                if ns2 > 0
                    && matches!(u.orders.front(), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. }))
                    && matches!(u.orders.get(1), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. }))
                {
                    u.orders.pop_front();
                    let rest = ns2 - along;
                    u.pos.x = (goal.0 + (nv.0 * rest / ns2) as i64).clamp(0, max_x);
                    u.pos.y = (goal.1 + (nv.1 * rest / ns2) as i64).clamp(0, max_y);
                    return;
                }
            } else {
                u.pos.x = (u.pos.x + nv.0 as i64).clamp(0, max_x);
                u.pos.y = (u.pos.y + nv.1 as i64).clamp(0, max_y);
            }
        }
        if (u.pos.x, u.pos.y) == goal
            && matches!(u.orders.front(), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. }))
        {
            u.orders.pop_front();
        }
    }

    /// Nearest live enemy of `army` to `p` within `radius`, filtered by air/surface weapon capability.
    fn nearest_enemy_filtered(
        &self,
        army: ArmyId,
        p: (i64, i64),
        radius: i64,
        can_aa: bool,
        can_surface: bool,
    ) -> Option<UnitId> {
        let team = self.armies.get(army as usize).map(|a| a.team).unwrap_or(army);
        Self::nearest_enemy_in(
            &self.spatial,
            &self.spatial_snap,
            &self.intel_oracle,
            team,
            army,
            p,
            radius,
            can_aa,
            can_surface,
            self.alliances.as_ref(),
        )
    }

    /// Pure spatial-snapshot form of [`Self::nearest_enemy_filtered`] (usable from workers).
    #[allow(clippy::too_many_arguments)]
    fn nearest_enemy_in(
        spatial: &SpatialGrid,
        snap: &[UnitSpatialSnap],
        intel: &intel_gate::IntelOracle,
        team: u8,
        army: ArmyId,
        p: (i64, i64),
        radius: i64,
        can_aa: bool,
        can_surface: bool,
        alliances: Option<&[[u8; MAX_ARMIES]; MAX_ARMIES]>,
    ) -> Option<UnitId> {
        let lim = (radius as i128) * (radius as i128);
        let mut best_mobile: Option<(i128, UnitId)> = None;
        let mut best_struct: Option<(i128, UnitId)> = None;
        let mut best_wall: Option<(i128, UnitId)> = None;
        let mut consider = |idx: u32| {
            let u = &snap[idx as usize];
            if !is_enemy_with_matrix(alliances, army, team, u.army, u.team) || u.hidden_from(army) {
                return;
            }
            let is_air = u.domain == NavDomain::Air;
            if (is_air && !can_aa) || (!is_air && !can_surface) {
                return;
            }
            let d = dist_sq(p, (u.x, u.y));
            if d > lim {
                return;
            }
            let slot = if u.is_wall {
                &mut best_wall
            } else if u.is_struct {
                &mut best_struct
            } else {
                &mut best_mobile
            };
            // Rules 54: intel last (and only for a candidate that would win): pure filters.
            if slot.is_none_or(|(bd, bid)| d < bd || (d == bd && u.id < bid))
                && intel.has(idx as usize, army, snap, spatial)
            {
                *slot = Some((d, u.id));
            }
        };
        if alliances.is_some() {
            spatial.for_each_in_radius(p.0, p.1, radius + 6 * SCALE, consider);
        } else {
            spatial.for_each_enemy_in_radius(p.0, p.1, radius + 6 * SCALE, team, &mut consider);
        }
        best_mobile.or(best_struct).or(best_wall).map(|(_, id)| id)
    }

    /// Attack-move/patrol acquisition for every eligible mover, solved up front on the pool.
    /// Pass 1 of [`Self::step_movement`] only pops orders (positions and the spatial snapshot
    /// are unchanged), so these answers equal the lazily computed ones.
    fn prefetch_attack_move_targets(&self) -> BTreeMap<UnitId, Option<UnitId>> {
        /// (unit, team, army, position, acquire radius, can_aa, can_surface)
        type AcquireReq = (UnitId, u8, ArmyId, (i64, i64), i64, bool, bool);
        let _p = crate::profiler::scope("move.acquire");
        let reqs: Vec<AcquireReq> = self
            .units
            .values()
            .filter(|u| u.alive && u.speed > 0 && u.carried_by.is_none() && u.max_range > 0)
            .filter(|u| {
                u.orders.iter().take(4).any(|o| matches!(o, UnitOrder::AttackMove { .. } | UnitOrder::Patrol { .. }))
            })
            .map(|u| {
                let team = self.armies.get(u.army as usize).map(|a| a.team).unwrap_or(u.army);
                (u.id, team, u.army, (u.pos.x, u.pos.y), u.max_range + ACQUIRE_BONUS, u.can_fire_aa, u.can_fire_surface)
            })
            .collect();
        let alliances = self.alliances;
        let solve = move |sp: &SpatialGrid, sn: &[UnitSpatialSnap], io: &intel_gate::IntelOracle, r: &AcquireReq| {
            Self::nearest_enemy_in(sp, sn, io, r.1, r.2, r.3, r.4, r.5, r.6, alliances.as_ref())
        };
        let results: Vec<Option<UnitId>> = match self.pool.as_ref() {
            Some(pool) if pool.threads() > 1 && reqs.len() >= 128 => {
                let sp = Arc::clone(&self.spatial);
                let sn = Arc::clone(&self.spatial_snap);
                let io = Arc::clone(&self.intel_oracle);
                let items = Arc::new(reqs.clone());
                pool.par_map_ordered_arc(items, Arc::new(move |_: usize, r: &AcquireReq| solve(&sp, &sn, &io, r)))
            }
            _ => reqs.iter().map(|r| solve(&self.spatial, &self.spatial_snap, &self.intel_oracle, r)).collect(),
        };
        reqs.iter().map(|r| r.0).zip(results).collect()
    }

    fn nearest_enemy(&self, army: ArmyId, p: (i64, i64), radius: i64) -> Option<UnitId> {
        self.nearest_enemy_filtered(army, p, radius, true, true)
    }

    /// Phase 101b: the terrain soaks every direct shot `u` would fire at `target` (the same
    /// muzzle → centre line the weapon fires along). Lobbed (splash) weapons, aircraft and air
    /// targets are never blocked. An attack-moving unit keeps closing in instead of standing
    /// in range forever firing into a cliff (amphibious units on the sea floor below an island
    /// base held whole formations still for the rest of the game).
    fn shot_blocked(&self, u: &Unit, target: UnitId) -> bool {
        let Some(t) = self.unit(target) else { return false };
        if u.domain == NavDomain::Air
            || t.domain == NavDomain::Air
            || u.weapons.iter().any(|w| w.anti_surface && w.splash_radius > 0)
        {
            return false;
        }
        let muzzle = (
            u.pos.x,
            u.pos.y,
            self.terrain.height_at(u.pos.x, u.pos.y) + u.altitude + (u.height * 3 / 4).max(SCALE / 2),
        );
        let centre = (t.pos.x, t.pos.y, self.terrain.height_at(t.pos.x, t.pos.y) + t.altitude + t.height / 2);
        self.terrain.segment_hit(muzzle, centre, LOF_CLEARANCE, SCALE, t.radius + SCALE).is_some()
    }

    fn in_weapon_range(&self, u: &Unit, target: UnitId) -> bool {
        self.unit(target).is_some_and(|t| {
            if !t.targetable_by(u.army) {
                return false;
            }
            let reach = (u.max_range + t.radius) as i128;
            dist_sq((u.pos.x, u.pos.y), (t.pos.x, t.pos.y)) <= reach * reach
        })
    }

    /// Determines a unit's desired movement intent if it needs to move this tick.
    fn pop_completed_and_goal(
        &mut self,
        id: UnitId,
        pre_acquired: Option<&BTreeMap<UnitId, Option<UnitId>>>,
    ) -> Option<MoveIntent> {
        for _ in 0..4 {
            if self.salvage_active {
                self.salvage_auto_fold(id);
            }
            let u = self.units.get(&id)?;
            // Phase 193: an unpacked `WeaponUnpackLocksMotion` weapon holds the unit still.
            let unpacked_lock = u.weapons.iter().any(|w| w.fire.unpack_locks_motion && w.unpacked > 0);
            if !u.alive
                || u.speed <= 0
                || u.carried_by.is_some()
                || u.stunned > 0
                || self.deploy_blocks_move(u)
                || unpacked_lock
            {
                return None;
            }
            let head = u.orders.front().cloned()?;
            let army = u.army;
            // Phase 126: unpowered drones outside a control field stop within 1 tick — only an
            // explicit Move order whose destination is inside an own field is permitted (at 50 %).
            if u.lay.field.unpowered {
                return match head {
                    UnitOrder::Move { x, y } if self.in_own_field(army, (x, y)) => {
                        if Self::reached_waypoint(u, (x, y)) {
                            self.units.get_mut(&id).unwrap().orders.pop_front();
                            None
                        } else if u.domain == NavDomain::Air {
                            Some(MoveIntent::Land { goal: (x, y) })
                        } else {
                            Some(MoveIntent::Waypoint { goal: (x, y) })
                        }
                    }
                    _ => None,
                };
            }
            let pos = (u.pos.x, u.pos.y);
            let can_aa = u.can_fire_aa;
            let can_surf = u.can_fire_surface;
            let domain = u.domain;
            let winged = u.motion.winged;
            let circling = u.motion.circling_air;
            match head {
                UnitOrder::Move { x, y } => {
                    if Self::reached_waypoint(u, (x, y)) {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    }
                    return Some(MoveIntent::Waypoint { goal: (x, y) });
                }
                UnitOrder::AttackMove { x, y } | UnitOrder::Patrol { x, y } => {
                    let acquire = u.max_range + ACQUIRE_BONUS;
                    let holding = u.fire_state != FireState::FireAtWill;
                    let found = match pre_acquired.and_then(|m| m.get(&id)) {
                        _ if holding => None,
                        Some(&hit) => hit,
                        None if u.max_range > 0 => self.nearest_enemy_filtered(army, pos, acquire, can_aa, can_surf),
                        None => None,
                    };
                    if u.max_range > 0
                        && let Some(e) = found
                    {
                        if self.in_weapon_range(&self.units[&id], e)
                            && domain != NavDomain::Air
                            && !self.shot_blocked(&self.units[&id], e)
                        {
                            return None;
                        }
                        let t = self.unit(e).unwrap();
                        // Phase 126: a field-bound drone does not chase out of its own field;
                        // it holds (and fires once the target comes into range).
                        if self.fields().is_some()
                            && !self.in_own_field(army, (t.pos.x, t.pos.y))
                            && self
                                .catalog
                                .get(&self.units[&id].type_id)
                                .is_some_and(|ut| ut.ext.layer.field.needs_field)
                        {
                            return None;
                        }
                        return Some(MoveIntent::Engage {
                            goal: (t.pos.x, t.pos.y),
                            target_vel: t.vel,
                            target_air: t.domain == NavDomain::Air,
                        });
                    }
                    if Self::reached_waypoint(&self.units[&id], (x, y)) {
                        if matches!(head, UnitOrder::Patrol { .. }) {
                            // Reverse patrol toward second queued patrol or start position
                            let u_mut = self.units.get_mut(&id).unwrap();
                            if u_mut.orders.len() > 1 {
                                let front = u_mut.orders.pop_front().unwrap();
                                u_mut.orders.push_back(front);
                                continue;
                            }
                            let home = self.armies[army as usize].start;
                            u_mut.orders.push_back(UnitOrder::Patrol { x: home.0, y: home.1 });
                            let front = u_mut.orders.pop_front().unwrap();
                            u_mut.orders.push_back(front);
                            continue;
                        }
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    }
                    return Some(MoveIntent::Waypoint { goal: (x, y) });
                }
                UnitOrder::Attack(t) | UnitOrder::Overcharge(t) => {
                    let Some((tp, tvel, tair, trad)) = self
                        .unit(t)
                        .filter(|x| x.targetable_by(army))
                        .map(|t| ((t.pos.x, t.pos.y), t.vel, t.domain == NavDomain::Air, t.radius))
                    else {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    };
                    let in_r = if matches!(head, UnitOrder::Overcharge(_)) {
                        let reach = (overcharge_range(&self.units[&id]) + trad) as i128;
                        dist_sq(pos, tp) <= reach * reach
                    } else {
                        self.in_weapon_range(&self.units[&id], t)
                    };
                    if in_r && domain != NavDomain::Air {
                        return None;
                    }
                    return Some(MoveIntent::Engage { goal: tp, target_vel: tvel, target_air: tair });
                }
                UnitOrder::Build { unit_type, x, y } => {
                    let target_r = self.catalog.get(&unit_type).map(|t| t.radius).unwrap_or(0);
                    let range = self.catalog.get(&u.type_id).map(|t| t.build_range).unwrap_or(0);
                    let reach = (range + target_r + u.radius) as i128;
                    if dist_sq(pos, (x, y)) <= reach * reach {
                        // Phase 190 (rules 35): a builder standing on the site steps off its
                        // footprint before it starts the structure.
                        if u.build.is_none()
                            && let Some(off) = self.site_walk_off(id, &unit_type, (x, y))
                        {
                            return Some(MoveIntent::Waypoint { goal: off });
                        }
                        return None;
                    }
                    return Some(if domain == NavDomain::Air {
                        MoveIntent::Land { goal: (x, y) }
                    } else {
                        MoveIntent::Waypoint { goal: (x, y) }
                    });
                }
                UnitOrder::Reclaim { x, y } => {
                    let range = self.catalog.get(&u.type_id).map(|t| t.build_range).unwrap_or(0);
                    let reach = range + 4 * SCALE;
                    let target = self.reclaim_target((x, y)).map(|(_, _, p)| p).unwrap_or((x, y));
                    if dist_sq(pos, target) <= (reach as i128) * (reach as i128) {
                        return None;
                    }
                    return Some(if domain == NavDomain::Air {
                        MoveIntent::Land { goal: target }
                    } else {
                        MoveIntent::Waypoint { goal: target }
                    });
                }
                UnitOrder::Repair(tid) | UnitOrder::Assist(tid) | UnitOrder::Capture(tid) => {
                    let Some(t) = self.unit(tid) else {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    };
                    let range = self.catalog.get(&u.type_id).map(|ut| ut.build_range).unwrap_or(0);
                    let reach = (range + t.radius + u.radius) as i128;
                    let tp = (t.pos.x, t.pos.y);
                    if dist_sq(pos, tp) <= reach * reach {
                        return None;
                    }
                    return Some(if domain == NavDomain::Air {
                        MoveIntent::Land { goal: tp }
                    } else {
                        MoveIntent::Waypoint { goal: tp }
                    });
                }
                UnitOrder::Upgrade(_)
                | UnitOrder::LaunchMissile { .. }
                | UnitOrder::Enhance(_)
                | UnitOrder::Teleport { .. } => return None,
                UnitOrder::SwapHardpoint { .. } => {
                    let Some((_, sp, sreach)) = self.nearest_service_point(army, pos) else {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    };
                    let reach = (sreach + u.radius) as i128;
                    if dist_sq(pos, sp) <= reach * reach {
                        return None;
                    }
                    return Some(if domain == NavDomain::Air {
                        MoveIntent::Land { goal: sp }
                    } else {
                        MoveIntent::Waypoint { goal: sp }
                    });
                }
                UnitOrder::DeliverHold { target } => {
                    let cap = self.unit_hold_cap(u);
                    if u.salv.hold <= 0 || (cap > 0 && u.salv.hold * 2 < cap) {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    }
                    let drop = self
                        .unit(target)
                        .filter(|t| t.alive && t.army == army && t.carried_by.is_none())
                        .map(|t| (t.id, (t.pos.x, t.pos.y)))
                        .or_else(|| self.nearest_drop_off(army, pos, true));
                    let Some((_, dp)) = drop else {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    };
                    let deliv_r = self.salvage_rule(army).map(|r| r.delivery_radius).unwrap_or(15 * SCALE);
                    let reach = (deliv_r - 2 * SCALE).max(2 * SCALE) as i128;
                    if dist_sq(pos, dp) <= reach * reach {
                        return None;
                    }
                    return Some(MoveIntent::Waypoint { goal: dp });
                }
                UnitOrder::Board(tid) => {
                    if !self.can_board(id, tid) {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    }
                    let t = &self.units[&tid];
                    let reach = (t.radius + u.radius + TRANSPORT_PICKUP_REACH) as i128;
                    let tp = (t.pos.x, t.pos.y);
                    if dist_sq(pos, tp) <= reach * reach {
                        return None;
                    }
                    return Some(MoveIntent::Waypoint { goal: tp });
                }
                UnitOrder::Unload { x, y } => {
                    if pos == (x, y) {
                        return None;
                    }
                    return Some(MoveIntent::Land { goal: (x, y) });
                }
                UnitOrder::Ferry { from, to } => {
                    let goal = if u.cargo.is_empty() { from } else { to };
                    if pos == goal {
                        return None;
                    }
                    return Some(MoveIntent::Land { goal });
                }
                UnitOrder::AttackGround { x, y } => {
                    let reach = (u.max_range - SCALE).max(SCALE) as i128;
                    if dist_sq(pos, (x, y)) <= reach * reach && !winged && !circling {
                        return None;
                    }
                    return Some(MoveIntent::Engage { goal: (x, y), target_vel: (0, 0), target_air: false });
                }
                UnitOrder::Guard(gid) => {
                    let Some(g) = self.unit(gid).filter(|g| g.alive && self.are_allies(army, g.army)) else {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    };
                    let gp = (g.pos.x, g.pos.y);
                    // Engage threats near the guarded unit (unless holding fire), else follow.
                    if u.max_range > 0 && u.fire_state == FireState::FireAtWill {
                        let threat =
                            self.nearest_enemy_filtered(army, gp, u.max_range + ACQUIRE_BONUS, can_aa, can_surf);
                        if let Some(e) = threat {
                            if self.in_weapon_range(&self.units[&id], e) && domain != NavDomain::Air {
                                return None;
                            }
                            let t = self.unit(e).unwrap();
                            return Some(MoveIntent::Engage {
                                goal: (t.pos.x, t.pos.y),
                                target_vel: t.vel,
                                target_air: t.domain == NavDomain::Air,
                            });
                        }
                    }
                    let near = if winged {
                        (g.radius + u.radius + 18 * SCALE) as i128
                    } else {
                        (g.radius + u.radius + 5 * SCALE) as i128
                    };
                    if dist_sq(pos, gp) <= near * near {
                        return None;
                    }
                    return Some(MoveIntent::Waypoint { goal: gp });
                }
                UnitOrder::Dock(sid) => {
                    if !self.is_staging_of(sid, army) {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    }
                    let s = &self.units[&sid];
                    let sp = (s.pos.x, s.pos.y);
                    let reach = (s.radius + 3 * SCALE) as i128;
                    let slots =
                        self.catalog.get(&s.type_id).and_then(|t| t.ext.staging).map_or(0, |st| st.slots as usize);
                    if pos == sp || (dist_sq(pos, sp) <= reach * reach && self.docked_at(sid).len() < slots) {
                        return None;
                    }
                    return Some(MoveIntent::Land { goal: sp });
                }
                UnitOrder::GateTransit { from_gate, to_gate } => {
                    let ok = from_gate != to_gate
                        && self.unit(from_gate).is_some_and(|g| {
                            g.army == army && self.catalog.get(&g.type_id).is_some_and(|t| t.ext.layer.field.phase_gate)
                        })
                        && self.unit(to_gate).is_some_and(|g| {
                            g.army == army && self.catalog.get(&g.type_id).is_some_and(|t| t.ext.layer.field.phase_gate)
                        });
                    if !ok {
                        self.units.get_mut(&id).unwrap().orders.pop_front();
                        continue;
                    }
                    let g = &self.units[&from_gate];
                    let gp = (g.pos.x, g.pos.y);
                    let reach = (g.radius + u.radius + 4 * SCALE) as i128;
                    if dist_sq(pos, gp) <= reach * reach {
                        return None;
                    }
                    return Some(if domain == NavDomain::Air {
                        MoveIntent::Land { goal: gp }
                    } else {
                        MoveIntent::Waypoint { goal: gp }
                    });
                }
            }
        }
        None
    }

    /// Phase 30/32: whether `sid` is a live air staging platform (structure, or a mobile
    /// one such as the Fatboy, Atlantis or CZAR) owned by `army`.
    fn is_staging_of(&self, sid: UnitId, army: ArmyId) -> bool {
        self.unit(sid).is_some_and(|s| {
            s.alive
                && s.army == army
                && s.carried_by.is_none()
                && self.catalog.get(&s.type_id).is_some_and(|t| t.ext.staging.is_some())
        })
    }

    /// Phase 32: unit `u` can queue unit production (factory structures and mobile factories).
    pub fn is_producer(&self, u: &Unit) -> bool {
        u.role.is_factory() || self.catalog.get(&u.type_id).is_some_and(|t| t.ext.mobile_factory)
    }

    /// Phase 32: unit `u` can place structures (engineers, commanders, mobile builders).
    pub fn is_constructor(&self, u: &Unit) -> bool {
        u.role.is_builder() || self.catalog.get(&u.type_id).is_some_and(|t| t.ext.mobile_builder)
    }

    /// Phase 30: docking slots of staging platform `sid` taken by docked aircraft.
    fn docked_at(&self, sid: UnitId) -> Vec<UnitId> {
        self.units
            .values()
            .filter(|u| {
                u.alive
                    && u.carried_by == Some(sid)
                    && matches!(u.orders.front(), Some(UnitOrder::Dock(s)) if *s == sid)
            })
            .map(|u| u.id)
            .collect()
    }

    /// Phase 30 air fuel & staging (ascending unit id throughout):
    /// 1. aircraft whose staging platform died are released;
    /// 2. airborne aircraft burn one tick of fuel and fly at half speed when empty;
    /// 3. every second, low-fuel aircraft with auto-refuel queue a `Dock` at the nearest own
    ///    platform with a free slot within its scan radius;
    /// 4. aircraft that reached their platform dock (if a slot is free);
    /// 5. docked aircraft refuel (`FuelRechargeRate × RefuelingMultiplier`) and are repaired
    ///    (`RepairRate`, paid per second in energy/mass), then undock and resume orders.
    fn step_staging(&mut self) {
        if !self.units.values().any(|u| u.domain == NavDomain::Air) {
            return;
        }
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        // 1. Release aircraft from dead platforms.
        for &id in &ids {
            let Some(sid) = self.units[&id].carried_by else { continue };
            let staged = matches!(self.units[&id].orders.front(), Some(UnitOrder::Dock(s)) if *s == sid);
            if staged && !self.units.get(&sid).is_some_and(|s| s.alive) {
                let u = self.units.get_mut(&id).unwrap();
                u.carried_by = None;
                u.orders.pop_front();
            }
        }
        // 2. Fuel burn.
        for &id in &ids {
            if self.units[&id].domain != NavDomain::Air {
                continue;
            }
            let (fuel_ticks, base_speed) = match self.units.get(&id).and_then(|u| self.catalog.get(&u.type_id)) {
                Some(t) => (t.ext.fuel_ticks, t.speed_per_tick),
                None => continue,
            };
            let u = self.units.get_mut(&id).unwrap();
            if fuel_ticks == 0
                || !u.alive
                || u.carried_by.is_some()
                || u.domain != NavDomain::Air
                || u.drone_of.is_some()
            {
                continue;
            }
            u.fuel = u.fuel.saturating_sub(1);
            u.speed = if u.fuel == 0 { base_speed / 2 } else { base_speed };
            u.cur_speed = u.cur_speed.min(u.speed);
        }
        // 3. Auto-refuel.
        if self.tick.is_multiple_of(TICK_HZ) {
            let platforms: Vec<(UnitId, ArmyId, (i64, i64), StagingSpec)> = self
                .units
                .values()
                .filter(|s| s.alive && s.carried_by.is_none())
                .filter_map(|s| {
                    self.catalog
                        .get(&s.type_id)
                        .and_then(|t| t.ext.staging)
                        .map(|sp| (s.id, s.army, (s.pos.x, s.pos.y), sp))
                })
                .collect();
            if !platforms.is_empty() {
                let mut load: BTreeMap<UnitId, u32> = BTreeMap::new();
                for u in self.units.values().filter(|u| u.alive) {
                    if let Some(UnitOrder::Dock(s)) = u.orders.front() {
                        *load.entry(*s).or_insert(0) += 1;
                    }
                }
                for &id in &ids {
                    let Some(u) = self.units.get(&id).filter(|u| u.domain == NavDomain::Air) else { continue };
                    let fuel_ticks = self.catalog.get(&u.type_id).map_or(0, |t| t.ext.fuel_ticks);
                    // SEB-8: FA `CANNOTUSEAIRSTAGING` aircraft never auto-dock.
                    let banned = self.catalog.get(&u.type_id).is_some_and(|t| t.ext.no_air_staging);
                    if !u.alive
                        || !u.auto_refuel
                        || fuel_ticks == 0
                        || u.carried_by.is_some()
                        || banned
                        || matches!(u.orders.front(), Some(UnitOrder::Dock(_)))
                        || u.fuel as u64 * 5 > fuel_ticks as u64
                    {
                        continue;
                    }
                    let p = (u.pos.x, u.pos.y);
                    let best = platforms
                        .iter()
                        .filter(|(sid, a, sp_pos, sp)| {
                            *a == u.army
                                && load.get(sid).copied().unwrap_or(0) < sp.slots as u32
                                && dist_sq(p, *sp_pos) <= (sp.scan_radius as i128) * (sp.scan_radius as i128)
                        })
                        .min_by_key(|(sid, _, sp_pos, _)| (dist_sq(p, *sp_pos), *sid))
                        .map(|(sid, ..)| *sid);
                    if let Some(sid) = best {
                        *load.entry(sid).or_insert(0) += 1;
                        let u = self.units.get_mut(&id).unwrap();
                        u.orders.push_front(UnitOrder::Dock(sid));
                        u.path.clear();
                        u.path_goal = None;
                    }
                }
            }
        }
        // 4. Docking on arrival; 5. servicing.
        for &id in &ids {
            let Some(u) = self.units.get(&id) else { continue };
            let Some(&UnitOrder::Dock(sid)) = u.orders.front() else { continue };
            if !u.alive {
                continue;
            }
            let Some((spos, sradius, spec)) = self.units.get(&sid).and_then(|s| {
                self.catalog.get(&s.type_id).and_then(|t| t.ext.staging).map(|sp| ((s.pos.x, s.pos.y), s.radius, sp))
            }) else {
                continue;
            };
            let (army, docked) = (u.army, u.carried_by == Some(sid));
            if !docked {
                let reach = (sradius + 3 * SCALE) as i128;
                if dist_sq((u.pos.x, u.pos.y), spos) > reach * reach || self.docked_at(sid).len() >= spec.slots as usize
                {
                    continue;
                }
                let u = self.units.get_mut(&id).unwrap();
                u.carried_by = Some(sid);
                u.pos = Vec2 { x: spos.0, y: spos.1 };
                u.path.clear();
                u.path_goal = None;
                u.moving = false;
                u.cur_speed = 0;
                u.bank_mrad = 0;
                u.air_breakoff_ticks = 0;
                continue;
            }
            self.units.get_mut(&id).unwrap().pos = Vec2 { x: spos.0, y: spos.1 };
            let (fuel_ticks, recharge, base_speed) = self
                .catalog
                .get(&self.units[&id].type_id)
                .map_or((0, 0, 0), |t| (t.ext.fuel_ticks, t.ext.fuel_recharge_milli, t.speed_per_tick));
            // `FuelRechargeRate` fuel-seconds per second = fuel ticks per tick.
            let refuel = ((recharge * spec.refuel_multiplier) / 1000).clamp(1, u32::MAX as i64 / 4) as u32;
            let (hp, max_hp) = (self.units[&id].hp, self.units[&id].max_hp);
            let mut heal = 0;
            if hp < max_hp {
                let e = spec.repair_energy / TICK_HZ as i64;
                let m = spec.repair_mass / TICK_HZ as i64;
                // SEB-54 (Phase 97 leftover): staging repair pays at the army's
                // efficiency and heals in proportion (uniform with every other
                // consumer; FA defines no all-or-nothing repair gate).
                let full = (max_hp * spec.repair_permille / 1000 / TICK_HZ as i64).max(1);
                let f = if e <= 0 && m <= 0 { EFF_FULL } else { self.armies[army as usize].draw(m, e) };
                if f > 0 {
                    heal = ((full as i128 * f as i128 / EFF_FULL as i128).max(1)) as i64;
                }
            }
            let u = self.units.get_mut(&id).unwrap();
            u.fuel = u.fuel.saturating_add(refuel).min(fuel_ticks);
            // SEB-9: servicing never resurrects a 0-hp aircraft.
            if u.hp > 0 {
                u.hp = (u.hp + heal).min(u.max_hp);
            }
            u.speed = base_speed;
            // SEB-8: a serviced aircraft with follow-on orders undocks and resumes
            // them (the auto-refuel loop); with the Dock order last it stays
            // docked — parked on deck, stored in a carrier hangar — until ordered
            // (which launches it).
            if u.fuel >= fuel_ticks && u.hp >= u.max_hp && u.orders.len() > 1 {
                u.carried_by = None;
                u.orders.pop_front();
                u.pos = Vec2 { x: spos.0, y: (spos.1 + sradius + 2 * SCALE).min(self.size.1) };
            }
        }
    }

    /// Phase 98: advances every formation one tick and returns the formation followers'
    /// per-tick targets `(id → (target, speed cap))` (see [`crate::formation`]). Members that
    /// left (new order, order finished, died, boarded) are dropped; empty formations dissolve.
    fn step_formations(&mut self, intents: &[(UnitId, NavDomain, MoveIntent)]) -> BTreeMap<UnitId, ((i64, i64), i64)> {
        let _p = crate::profiler::scope("move.formations");
        let mut out = BTreeMap::new();
        if self.formations.is_empty() {
            return out;
        }
        let intent_of = |id: UnitId| -> Option<MoveIntent> {
            intents.binary_search_by_key(&id, |g| g.0).ok().map(|i| intents[i].2)
        };
        let fids: Vec<u32> = self.formations.keys().copied().collect();
        for fid in fids {
            let mut f = self.formations.remove(&fid).unwrap();
            let mut dropped = Vec::new();
            f.members.retain(|m| {
                let ok = self.units.get(&m.id).is_some_and(|u| {
                    u.alive
                        && u.formation == fid
                        && u.carried_by.is_none()
                        && matches!(u.orders.front(),
                            Some(UnitOrder::Move { x, y } | UnitOrder::AttackMove { x, y }) if (*x, *y) == m.slot)
                });
                if !ok {
                    dropped.push(m.id);
                }
                ok
            });
            for id in dropped {
                if let Some(u) = self.units.get_mut(&id)
                    && u.formation == fid
                {
                    u.formation = 0;
                }
            }
            if f.members.is_empty() {
                self.group_fields.retain(|(gid, _), _| *gid != fid);
                continue;
            }
            let mut engaged = 0usize;
            let mut following = Vec::with_capacity(f.members.len());
            for (i, m) in f.members.iter().enumerate() {
                match intent_of(m.id) {
                    Some(MoveIntent::Waypoint { goal }) if goal == m.slot => following.push(i),
                    _ => engaged += 1,
                }
            }
            if f.path_dirty {
                let hier = self.hierarchy(f.layer);
                let grid = self.layer_grid(f.layer);
                let res = hpath::find_path(
                    grid,
                    &hier,
                    &PathRequest { id: fid as u64, start: f.anchor, goal: f.anchor_goal },
                );
                self.paths_solved += 1;
                f.path = if res.found { res.waypoints.into_iter().collect() } else { VecDeque::new() };
                f.path_dirty = false;
                f.done = false;
            }
            let grid = Arc::clone(self.layer_grid(f.layer));
            let (max_x, max_y) = self.size;
            // Phase 152 (rules 34): the anchor walks at the pace the members' lags set on the
            // previous tick (see below).
            let mut step = f.speed;
            if !f.done && engaged * 3 < f.members.len() {
                step = f.pace.clamp(1, f.speed);
                f.advance_anchor(step);
            }
            // Phase 152 (rules 34): the anchor paces for members behind their slot (farust
            // design, see `formation` module docs): each lagging member in the open, within
            // reach of the block, may close at `catch_up` above the slot's speed, so the next
            // tick's anchor step is at most `speed - catch_up` for it (never below half the
            // formation speed). In a choke (a squeezed lateral offset) and on a short move (a
            // gather, a nudge: members finish to their exact slots once the anchor has arrived
            // anyway) the block keeps its full speed.
            let reach = (f.extent + 4 * f.spacing).min(FORMATION_PACE_REACH_SPACINGS * f.spacing);
            let mut full_speed = !f.route_left_at_least(FORMATION_PACE_ROUTE_SPACINGS * f.spacing);
            let mut pace = f.speed;
            let floor = (f.speed / 2).max(1);
            // Once the anchor has arrived, members finish to their slots on their own
            // (hierarchical A*, snapped if the slot was built over meanwhile).
            let following = if f.done { Vec::new() } else { following };
            for i in following {
                let m = &f.members[i];
                let u = &self.units[&m.id];
                let pos = (u.pos.x, u.pos.y);
                let sf = f.member_slot(m, pos, &grid);
                let t = (sf.target.0.clamp(0, max_x), sf.target.1.clamp(0, max_y));
                let d = isqrt(dist_sq(pos, t));
                let catch_up = Self::formation_catch_up(d, u.motion.brake_per_tick);
                full_speed |= sf.squeezed;
                // The slot has just moved on by `step`: a member that keeps pace is `step`
                // behind it now, so only the lag beyond that counts. (The line of sight is
                // checked last: only for a member that would lower the pace.)
                let behind = (d - step).max(0);
                let close = Self::formation_catch_up(behind, u.motion.brake_per_tick);
                if !full_speed
                    && sf.lag > step
                    && behind <= reach
                    && u.speed - close < pace
                    && pace > floor
                    && formation::line_clear(&grid, pos, t)
                {
                    pace = u.speed - close;
                }
                let cap = u.speed.min(step + catch_up);
                if sf.lag >= 0 {
                    out.insert(m.id, (t, cap));
                    continue;
                }
                // Ahead of the slot: keep driving along the route, slower than the slot by the
                // share of a spacing it is ahead (no turn back onto a slot behind it); a full
                // spacing or more ahead, or with no clear line forward, it waits.
                let ahead = -sf.lag;
                let slow = step * (f.spacing - ahead).max(0) / f.spacing.max(1);
                let on = formation::add_scaled(t, sf.dir, ahead + f.spacing);
                let on = (on.0.clamp(0, max_x), on.1.clamp(0, max_y));
                if slow > 0 && formation::line_clear(&grid, pos, on) {
                    out.insert(m.id, (on, slow));
                } else {
                    out.insert(m.id, (pos, cap));
                }
            }
            f.pace = if full_speed { f.speed } else { pace.clamp(floor, f.speed) };
            self.formations.insert(fid, f);
        }
        out
    }

    /// Phase 98: next waypoint for a formation member that has no straight line to its slot
    /// target: the group's hierarchical flow field towards the formation's goal — integrated
    /// only over the coarse corridor of regions between the members and the goal — shared by
    /// every member on that layer and cached for the formation's lifetime.
    fn formation_detour(&mut self, fid: u32, layer: NavLayer, pos: (i64, i64)) -> Option<(i64, i64)> {
        let key = (fid, layer);
        if !self.group_fields.contains_key(&key) {
            let f = self.formations.get(&fid)?;
            let goal = f.anchor_goal;
            let members: Vec<(i64, i64)> = f
                .members
                .iter()
                .filter_map(|m| self.units.get(&m.id))
                .filter(|u| Self::unit_layer(u) == Some(layer))
                .map(|u| (u.pos.x, u.pos.y))
                .collect();
            let hier = self.hierarchy(layer);
            let grid = Arc::clone(self.layer_grid(layer));
            let gcell = hier.nearest_open(grid.world_to_cell(goal.0, goal.1), 2 * hpath::CLUSTER)?;
            let region = hier.region_at(gcell)?;
            let coarse = hpath::RegionField::compute(&hier, region);
            let bound = members
                .iter()
                .filter_map(|p| hier.region_at(grid.world_to_cell(p.0, p.1)))
                .map(|r| coarse.cost[r as usize])
                .filter(|&c| c != u32::MAX)
                .max()
                .unwrap_or(0)
                .saturating_add(20 * hpath::CLUSTER);
            let mask = coarse.corridor_mask(&hier, bound);
            let field = flowfield::FlowField::compute_masked(&grid, gcell, Some(&mask));
            self.group_fields.insert(key, Arc::new(field));
        }
        let ff = &self.group_fields[&key];
        let (cx, cz) = ff.world_to_cell(pos.0, pos.1);
        if ff.cost[(cz * ff.width + cx) as usize] == u32::MAX {
            return None;
        }
        Some(ff.next_waypoint(pos, ff.cell_to_world(ff.goal_cell.0, ff.goal_cell.1)))
    }

    /// Issue #40: how each ground follower of `goals` (in that order) reaches its slot.
    fn follower_legs(
        &self,
        goals: &[(UnitId, NavDomain, MoveIntent)],
        follow: &BTreeMap<UnitId, ((i64, i64), i64)>,
    ) -> Vec<FollowerLeg> {
        type Leg = (NavLayer, (i64, i64), (i64, i64));
        let lines: Vec<Leg> = goals
            .iter()
            .filter(|g| g.1 != NavDomain::Air)
            .filter_map(|&(id, ..)| {
                let &(target, _) = follow.get(&id)?;
                let u = &self.units[&id];
                Some((Self::unit_layer(u)?, (u.pos.x, u.pos.y), target))
            })
            .collect();
        let check = |g: &PathGrid, pos: (i64, i64), target: (i64, i64)| {
            let cell = g.world_to_cell(pos.0, pos.1);
            if g.is_blocked(cell.0, cell.1) {
                FollowerLeg::OffGrid
            } else if formation::line_clear(g, pos, target) {
                FollowerLeg::Straight
            } else {
                FollowerLeg::Blocked
            }
        };
        match &self.pool {
            Some(pool) if lines.len() >= PAR_MIN && pool.threads() > 1 => {
                let grids = NavLayer::ALL.map(|l| Arc::clone(self.layer_grid(l)));
                pool.par_map_ordered_arc(
                    Arc::new(lines),
                    Arc::new(move |_: usize, &(l, a, b): &Leg| check(&grids[l.index()], a, b)),
                )
            }
            _ => lines.iter().map(|&(l, a, b)| check(self.layer_grid(l), a, b)).collect(),
        }
    }

    fn step_movement(&mut self) {
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for u in self.units.values_mut() {
            u.moving = false;
        }

        // Pass 1: movement intents (ascending id).
        let mut active_goals: Vec<(UnitId, NavDomain, MoveIntent)> = Vec::with_capacity(ids.len());
        let pre_acquired = self.prefetch_attack_move_targets();
        let _pg = crate::profiler::scope("move.goals");
        for &id in &ids {
            let Some(mut intent) = self.pop_completed_and_goal(id, Some(&pre_acquired)) else {
                continue;
            };
            let domain = self.units[&id].domain;
            // Phase 28: a goal inside a wall (e.g. attacking a wall section) is reached from
            // the nearest open cell instead of walking straight through the wall line. Phase 190:
            // only wall lines; other structures' cells are reached by the snapped path plus
            // [`Skirmish::final_approach`].
            if domain != NavDomain::Air {
                let g = intent.goal();
                if self.is_true_wall_cell(g) {
                    intent.set_goal(self.walkable_near(id, g));
                }
            }
            active_goals.push((id, domain, intent));
        }
        drop(_pg);

        // Phase 98: formations move their anchors and hand out this tick's member targets.
        let follow = self.step_formations(&active_goals);

        // Pass 2: routing. Formation followers: straight to the moving slot when the grid
        // line is clear, else the group's corridor flow field. Others: flow field for large
        // groups (>= 6 units sharing a goal cell), hierarchical A* (batched per layer on the
        // worker pool) for the rest, direct flight for aircraft.
        let _pf = crate::profiler::scope("move.route");
        let mut group_counts: BTreeMap<(NavLayer, u32, u32), usize> = BTreeMap::new();
        for &(id, domain, intent) in &active_goals {
            if domain == NavDomain::Air || follow.contains_key(&id) {
                continue;
            }
            let Some(layer) = Self::unit_layer(&self.units[&id]) else { continue };
            let g = intent.goal();
            let gcell = self.layer_grid(layer).world_to_cell(g.0, g.1);
            *group_counts.entry((layer, gcell.0, gcell.1)).or_insert(0) += 1;
        }
        let mut astar_by_layer: [Vec<AstarJob>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        let cur_tick = self.tick;

        // Flow fields depend only on (layer grid, goal cell): compute this tick's missing
        // ones up front (in parallel when a pool is attached); the loop below then only hits.
        let wanted: Vec<flowfield::FlowRequest> = group_counts
            .iter()
            .filter(|&(_, &n)| n >= 6)
            .map(|(&(layer, gx, gy), _)| (layer, Arc::clone(self.layer_grid(layer)), (gx, gy)))
            .collect();
        if !wanted.is_empty() {
            self.flow_cache.prefetch(&wanted, cur_tick, self.pool.as_deref());
        }

        // Issue #40: the followers' straight-line checks only read the grids, so they run ahead
        // of the loop (in parallel when a pool is attached).
        let mut legs = self.follower_legs(&active_goals, &follow).into_iter();

        for &(id, domain, intent) in &active_goals {
            if domain == NavDomain::Air {
                continue;
            }
            let u = &self.units[&id];
            let Some(layer) = Self::unit_layer(u) else { continue };
            let pos = (u.pos.x, u.pos.y);
            if let Some(&(target, _)) = follow.get(&id) {
                let fid = u.formation;
                let via = match legs.next().expect("one leg per follower") {
                    FollowerLeg::Straight => None,
                    // Pushed or spawned onto a blocked cell: back to the nearest open one.
                    FollowerLeg::OffGrid => {
                        let hier = self.hierarchy(layer);
                        let g = self.layer_grid(layer);
                        hier.nearest_open(g.world_to_cell(pos.0, pos.1), 4).map(|c| g.cell_to_world(c.0, c.1))
                    }
                    FollowerLeg::Blocked => self.formation_detour(fid, layer, pos),
                };
                let u = self.units.get_mut(&id).unwrap();
                u.path.clear();
                u.path.extend(via);
                u.path.push_back(target);
                u.path_goal = None;
                u.path_snap = None;
                continue;
            }
            let goal = intent.goal();
            let grid = Arc::clone(self.layer_grid(layer));
            let gcell = grid.world_to_cell(goal.0, goal.1);
            let count = group_counts.get(&(layer, gcell.0, gcell.1)).copied().unwrap_or(0);
            if count >= 6 {
                let ff = self.flow_cache.get_or_compute(layer, &grid, goal, cur_tick);
                let (cx, cz) = ff.world_to_cell(pos.0, pos.1);
                // Off the field (blocked cell, other island): fall back to hierarchical A*.
                if ff.cost[(cz * ff.width + cx) as usize] != u32::MAX {
                    let wp = ff.next_waypoint(pos, goal);
                    let u = self.units.get_mut(&id).unwrap();
                    u.path.clear();
                    u.path.push_back(wp);
                    if wp != goal {
                        u.path.push_back(goal);
                    }
                    // Not an A* plan: when the group thins out below the flow-field size the
                    // unit must re-plan instead of keeping this one-step path.
                    u.path_goal = None;
                    u.path_snap = None;
                    continue;
                }
            }
            let u = &self.units[&id];
            let stale = u.path_goal.is_none_or(|g| dist_sq(g, goal) > (4 * SCALE as i128) * (4 * SCALE as i128));
            if stale {
                astar_by_layer[layer.index()].push((id, PathRequest { id: id as u64, start: pos, goal }, goal));
            }
        }

        for (li, batch) in astar_by_layer.into_iter().enumerate() {
            if batch.is_empty() {
                continue;
            }
            let layer = NavLayer::ALL[li];
            let hier = self.hierarchy(layer);
            let dgrid = Arc::clone(self.layer_grid(layer));
            let reqs: Vec<PathRequest> = batch.iter().map(|(_, r, _)| r.clone()).collect();
            let results = if reqs.len() >= 4
                && let Some(ref pool) = self.pool
                && pool.threads() > 1
            {
                let (g, h) = (Arc::clone(&dgrid), Arc::clone(&hier));
                pool.par_map_ordered_arc(
                    Arc::new(reqs),
                    Arc::new(move |_: usize, r: &PathRequest| hpath::find_path(&g, &h, r)),
                )
            } else {
                reqs.iter().map(|req| hpath::find_path(&dgrid, &hier, req)).collect()
            };
            self.paths_solved += results.len() as u64;
            for ((uid, _, goal), res) in batch.into_iter().zip(results) {
                let (path, snap) = if res.found {
                    let last = res.waypoints.last().copied().unwrap_or(goal);
                    (res.waypoints.into_iter().collect(), (last != goal).then_some(last))
                } else {
                    (VecDeque::from([goal]), None)
                };
                if let Some(u) = self.units.get_mut(&uid) {
                    u.path = path;
                    u.path_goal = Some(goal);
                    u.path_snap = snap;
                }
            }
        }

        // Pass 3: Advance every moving unit cleanly along its path in ascending UnitId order;
        // brake non-moving units and keep idle winged aircraft circling instead of hovering.
        drop(_pf);
        let _pa = crate::profiler::scope("move.advance");
        let (max_x, max_y) = self.size;
        let edge_margin = (35 * SCALE).min(max_x / 4).min(max_y / 4);
        let mut active_idx = 0usize;
        for id in ids {
            if active_idx < active_goals.len() && active_goals[active_idx].0 == id {
                let (_, domain, intent) = active_goals[active_idx];
                active_idx += 1;
                if domain == NavDomain::Air {
                    self.advance_air(id, intent);
                    continue;
                }
                let (goal, cap, may_finish) = match follow.get(&id) {
                    // A follower finishes its order only on its exact slot.
                    Some(&(t, cap)) => (t, cap, t == intent.goal()),
                    None => {
                        let u = &self.units[&id];
                        let snapped = u.path_snap.filter(|_| u.path_goal == Some(intent.goal()));
                        (snapped.unwrap_or(intent.goal()), u.speed, true)
                    }
                };
                // Phase 151 (rules 28): a unit stops at the destination of its own move order
                // (braking with `MaxBrake`) unless another move continues within 60°.
                let exit = {
                    let u = &self.units[&id];
                    match (u.orders.front(), u.orders.get(1)) {
                        (Some(UnitOrder::Move { x, y } | UnitOrder::AttackMove { x, y }), next)
                            if may_finish && (*x, *y) == intent.goal() =>
                        {
                            match next {
                                Some(UnitOrder::Move { x, y } | UnitOrder::AttackMove { x, y }) => {
                                    GoalExit::Then((*x, *y))
                                }
                                _ => GoalExit::Stop,
                            }
                        }
                        _ => GoalExit::Through,
                    }
                };
                // Phase 190 (rules 35): a builder a few metres short of build range with a clear
                // straight line closes in directly instead of walking the grid path, which loops
                // around the base when buildings block the 4 m cells in between.
                if !follow.contains_key(&id) && self.build_shortcut(id, intent.goal()) {
                    self.final_approach(id, intent.goal());
                    continue;
                }
                // Phase 190 (rules 35): a unit whose target (a structure, a site, a unit next to
                // one) stands on a blocked cell walks its path to the nearest open cell; once it is
                // at least as close to the target as that cell, it closes the rest of the way
                // straight on open terrain, up to the footprints.
                if goal != intent.goal() && !follow.contains_key(&id) {
                    let u = &self.units[&id];
                    let t = intent.goal();
                    let reaching = !matches!(
                        u.orders.front(),
                        None | Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. } | UnitOrder::Patrol { .. })
                    );
                    if reaching && dist_sq((u.pos.x, u.pos.y), t) <= dist_sq(goal, t) {
                        self.final_approach(id, t);
                        continue;
                    }
                }
                let arrived = self.advance_along_path(id, goal, cap, exit) || (may_finish && self.goal_taken(id, goal));
                if arrived
                    && may_finish
                    && let Some(u) = self.units.get_mut(&id)
                    && matches!(u.orders.front(), Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. }))
                {
                    u.orders.pop_front();
                    u.path_snap = None;
                }
                continue;
            }
            // Phase 152: a ground unit that stops (in range of its build / reclaim / attack
            // target, or idle) coasts to a halt with `MaxBrake` along its hull heading.
            let coast_grid = self
                .units
                .get(&id)
                .filter(|u| u.cur_speed > 0 && u.domain != NavDomain::Air && u.heading_init)
                .and_then(Self::unit_layer)
                .map(|l| Arc::clone(self.layer_grid(l)));
            let Some(u) = self.units.get_mut(&id) else {
                continue;
            };
            if !u.alive || u.carried_by.is_some() || u.stunned > 0 || u.speed <= 0 || u.lay.field.unpowered {
                u.cur_speed = 0;
                u.bank_mrad = 0;
                u.air_breakoff_ticks = 0;
                continue;
            }
            if u.domain == NavDomain::Air && u.motion.winged && !u.bench_held {
                // Idle fixed-wing aircraft hold a gentle banking orbit instead of hovering
                // (bench-held ones stay pinned for exact measurement).
                let max_v = u.speed;
                let min_v = u.motion.min_speed_per_tick.min(max_v);
                let target_v = min_v.max(max_v / 2).min(max_v).max(1);
                let accel = u.motion.accel_per_tick.max(1);
                let brake = u.motion.brake_per_tick.max(1);
                if u.cur_speed < target_v {
                    u.cur_speed = (u.cur_speed + accel).min(target_v);
                } else {
                    u.cur_speed = (u.cur_speed - brake).max(target_v);
                }
                if !u.heading_init {
                    u.heading_mrad = ((u.id as i64 * 1_103).rem_euclid(combat::TWO_PI_MRAD)) - combat::TWO_PI_MRAD / 2;
                    u.heading_init = true;
                }
                let omega = u.motion.turn_rate_mrad.max(1);
                let delta_yaw = if u.pos.x < edge_margin
                    || u.pos.x > max_x - edge_margin
                    || u.pos.y < edge_margin
                    || u.pos.y > max_y - edge_margin
                {
                    let desired = combat::atan2_mrad(max_x / 2 - u.pos.x, max_y / 2 - u.pos.y);
                    combat::wrap_mrad(desired - u.heading_mrad).clamp(-omega, omega)
                } else {
                    let sign = if u.id & 1 == 0 { 1 } else { -1 };
                    sign * (omega / 2).max(1)
                };
                u.heading_mrad = combat::wrap_mrad(u.heading_mrad + delta_yaw);
                Self::update_air_bank(u, delta_yaw, 800);
                let (cos_h, sin_h) = Self::cos_sin_mrad(u.heading_mrad);
                let sx = ((u.cur_speed as i128) * (sin_h as i128) / (SCALE as i128)) as i64;
                let sy = ((u.cur_speed as i128) * (cos_h as i128) / (SCALE as i128)) as i64;
                u.pos.x = (u.pos.x + sx).clamp(0, max_x);
                u.pos.y = (u.pos.y + sy).clamp(0, max_y);
                u.moving = true;
                u.air_breakoff_ticks = 0;
            } else {
                let brake = u.motion.brake_per_tick.max(1);
                u.cur_speed = (u.cur_speed - brake).max(0);
                if let Some(g) = coast_grid
                    && u.cur_speed > 0
                {
                    let (c, sn) = Self::cos_sin_mrad(u.heading_mrad);
                    let step = u.cur_speed as i128;
                    let to = (
                        (u.pos.x + (step * sn as i128 / SCALE as i128) as i64).clamp(0, max_x),
                        (u.pos.y + (step * c as i128 / SCALE as i128) as i64).clamp(0, max_y),
                    );
                    let to = Self::guard_step(&g, (u.pos.x, u.pos.y), to);
                    if to == (u.pos.x, u.pos.y) {
                        u.cur_speed = 0;
                    }
                    u.pos = Vec2 { x: to.0, y: to.1 };
                }
                Self::update_air_bank(u, 0, 350);
                u.air_breakoff_ticks = 0;
            }
        }
    }

    /// Deterministic parallel pairwise repulsion for crowded mobile units via `SpatialGrid`.
    fn step_separation(&mut self) {
        let mobile_indices: Vec<usize> =
            self.spatial_snap.iter().enumerate().filter(|(_, u)| u.speed > 0 && !u.is_struct).map(|(i, _)| i).collect();
        if mobile_indices.is_empty() {
            return;
        }

        let widest = self.snap_reach;
        let compute_delta = move |idx: usize, snap: &[UnitSpatialSnap], grid: &SpatialGrid| -> (UnitId, i64, i64) {
            let u = &snap[idx];
            let mut push_x: i64 = 0;
            let mut push_y: i64 = 0;
            let u_air = u.domain == NavDomain::Air;
            grid.for_each_in_radius(u.x, u.y, u.radius + widest.movers(u_air) + SCALE / 2, |oidx| {
                let o = &snap[oidx as usize];
                if o.id == u.id || o.is_struct || ((o.domain == NavDomain::Air) != u_air) {
                    return;
                }
                let min_sep = u.radius + o.radius + SCALE / 2;
                let dx = u.x - o.x;
                let dy = u.y - o.y;
                let d2 = (dx as i128) * (dx as i128) + (dy as i128) * (dy as i128);
                if d2 < (min_sep as i128) * (min_sep as i128) {
                    if d2 == 0 {
                        let sign = if u.id < o.id { -1 } else { 1 };
                        push_x += sign * (SCALE / 4);
                    } else {
                        let d = isqrt(d2).max(1);
                        let mut push = (min_sep - d) / 4;
                        // Phase 98: a standing unit yields to a moving one (it steps aside
                        // twice as far, the mover keeps half its share).
                        if !u.moving && o.moving {
                            push *= 2;
                        } else if u.moving && !o.moving {
                            push /= 2;
                        }
                        push_x += ((dx as i128) * (push as i128) / (d as i128)) as i64;
                        push_y += ((dy as i128) * (push as i128) / (d as i128)) as i64;
                        // Phase 98: head-on movers both sidestep to their right.
                        let (uv, ov) = (u.vel, o.vel);
                        let opposing = (uv.0 as i128) * (ov.0 as i128) + (uv.1 as i128) * (ov.1 as i128) < 0;
                        let ahead = (uv.0 as i128) * (-dx as i128) + (uv.1 as i128) * (-dy as i128) > 0;
                        if u.moving && o.moving && opposing && ahead {
                            let vl = isqrt((uv.0 as i128) * (uv.0 as i128) + (uv.1 as i128) * (uv.1 as i128)).max(1);
                            let side = push.max(SCALE / 20) / 2;
                            push_x += ((-uv.1 as i128) * (side as i128) / (vl as i128)) as i64;
                            push_y += ((uv.0 as i128) * (side as i128) / (vl as i128)) as i64;
                        }
                    }
                }
            });
            if push_x != 0 || push_y != 0 {
                let cap = (u.speed / 2).max(SCALE / 10);
                let (mut px, mut py) = (push_x.clamp(-cap, cap) as i128, push_y.clamp(-cap, cap) as i128);
                // Phase 151 (rules 28): a push never carries a moving unit past its `MaxSpeed`:
                // it may slow it or move it aside (at most 0.3 x its speed), never forward.
                let (vx, vy) = (u.vel.0 as i128, u.vel.1 as i128);
                let vl = isqrt(vx * vx + vy * vy) as i128;
                if u.moving && vl > 0 {
                    let along = (px * vx + py * vy) / vl;
                    if along > 0 {
                        px -= along * vx / vl;
                        py -= along * vy / vl;
                    }
                    let side_cap = (u.speed * 3 / 10).max(1) as i128;
                    let pl = isqrt(px * px + py * py) as i128;
                    if pl > side_cap {
                        px = px * side_cap / pl;
                        py = py * side_cap / pl;
                    }
                }
                (u.id, px as i64, py as i64)
            } else {
                (u.id, 0, 0)
            }
        };

        let deltas: Vec<(UnitId, i64, i64)> = if mobile_indices.len() >= 128
            && let Some(ref pool) = self.pool
            && pool.threads() > 1
        {
            let snap_arc = Arc::clone(&self.spatial_snap);
            let grid_arc = Arc::clone(&self.spatial);
            pool.par_map_ordered_arc(
                Arc::new(mobile_indices),
                Arc::new(move |_: usize, &idx: &usize| compute_delta(idx, &snap_arc, &grid_arc)),
            )
        } else {
            let snap = &self.spatial_snap;
            let grid = &self.spatial;
            mobile_indices.iter().map(|&idx| compute_delta(idx, snap, grid)).collect()
        };

        let (max_x, max_y) = self.size;
        for (id, dx, dy) in deltas {
            if dx == 0 && dy == 0 {
                continue;
            }
            let Some(u) = self.units.get(&id) else { continue };
            let np = ((u.pos.x + dx).clamp(0, max_x), (u.pos.y + dy).clamp(0, max_y));
            // Phase 28/98: crowd pushes never shove surface units into a wall or onto a cell
            // their layer cannot path on (cliffs, water for land units, land for ships).
            if let Some(layer) = Self::unit_layer(u) {
                let g = self.layer_grid(layer);
                let (nc, oc) = (g.world_to_cell(np.0, np.1), g.world_to_cell(u.pos.x, u.pos.y));
                if nc != oc && g.is_blocked(nc.0, nc.1) && !g.is_blocked(oc.0, oc.1) {
                    // Slide along the blocked edge on the free axis instead.
                    let ax = g.world_to_cell(np.0, u.pos.y);
                    let az = g.world_to_cell(u.pos.x, np.1);
                    let p = if !g.is_blocked(ax.0, ax.1) {
                        (np.0, u.pos.y)
                    } else if !g.is_blocked(az.0, az.1) {
                        (u.pos.x, np.1)
                    } else {
                        continue;
                    };
                    let Some(p) = self.footprint_safe_push(u, p) else { continue };
                    let u = self.units.get_mut(&id).unwrap();
                    u.pos.x = p.0;
                    u.pos.y = p.1;
                    continue;
                }
                if self.is_wall_cell(np) && !self.is_wall_cell((u.pos.x, u.pos.y)) {
                    continue;
                }
            }
            let Some(np) = self.footprint_safe_push(u, np) else { continue };
            let u = self.units.get_mut(&id).unwrap();
            u.pos.x = np.0;
            u.pos.y = np.1;
        }
    }

    /// Phase 190 (rules 35): a crowd push never shoves a ground unit from outside into a
    /// structure's or site's footprint box (grown by its clearance): it slides along the face on
    /// the free axis or stays put. Without this, a unit [`Skirmish::resolve_footprints`] parked
    /// on the box edge is pushed back in and out again every tick (a crowd shaking at a rally
    /// point next to a factory).
    fn footprint_safe_push(&self, u: &Unit, np: (i64, i64)) -> Option<(i64, i64)> {
        if self.obstacles.is_empty() || u.domain == NavDomain::Air {
            return Some(np);
        }
        let c = u.radius.clamp(0, FOOTPRINT_CLEARANCE);
        let cur = (u.pos.x, u.pos.y);
        let clear = |q: (i64, i64)| self.obstacles_at(q, c).next().is_none();
        if clear(np) || !clear(cur) {
            return Some(np);
        }
        [(np.0, cur.1), (cur.0, np.1)].into_iter().find(|&q| q != cur && clear(q))
    }

    /// Phase 18 air transports: boarding (ascending passenger id, capacity-checked),
    /// carrying (cargo rides along, outside the spatial grid) and unloading at the
    /// `Unload` destination onto the nearest walkable cells. Inert without transports.
    fn step_transport(&mut self) {
        // 1. Boarding.
        let boarders: Vec<(UnitId, UnitId)> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .filter_map(|u| match u.orders.front() {
                Some(UnitOrder::Board(t)) => Some((u.id, *t)),
                _ => None,
            })
            .collect();
        for (pid, tid) in boarders {
            if !self.can_board(pid, tid) {
                if let Some(u) = self.units.get_mut(&pid) {
                    u.orders.pop_front();
                }
                continue;
            }
            let (pp, pr) = {
                let p = &self.units[&pid];
                ((p.pos.x, p.pos.y), p.radius)
            };
            let (tp, tr) = {
                let t = &self.units[&tid];
                ((t.pos.x, t.pos.y), t.radius)
            };
            let reach = (tr + pr + TRANSPORT_PICKUP_REACH) as i128;
            if dist_sq(pp, tp) > reach * reach {
                continue;
            }
            self.cancel_build(pid);
            if let Some(p) = self.units.get_mut(&pid) {
                p.carried_by = Some(tid);
                p.orders.clear();
                p.path.clear();
                p.path_goal = None;
                p.moving = false;
                p.cur_speed = 0;
            }
            if let Some(t) = self.units.get_mut(&tid) {
                t.cargo.push(pid);
            }
        }

        // 2. Carry + unload, ascending transport id.
        let transports: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| u.alive && (!u.cargo.is_empty() || matches!(u.orders.front(), Some(UnitOrder::Unload { .. }))))
            .map(|u| u.id)
            .collect();
        for tid in transports {
            let alive_cargo: Vec<UnitId> =
                self.units[&tid].cargo.iter().copied().filter(|c| self.units.get(c).is_some_and(|u| u.alive)).collect();
            let (tpos, talt, head) = {
                let t = self.units.get_mut(&tid).unwrap();
                t.cargo = alive_cargo.clone();
                ((t.pos.x, t.pos.y), t.altitude, t.orders.front().cloned())
            };
            for &c in &alive_cargo {
                let u = self.units.get_mut(&c).unwrap();
                u.pos = Vec2 { x: tpos.0, y: tpos.1 };
                u.altitude = (talt - SCALE).max(0);
            }
            if let Some(UnitOrder::Unload { x, y }) = head
                && tpos == (x, y)
            {
                let n = alive_cargo.len();
                for (i, &c) in alive_cargo.iter().enumerate() {
                    let (sx, sy) = Self::formation_slot(i, n, x, y);
                    let (sx, sy) = self.walkable_near(c, self.clamp_to_map(sx, sy));
                    let u = self.units.get_mut(&c).unwrap();
                    u.carried_by = None;
                    u.pos = Vec2 { x: sx, y: sy };
                    u.altitude = if u.domain == NavDomain::Air { u.altitude } else { 0 };
                    u.orders.clear();
                    u.path.clear();
                    u.path_goal = None;
                }
                let t = self.units.get_mut(&tid).unwrap();
                t.cargo.clear();
                t.orders.pop_front();
                if n > 0 {
                    self.emit_event(SimEvent::BuildSpark { pos: (x, y, SCALE), army: self.units[&tid].army });
                }
            }
        }
    }

    /// Nearest unblocked cell centre (spiral search, 4 rings) for dropping unit `id` at `p`.
    /// Phase 190 (rules 35): `p` (an open cell), or the nearest open cell (rings up to 10
    /// cells, 40 m) of the largest connected part of unit `id`'s layer when `p` lies in a pocket
    /// that buildings seal off from it. Densely built AI bases (skirts block 4 m cells; FA paths
    /// on a 1 m grid and leaves the gaps open) can wall a factory exit in at the map edge, and a
    /// sealed-in roll-off never leaves the base. Farust design, not FA data.
    fn unpocketed(&mut self, id: UnitId, p: (i64, i64)) -> (i64, i64) {
        let Some(layer) = self.units.get(&id).and_then(Self::unit_layer) else { return p };
        let hier = self.hierarchy(layer);
        let grid = Arc::clone(self.layer_grid(layer));
        let mut size: BTreeMap<u32, u64> = BTreeMap::new();
        for r in &hier.regions {
            *size.entry(r.component).or_default() += u64::from(r.cells);
        }
        let Some(main) = size.iter().max_by_key(|&(c, n)| (*n, std::cmp::Reverse(*c))).map(|(c, _)| *c) else {
            return p;
        };
        let (cx, cz) = grid.world_to_cell(p.0, p.1);
        if grid.is_blocked(cx, cz) || hier.component_at((cx, cz)) == main {
            return p;
        }
        for ring in 1..=10i64 {
            let mut best: Option<(i128, (u32, u32))> = None;
            for dz in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dz.abs() != ring {
                        continue;
                    }
                    let (nx, nz) = (cx as i64 + dx, cz as i64 + dz);
                    if nx < 0 || nz < 0 || nx >= grid.width as i64 || nz >= grid.height as i64 {
                        continue;
                    }
                    let c = (nx as u32, nz as u32);
                    if grid.is_blocked(c.0, c.1) || hier.component_at(c) != main {
                        continue;
                    }
                    let d = dist_sq(grid.cell_to_world(c.0, c.1), p);
                    if best.is_none_or(|b| (d, c) < b) {
                        best = Some((d, c));
                    }
                }
            }
            if let Some((_, c)) = best {
                let q = grid.cell_to_world(c.0, c.1);
                return self.clamp_to_map(q.0, q.1);
            }
        }
        p
    }

    fn walkable_near(&self, id: UnitId, p: (i64, i64)) -> (i64, i64) {
        let layer = match self.units.get(&id) {
            Some(u) => match Self::unit_layer(u) {
                Some(l) => l,
                None => return p,
            },
            None => NavLayer::Land,
        };
        let grid = self.layer_grid(layer);
        let (cx, cy) = grid.world_to_cell(p.0, p.1);
        if !grid.is_blocked(cx, cy) {
            return p;
        }
        for ring in 1..=4i64 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dy.abs() != ring {
                        continue;
                    }
                    let (nx, ny) = (cx as i64 + dx, cy as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= grid.width as i64 || ny >= grid.height as i64 {
                        continue;
                    }
                    if !grid.is_blocked(nx as u32, ny as u32) {
                        let cell = grid.cell_size_milli;
                        return self.clamp_to_map(nx * cell + cell / 2, ny * cell + cell / 2);
                    }
                }
            }
        }
        p
    }

    /// Phase 18 Intel II: per-tick radar stealth / cloak state (blueprint flags,
    /// enhancement grants, `StealthWaitTime`, stealth & cloak fields, upkeep stalls) and
    /// the omni reveal mask of every cloaked unit. Deterministic ascending-id passes.
    fn step_intel(&mut self) {
        let mut fields: Vec<(ArmyId, i64, i64, i64, bool)> = Vec::new();
        let mut omni: Vec<(ArmyId, i64, i64, i64)> = Vec::new();
        for u in self.units.values_mut() {
            if !u.alive {
                continue;
            }
            if u.moving {
                u.still_ticks = 0;
            } else {
                u.still_ticks = u.still_ticks.saturating_add(1);
            }
            let spec = self.catalog.get(&u.type_id).map(|t| &t.ext.intel);
            let enh_on = !u.enh.stalled;
            let (mut rs, mut cl) = match spec {
                Some(i) if !i.gated => (i.radar_stealth, i.cloak),
                _ => (false, false),
            };
            rs |= enh_on && u.enh.radar_stealth;
            cl |= enh_on && u.enh.cloak;
            if let Some(i) = spec
                && i.stealth_wait_ticks > 0
                && u.still_ticks < i.stealth_wait_ticks
            {
                rs = false;
                cl = false;
            }
            u.radar_stealth = rs;
            u.cloaked = cl;
            u.omni_mask = 0;
            if u.carried_by.is_some() {
                continue;
            }
            if let Some(i) = spec
                && !i.gated
                && !u.maint_stalled
            {
                if i.stealth_field_radius > 0 {
                    fields.push((u.army, u.pos.x, u.pos.y, i.stealth_field_radius, false));
                }
                if i.cloak_field_radius > 0 {
                    fields.push((u.army, u.pos.x, u.pos.y, i.cloak_field_radius, true));
                }
            }
            // Phase 89: fields from enhancements (offline while their upkeep stalls).
            if enh_on && u.enh.stealth_field_radius > 0 {
                fields.push((u.army, u.pos.x, u.pos.y, u.enh.stealth_field_radius, false));
            }
            if enh_on && u.enh.cloak_field_radius > 0 {
                fields.push((u.army, u.pos.x, u.pos.y, u.enh.cloak_field_radius, true));
            }
            if u.omni_radius > 0 && !u.maint_stalled {
                omni.push((u.army, u.pos.x, u.pos.y, u.omni_radius));
            }
        }
        // Phase 124: spore clouds stealth own and allied units against radar.
        let spores = self.spore_clouds();
        if !spores.is_empty() {
            let allied: Vec<Vec<bool>> = (0..self.armies.len())
                .map(|a| (0..self.armies.len()).map(|b| self.are_allies(a as ArmyId, b as ArmyId)).collect())
                .collect();
            for u in self.units.values_mut() {
                if !u.alive || u.carried_by.is_some() {
                    continue;
                }
                let p = (u.pos.x, u.pos.y);
                if spores.iter().any(|&(army, x, y, r)| {
                    allied
                        .get(army as usize)
                        .and_then(|row| row.get(u.army as usize))
                        .copied()
                        .unwrap_or(army == u.army)
                        && dist_sq((x, y), p) <= (r as i128) * (r as i128)
                }) {
                    u.radar_stealth = true;
                }
            }
        }
        if !fields.is_empty() {
            for u in self.units.values_mut() {
                if !u.alive || u.carried_by.is_some() {
                    continue;
                }
                for &(army, fx, fy, r, cloak) in &fields {
                    if army == u.army && dist_sq((fx, fy), (u.pos.x, u.pos.y)) <= (r as i128) * (r as i128) {
                        if cloak {
                            u.cloaked = true;
                        }
                        u.radar_stealth = true;
                    }
                }
            }
        }
        if !self.units.values().any(|u| u.alive && u.cloaked) {
            return;
        }
        let teams: Vec<u8> = self.armies.iter().map(|a| a.team).collect();
        let n_armies = teams.len().min(MAX_ARMIES);
        let has_fields = self.fields().is_some();
        let cloaked_ids: Vec<(UnitId, ArmyId, (i64, i64), i64)> = self
            .units
            .values()
            .filter(|u| u.alive && u.cloaked)
            .map(|u| (u.id, u.army, (u.pos.x, u.pos.y), u.radius))
            .collect();
        for (uid, uarmy, upos, urad) in cloaked_ids {
            let mut mask = 0u16;
            for &(army, ox, oy, r) in &omni {
                let reach = (r + urad) as i128;
                if dist_sq((ox, oy), upos) <= reach * reach {
                    let team = teams.get(army as usize).copied().unwrap_or(army);
                    for (a, &t) in teams.iter().enumerate().take(n_armies) {
                        if t == team {
                            mask |= 1 << a;
                        }
                    }
                }
            }
            // Phase 126: live control fields (and Listening Arrays) reveal cloaked enemies.
            if has_fields {
                for a in 0..n_armies {
                    if !self.are_allies(a as ArmyId, uarmy) && self.field_detects(a as ArmyId, upos) {
                        mask |= 1 << a;
                    }
                }
            }
            if let Some(u) = self.units.get_mut(&uid) {
                u.omni_mask = mask;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_projectile_full(
        &mut self,
        army: ArmyId,
        start: Vec2,
        target: Vec2,
        speed: i64,
        damage: i64,
        splash_radius: i64,
        class: ShellClass,
        target_air: bool,
    ) {
        let id = self.next_projectile_id;
        self.next_projectile_id += 1;
        let d = isqrt(dist_sq((start.x, start.y), (target.x, target.y))).max(1);
        let spd = speed.max(SCALE / 2);
        let max_ticks = match class {
            ShellClass::Nuke => 400,
            ShellClass::Missile => 250,
            ShellClass::Plain | ShellClass::Overcharge => 120,
        };
        let total_ticks = ((d + spd - 1) / spd).clamp(1, max_ticks) as u32;
        let arc_height = match class {
            ShellClass::Overcharge => 0,
            ShellClass::Nuke => 95 * SCALE,
            ShellClass::Missile => 35 * SCALE,
            ShellClass::Plain => (d / 4).min(18 * SCALE),
        };
        self.projectiles.insert(
            id,
            Projectile {
                id,
                army,
                start,
                pos: start,
                target,
                speed: spd,
                damage,
                splash_radius,
                arc_height,
                ticks_lived: 0,
                total_ticks,
                class,
                target_air,
                direct: false,
                shooter: 0,
                z: 0,
                start_z: 0,
                target_z: 0,
                stun_ticks: 0,
                stun_radius: 0,
                emp_shield_break: false,
                wreck_mass: 0,
                kind: if class == ShellClass::Overcharge { DamageKind::Overcharge } else { DamageKind::Normal },
                outer: (0, 0),
                shell: ShellExtra::default(),
                weapon_slot: NO_BP_SLOT,
                drop_alt: 0,
                is_torpedo: false,
            },
        );
    }

    fn apply_shield_and_damage(
        &mut self,
        target_id: UnitId,
        damage: i64,
        attacker_army: ArmyId,
        attacker_unit: Option<UnitId>,
        shield_ids: &[UnitId],
    ) {
        self.apply_shield_and_damage_kind(
            target_id,
            damage,
            attacker_army,
            attacker_unit,
            DamageKind::Normal,
            shield_ids,
        );
    }

    /// Phase 152: a hit of FA damage type `kind`. Shields take it in full (they carry no
    /// armour); what reaches the unit is scaled by its `Defense.ArmorType`
    /// ([`ArmorClass::multiplier_ppm`], FA `lua/armordefinition.lua`).
    fn apply_shield_and_damage_kind(
        &mut self,
        target_id: UnitId,
        damage: i64,
        attacker_army: ArmyId,
        attacker_unit: Option<UnitId>,
        kind: DamageKind,
        shield_ids: &[UnitId],
    ) {
        let Some((t_army, tx, ty, t_alt)) =
            self.units.get(&target_id).filter(|t| t.alive).map(|t| (t.army, t.pos.x, t.pos.y, t.altitude))
        else {
            return;
        };

        // Check active allied bubble shields covering (tx, ty) in deterministic ID order
        // (Phase 18: personal shields only cover their owner).
        // `shield_ids` (ascending) holds every live unit with a shield radius; callers build it
        // once per phase since neither phase creates units or changes shield radii.
        let shield_holder = shield_ids
            .iter()
            .filter_map(|id| self.units.get(id))
            .find(|s| {
                s.alive
                    && s.shield_on
                    && s.shield_hp > 0
                    && s.shield_recharge_cd == 0
                    && s.shield_radius > 0
                    && (!s.shield_personal || s.id == target_id)
                    && self.are_allies(s.army, t_army)
                    && dist_sq((s.pos.x, s.pos.y), (tx, ty)) <= (s.shield_radius as i128) * (s.shield_radius as i128)
            })
            .map(|s| s.id);

        let mut remaining = damage;
        if let Some(sid) = shield_holder
            && let Some(sh) = self.units.get_mut(&sid)
        {
            let absorbed = sh.shield_hp.min(remaining);
            sh.shield_hp -= absorbed;
            // Phase 89: FA shields swallow the whole shot unless `PassOverkillDamage`.
            remaining = if sh.shield_timing.pass_overkill { remaining - absorbed } else { 0 };
            sh.shield_regen_wait = sh.shield_timing.regen_start_ticks;
            if sh.shield_hp <= 0 {
                sh.shield_hp = 0;
                sh.shield_recharge_cd = sh.shield_timing.recharge_ticks.max(1);
                sh.shield_refill = true;
            }
            let sh_army = sh.army;
            let sh_pos = (tx, ty, t_alt + 2 * SCALE);
            self.armies[attacker_army as usize].damage_dealt += absorbed;
            self.emit_event(SimEvent::ShieldHit { pos: sh_pos, army: sh_army });
        }

        // Phase 152: armour scales what gets past the shield (FA `armordefinition.lua`).
        if remaining > 0 && kind != DamageKind::Normal {
            let armor = self
                .units
                .get(&target_id)
                .and_then(|t| self.catalog.get(&t.type_id))
                .map(|t| t.ext.armor)
                .unwrap_or_default();
            remaining = ((remaining as i128 * armor.multiplier_ppm(kind) as i128) / 1_000_000) as i64;
        }

        // Phase 126: Bastion Drone redirects a share of unshielded node damage onto itself.
        if remaining > 0
            && let Some((protector_id, redir)) = self.node_damage_redirect(target_id, remaining)
        {
            remaining -= redir;
            if let Some(p) = self.units.get_mut(&protector_id) {
                if !p.invulnerable {
                    self.armies[attacker_army as usize].damage_dealt += redir;
                    combat::apply_hit(&mut p.hp, redir);
                }
                p.last_hit_by = Some(attacker_army);
                p.last_hit_by_unit = attacker_unit;
            }
        }

        if remaining > 0
            && let Some(t) = self.units.get_mut(&target_id)
        {
            let hurt = !t.invulnerable;
            if hurt {
                self.armies[attacker_army as usize].damage_dealt += remaining;
                combat::apply_hit(&mut t.hp, remaining);
            }
            t.last_hit_by = Some(attacker_army);
            t.last_hit_by_unit = attacker_unit;
            if hurt {
                self.layers_on_damage(target_id, attacker_unit, remaining);
            }
        }
    }

    /// Live units with a shield radius, ascending (see [`Self::apply_shield_and_damage`]).
    fn shield_candidates(&self) -> Vec<UnitId> {
        self.units.values().filter(|s| s.alive && s.shield_radius > 0).map(|s| s.id).collect()
    }

    /// Phase 152: whether `p` lies on open water (the naval grid is open there; maps without
    /// water share the land grid and never report water).
    pub fn is_water_at(&self, p: (i64, i64)) -> bool {
        if Arc::ptr_eq(&self.naval_grid, &self.grid) {
            return false;
        }
        let (cx, cz) = self.naval_grid.world_to_cell(p.0, p.1);
        !self.naval_grid.is_blocked(cx, cz)
    }

    /// Phase 152: surface an impact of `army` at `p` landed on: air for anti-air shells, a
    /// raised shield of another army covering the point, open water, else land.
    fn impact_layer(&self, army: ArmyId, p: (i64, i64), air: bool, shield_ids: &[UnitId]) -> ImpactLayer {
        if air {
            return ImpactLayer::Air;
        }
        let shielded = shield_ids.iter().filter_map(|id| self.units.get(id)).any(|s| {
            s.alive
                && s.shield_on
                && s.shield_hp > 0
                && s.shield_recharge_cd == 0
                && !s.shield_personal
                && !self.are_allies(s.army, army)
                && dist_sq((s.pos.x, s.pos.y), p) <= (s.shield_radius as i128).pow(2)
        });
        if shielded {
            ImpactLayer::Shield
        } else if self.is_water_at(p) {
            ImpactLayer::Water
        } else {
            ImpactLayer::Land
        }
    }

    fn nearest_snap_target(
        idx: usize,
        snap: &[UnitSpatialSnap],
        grid: &SpatialGrid,
        intel: &intel_gate::IntelOracle,
        alliances: Option<&[[u8; MAX_ARMIES]; MAX_ARMIES]>,
        classes: &[Vec<u8>],
    ) -> (UnitId, Option<UnitId>) {
        let u = &snap[idx];
        let lim_r = u.max_range + 8 * SCALE;
        let lim_sq = (lim_r as i128) * (lim_r as i128);
        let p = (u.x, u.y);
        // SEB-11: rank candidates by (priority class, mobile/struct/wall, distance, id).
        // Without a list every candidate is class 0: the old nearest-mobile-first order.
        let list = if u.tpl == u32::MAX { None } else { classes.get(u.tpl as usize) };
        let mut best: Option<(u8, u8, i128, UnitId)> = None;
        let mut consider = |oidx: u32| {
            let o = &snap[oidx as usize];
            if !is_enemy_with_matrix(alliances, u.army, u.team, o.army, o.team) || o.hidden_from(u.army) {
                return;
            }
            let o_air = o.domain == NavDomain::Air;
            if (o_air && !u.can_fire_aa)
                || (!o_air && !u.can_fire_surface)
                || (!o_air && u.surface_naval_only && o.domain != NavDomain::Naval)
            {
                return;
            }
            let reach = (u.max_range + o.radius) as i128;
            let d = dist_sq(p, (o.x, o.y));
            if d > lim_sq || d > reach * reach || d < (u.min_range as i128) * (u.min_range as i128) {
                return;
            }
            let class = match list {
                None => 0,
                Some(l) => l.get(o.type_idx as usize).copied().unwrap_or(u8::MAX),
            };
            let layer = if o.is_wall {
                2
            } else if o.is_struct {
                1
            } else {
                0
            };
            let key = (class, layer, d, o.id);
            // Rules 54: intel last (and only for a candidate that would win): pure filters.
            if best.is_none_or(|b| key < b) && intel.has(oidx as usize, u.army, snap, grid) {
                best = Some(key);
            }
        };
        if alliances.is_some() {
            grid.for_each_in_radius(p.0, p.1, lim_r + 6 * SCALE, consider);
        } else {
            grid.for_each_enemy_in_radius(p.0, p.1, lim_r + 6 * SCALE, u.team, &mut consider);
        }
        (u.id, best.map(|(_, _, _, id)| id))
    }

    fn step_weapons(&mut self) {
        // Pass A (Phase 16): Parallel deterministic target acquisition across armed units.
        let _pa = crate::profiler::scope("weapons.acquire");
        let armed_snaps: Vec<usize> =
            self.spatial_snap.iter().enumerate().filter(|(_, s)| s.max_range > 0).map(|(i, _)| i).collect();

        let alliances = self.alliances;
        let acquired: Vec<(UnitId, Option<UnitId>)> = if armed_snaps.len() >= 128
            && let Some(ref pool) = self.pool
            && pool.threads() > 1
        {
            let snap_arc = Arc::clone(&self.spatial_snap);
            let grid_arc = Arc::clone(&self.spatial);
            let intel_arc = Arc::clone(&self.intel_oracle);
            let classes_arc = Arc::clone(&self.target_priority_classes);
            pool.par_map_ordered_arc(
                Arc::new(armed_snaps),
                Arc::new(move |_: usize, &sidx: &usize| {
                    Self::nearest_snap_target(sidx, &snap_arc, &grid_arc, &intel_arc, alliances.as_ref(), &classes_arc)
                }),
            )
        } else {
            let snap = &self.spatial_snap;
            let grid = &self.spatial;
            let intel = &self.intel_oracle;
            let classes = &self.target_priority_classes;
            armed_snaps
                .iter()
                .map(|&sidx| Self::nearest_snap_target(sidx, snap, grid, intel, alliances.as_ref(), classes))
                .collect()
        };

        let mut target_map: BTreeMap<UnitId, UnitId> = BTreeMap::new();
        for (uid, opt_tid) in acquired {
            if let Some(tid) = opt_tid {
                target_map.insert(uid, tid);
            }
        }

        // Pass B: Strictly sequential resolution in ascending UnitId order.
        drop(_pa);
        let _pb = crate::profiler::scope("weapons.resolve");
        let shield_ids = self.shield_candidates();
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let (army, pos, alt, role, explicit, overcharge, has_guns) = match self.units.get(&id) {
                Some(u) if u.alive && u.carried_by.is_none() && u.stunned == 0 && !u.lay.field.unpowered => (
                    u.army,
                    (u.pos.x, u.pos.y),
                    u.altitude,
                    u.role,
                    match u.orders.front() {
                        Some(UnitOrder::Attack(t)) => Some(*t),
                        _ => None,
                    },
                    match u.orders.front() {
                        Some(UnitOrder::Overcharge(t)) => Some(*t),
                        _ => None,
                    },
                    !u.weapons.is_empty(),
                ),
                _ => continue,
            };

            let oc_spec = (role == Role::Commander)
                .then(|| {
                    self.units
                        .get(&id)
                        .and_then(|u| self.catalog.get(&u.type_id))
                        .and_then(|t| t.ext.overcharge)
                        .unwrap_or(OverchargeSpec::FA_ACU)
                })
                .or_else(|| {
                    self.units.get(&id).and_then(|u| self.catalog.get(&u.type_id)).and_then(|t| t.ext.overcharge)
                });
            // Rules 54 (SEB-46): an Overcharge order left over after its enhancement was
            // removed is dropped (FA removes `RULEUCC_Overcharge` with `OverchargeRemove`).
            if overcharge.is_some() && !self.can_overcharge(&self.units[&id]) {
                self.units.get_mut(&id).unwrap().orders.pop_front();
                continue;
            }
            if let Some(oc) = oc_spec
                && let Some(tid) = overcharge
                && let Some(t) = self.unit(tid).filter(|t| t.targetable_by(army))
            {
                let tp = (t.pos.x, t.pos.y);
                let t_alt = t.altitude;
                let me = &self.units[&id];
                let reach = (overcharge_range(me).max(oc.range) + t.radius) as i128;
                // Phase 152: FA's Overcharge waits out `PauseOvercharge` (1 / RateOfFire) and the
                // previous shot's energy drain, and is only offered while storage holds more
                // than `EnergyRequired` (`lua/ui/game/orders.lua` L651); the energy is then
                // drained after the shot (see [`OverchargeSpec`]).
                let ready = me.oc_pause == 0 && me.oc_debt == 0;
                if ready && dist_sq(pos, tp) <= reach * reach && self.armies[army as usize].energy > oc.energy {
                    let tick = self.tick;
                    if let Some(me) = self.units.get_mut(&id) {
                        me.last_shot = Some((tid, tick));
                        me.last_shot_slot = NO_BP_SLOT;
                        me.orders.pop_front();
                        me.oc_pause = oc.pause_ticks;
                        me.oc_debt = oc.energy;
                    }
                    self.weapon_charge_active = true;
                    self.shots_fired += 1;
                    self.spawn_projectile_full(
                        army,
                        Vec2 { x: pos.0, y: pos.1 },
                        Vec2 { x: tp.0, y: tp.1 },
                        oc.speed,
                        oc.damage,
                        oc.splash,
                        ShellClass::Overcharge,
                        false,
                    );
                    if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
                        p.shooter = id;
                    }
                    // Phase 126: Kernel Spike Overcharge stuns targets on impact.
                    let oc_stun = self
                        .units
                        .get(&id)
                        .and_then(|u| self.catalog.get(&u.type_id))
                        .map(|t| t.ext.layer.field.overcharge_stun)
                        .unwrap_or(0);
                    if oc_stun > 0
                        && let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1))
                    {
                        p.stun_ticks = oc_stun;
                        p.stun_radius = oc.splash;
                    }
                    self.emit_event(SimEvent::WeaponFired {
                        from: (pos.0, pos.1, alt + 2 * SCALE),
                        to: (tp.0, tp.1, t_alt),
                        army,
                        heavy: true,
                        anti_air: false,
                    });
                    continue;
                }
            }

            if !has_guns || self.deploy_blocks_fire(&self.units[&id]) {
                continue;
            }
            // Phase 35: ground fire — shoot at the position (splash shells, direct shells into
            // the ground, terrain-checked beams).
            if let Some(UnitOrder::AttackGround { x, y }) = self.units[&id].orders.front().cloned() {
                self.fire_at_ground(id, (x, y), &shield_ids);
                continue;
            }
            let (fire_state, last_attacker) = {
                let u = &self.units[&id];
                (u.fire_state, u.last_hit_by_unit)
            };
            let target = explicit.filter(|t| self.in_weapon_range(&self.units[&id], *t)).or_else(|| match fire_state {
                FireState::FireAtWill => target_map.get(&id).copied().filter(|t| self.unit(*t).is_some()),
                FireState::ReturnFire => last_attacker.filter(|t| {
                    self.unit(*t).is_some_and(|e| e.alive && e.targetable_by(army) && !self.are_allies(army, e.army))
                        // Rules 54 (SEB-139): returning fire needs intel on the attacker too.
                        && self.army_has_intel_on(army, *t)
                        && self.in_weapon_range(&self.units[&id], *t)
                }),
                FireState::HoldFire => None,
            });
            let tinfo = target.and_then(|t| {
                self.unit(t)
                    .map(|u| (t, (u.pos.x, u.pos.y), u.radius, u.altitude, u.domain == NavDomain::Air, u.height, u.vel))
            });
            let t_naval = target.and_then(|t| self.unit(t)).is_some_and(|u| u.domain == NavDomain::Naval);
            let t_sub = t_naval
                && self.units[&id].weapons.iter().any(|w| w.sub_only)
                && target
                    .and_then(|t| self.unit(t))
                    .and_then(|u| self.catalog.get(&u.type_id))
                    .is_some_and(|ty| ty.ext.categories.iter().any(|c| c == "SUBMERSIBLE"));
            let (my_height, my_heading, my_heading_init, my_breakoff, my_bomber, my_plain_move) = {
                let me = &self.units[&id];
                (
                    me.height,
                    me.heading_mrad,
                    me.heading_init,
                    me.air_breakoff_ticks,
                    me.motion.bomber,
                    matches!(me.orders.front(), Some(UnitOrder::Move { .. })),
                )
            };
            let bomber_plain_move_hold = self.map_script.is_some() && my_bomber && my_plain_move;
            let n = self.units[&id].weapons.len();
            // SEB-5: a `SlavedToBody` gate blocked some weapon: the hull wants to face.
            let mut face_blocked = false;
            for wi in 0..n {
                // Phase 29: turrets slew toward the current target (also while reloading)
                // and only fire once within `FiringTolerance`.
                // Phase 59: winged aircraft nose guns & bombs also require the target inside
                // their forward firing arc (and bombers do not drop bombs while breaking off).
                let mut aimed = true;
                let mut tracking = false;
                if let Some((_, tp, _, _, t_air, _, _)) = tinfo {
                    let me = self.units.get_mut(&id).unwrap();
                    let ws = &mut me.weapons[wi];
                    if (t_air && ws.anti_air) || (!t_air && ws.anti_surface) {
                        tracking = true;
                        let desired = combat::atan2_mrad(tp.0 - pos.0, tp.1 - pos.1);
                        // SEB-5: body-relative gates (heading arc, slave) need a known hull
                        // heading; without one the weapon bears (as the Phase 59 arc does).
                        // Only a slave failure turns the hull (FA: the slave flag is what
                        // requires facing; every narrow FA land turret has it).
                        if my_heading_init && ws.has_body_arc() {
                            let rel = combat::wrap_mrad(desired - my_heading);
                            if !ws.body_arc_allows(rel) {
                                aimed = false;
                            }
                            if ws.slave_to_body && !ws.slave_allows(rel) {
                                face_blocked = true;
                            }
                        }
                        if ws.turret_yaw_speed > 0 {
                            // SEB-5: the turret slews toward the target but never past its
                            // arc (body frame: the heading centre when the weapon has one,
                            // else the bone-bind centre); past the arc edge the aim error
                            // keeps exceeding `FiringTolerance`, as in FA.
                            let mut goal = desired;
                            if my_heading_init && ws.turret_range_mrad > 0 {
                                let pivot = combat::wrap_mrad(my_heading + ws.turret_arc_center());
                                let raw = combat::wrap_mrad(desired - pivot);
                                // Past the arc edge the turret never bears, so the hull
                                // turns to bring it to bear (every narrow FA turret faces
                                // forward, so facing the target always helps).
                                if raw.abs() > ws.turret_range_mrad {
                                    face_blocked = true;
                                }
                                let off = raw.clamp(-ws.turret_range_mrad, ws.turret_range_mrad);
                                goal = combat::wrap_mrad(pivot + off);
                            }
                            let diff = combat::wrap_mrad(goal - ws.yaw);
                            ws.yaw = combat::wrap_mrad(ws.yaw + diff.clamp(-ws.turret_yaw_speed, ws.turret_yaw_speed));
                            aimed = aimed && combat::wrap_mrad(desired - ws.yaw).abs() <= ws.firing_tolerance;
                        } else {
                            ws.yaw = desired;
                        }
                        if ws.forward_arc_mrad > 0 && my_heading_init {
                            let arc_err = combat::wrap_mrad(desired - my_heading).abs();
                            if arc_err > ws.forward_arc_mrad {
                                aimed = false;
                            }
                        }
                        if (my_breakoff > 0 && my_bomber && !t_air) || (bomber_plain_move_hold && !t_air) {
                            aimed = false;
                        }
                    }
                }
                // Phase 151 (rules 28): a mobile unit's idle turret returns to rest (the hull
                // heading) at its `TurretYawSpeed` once it has not fired for
                // `TURRET_REST_HOLD_TICKS`, turning with the hull; structure turrets hold their
                // last heading (FA `weapon.lua`: `SetResetPoseTime(9999999)` for STRUCTURE).
                if !tracking && my_heading_init && !role.is_structure() {
                    let tick = self.tick;
                    let me = self.units.get_mut(&id).unwrap();
                    if me.last_shot.is_none_or(|(_, t)| t + TURRET_REST_HOLD_TICKS <= tick) {
                        let ws = &mut me.weapons[wi];
                        let rel = combat::wrap_mrad(ws.yaw - my_heading);
                        let step = if ws.turret_yaw_speed > 0 {
                            rel.clamp(-ws.turret_yaw_speed, ws.turret_yaw_speed)
                        } else {
                            rel
                        };
                        ws.yaw = combat::wrap_mrad(my_heading + rel - step);
                    }
                }
                // Phase 193 (rules 35): FA `WeaponUnpacks` (`defaultweapons.lua`): a weapon with
                // a target in its range band unpacks for `unpack_ticks` before it can fire
                // (`WeaponUnpackLocksMotion` holds the unit still from the first unpack tick);
                // without a target it waits `WeaponRepackTimeout`, then packs up as long.
                if self.units[&id].weapons[wi].fire.unpacks {
                    let ws = &self.units[&id].weapons[wi];
                    let engaged = tinfo.is_some_and(|(tid, tp, tr, _, t_air, _, _)| {
                        let d2 = dist_sq(pos, tp);
                        let reach = (isqrt(ws.range_sq) + tr) as i128;
                        let min = ws.fire.min_range as i128;
                        ((t_air && ws.anti_air) || (!t_air && ws.anti_surface))
                            && self.units.get(&tid).is_some_and(|t| t.alive)
                            && d2 <= reach * reach
                            && d2 >= min * min
                    });
                    let ws = &mut self.units.get_mut(&id).unwrap().weapons[wi];
                    let full = ws.fire.unpack_ticks + 1;
                    if engaged {
                        ws.idle_unpacked = 0;
                        ws.unpacked = (ws.unpacked + 1).min(full);
                    } else if ws.unpacked > 0 {
                        ws.idle_unpacked = ws.idle_unpacked.saturating_add(1);
                        if ws.idle_unpacked > ws.fire.repack_wait {
                            ws.unpacked -= 1;
                        }
                    }
                }
                let mut w = self.units[&id].weapons[wi].clone();
                // Phase 97: a weapon with cooldown `reset` fires every `reset` ticks (the
                // cooldown runs down and the weapon fires in the same tick).
                if w.cooldown > 0 {
                    w.cooldown -= 1;
                    self.units.get_mut(&id).unwrap().weapons[wi].cooldown = w.cooldown;
                    if w.cooldown > 0 {
                        continue;
                    }
                }
                // Phase 259 (rules 44): the rest of a bomb string falls on its salvo timing.
                if w.fire.bomb.is_some() && w.shot_idx > 0 {
                    self.bomb_salvo_next(id, wi, &w);
                    continue;
                }
                if w.energy_debt > 0 {
                    continue;
                }
                let Some((tid, tp, tr, t_alt, t_air, t_height, t_vel)) = tinfo else {
                    continue;
                };
                let min_sq = (w.fire.min_range as i128) * (w.fire.min_range as i128);
                if (t_air && !w.anti_air)
                    || (!t_air && !w.anti_surface)
                    || !aimed
                    || (w.naval_only && !t_naval)
                    || (w.sub_only && !t_sub)
                    || (w.fire.unpacks && w.unpacked <= w.fire.unpack_ticks)
                    || (min_sq > 0 && dist_sq(pos, tp) < min_sq)
                {
                    continue;
                }
                // Phase 259 (rules 44): a bomb string leaves only when its middle bomb will land
                // on the target (FA `NeedToComputeBombDrop` / `BombDropThreshold`).
                let bomb_drop = match w.fire.bomb.filter(|_| !t_air) {
                    Some(b) => {
                        let (vel, my_alt) = self.units.get(&id).map_or(((0, 0), 0), |u| (u.vel, u.altitude));
                        let Some(d) = self.bomb_release(pos, vel, my_alt, &w, tp, t_vel, tr, b) else {
                            continue;
                        };
                        Some(d)
                    }
                    None => None,
                };
                let alive = self.units.get(&tid).is_some_and(|t| t.alive);
                let reach = isqrt(w.range_sq) + tr;
                let reach_sq = if bomb_drop.is_some() { i128::MAX } else { (reach as i128) * (reach as i128) };
                if combat::can_fire(0, alive, Some(reach_sq), dist_sq(pos, tp), Some(w.damage)) {
                    if !self.try_pay_scrap_ammo(id) {
                        continue;
                    }
                    let tick = self.tick;
                    let yaw_mrad = w.yaw;
                    // Phase 97: the next event of the fire cycle (salvo / rack timing); all
                    // projectiles of one event land as one hit.
                    let (shots, mut next_cd, next_idx) = w.burst_next();
                    // Phase 126: over-capacity network slows drone fire rate (default 50 % => 2x cd).
                    if self.units[&id].lay.field.overcap {
                        let rof_pct = self.field_rule(army).map(|r| r.overcap_rof_pct).unwrap_or(50).max(1);
                        next_cd = ((i64::from(next_cd) * 100 + rof_pct - 1) / rof_pct).max(1) as u32;
                    }
                    w.damage *= shots;
                    // Phase 126: Prism Drone same-target beam damage ramp-up.
                    let (beam_ramp, chain_arc) = self
                        .catalog
                        .get(&self.units[&id].type_id)
                        .map(|t| (t.ext.layer.field.beam_ramp, t.ext.layer.field.chain_arc))
                        .unwrap_or((None, None));
                    if let Some((max_bonus_pct, ramp_ticks)) = beam_ramp {
                        let me = self.units.get_mut(&id).unwrap();
                        if me.lay.field.ramp_target == Some(tid) {
                            let step = next_cd.min(u32::from(u16::MAX)) as u16;
                            me.lay.field.ramp_ticks = me
                                .lay
                                .field
                                .ramp_ticks
                                .saturating_add(step)
                                .min(ramp_ticks.min(u32::from(u16::MAX)) as u16);
                        } else {
                            me.lay.field.ramp_target = Some(tid);
                            me.lay.field.ramp_ticks = 0;
                        }
                        let bonus = max_bonus_pct * i64::from(me.lay.field.ramp_ticks) / i64::from(ramp_ticks.max(1));
                        w.damage = w.damage * (100 + bonus) / 100;
                    }
                    let debt = if next_idx == 0 && w.energy_required > 0 {
                        AdjState::scale_weapon_energy(w.energy_required, self.units[&id].adj.energy_weapon_ppm)
                    } else {
                        0
                    };
                    {
                        let me = self.units.get_mut(&id).unwrap();
                        me.weapons[wi].cooldown = next_cd;
                        me.weapons[wi].shot_idx = next_idx;
                        if debt > 0 {
                            me.weapons[wi].energy_debt = debt;
                        }
                        me.last_shot = Some((tid, tick));
                        me.last_shot_slot = w.bp_slot;
                        me.turret_yaw_mrad = yaw_mrad;
                    }
                    if debt > 0 {
                        self.weapon_charge_active = true;
                    }
                    self.shots_fired += 1;
                    self.emit_event(SimEvent::WeaponFired {
                        from: (pos.0, pos.1, alt + SCALE),
                        to: (tp.0, tp.1, t_alt + SCALE / 2),
                        army,
                        heavy: w.splash_radius > 0 || w.damage >= 100 * SCALE,
                        anti_air: t_air,
                    });
                    let stun = w.stun.or_else(|| {
                        w.emp
                            .then(|| {
                                self.catalog
                                    .get(&self.units[&id].type_id)
                                    .and_then(|t| t.ext.stun)
                                    .filter(|s| s.2)
                                    .map(|s| (s.0, s.1))
                            })
                            .flatten()
                    });
                    // SEB-46: `OnFire` stun buffs (the Chrono Dampener) go off around
                    // the firer itself, not at the impact.
                    if let Some((ticks, radius)) = w.fire.stun_on_fire {
                        self.apply_stun_tiers(army, pos, radius, ticks, w.fire.stun_tiers, w.fire.stun_disallow);
                    }
                    if w.kamikaze {
                        // Phase 33: detonate in place — damage enemies around, then die.
                        self.splash_damage(
                            army,
                            pos,
                            w.splash_radius.max(SCALE),
                            w.damage,
                            Some(id),
                            false,
                            &shield_ids,
                        );
                        self.units.get_mut(&id).unwrap().hp = 0;
                        let layer = self.impact_layer(army, pos, false, &shield_ids);
                        self.emit_event(SimEvent::Explosion {
                            pos: (pos.0, pos.1, SCALE / 2),
                            radius: w.splash_radius.max(2 * SCALE),
                            is_nuke: false,
                            army,
                            kind: if w.emp { DamageKind::Emp } else { DamageKind::Normal },
                            layer,
                        });
                        break;
                    }
                    if let Some(drop) = bomb_drop {
                        self.spawn_bomb(id, army, pos, drop, &w);
                        self.tag_bomb(id, &w, stun);
                    } else if t_air && w.aa_projectile() {
                        // Rules 52: a real projectile at the weapon's speed, aimed at a led
                        // point (tracking missiles home); it can miss an aircraft that turns.
                        let muzzle = (
                            pos.0,
                            pos.1,
                            self.terrain.height_at(pos.0, pos.1) + alt + (my_height * 3 / 4).max(SCALE / 2),
                        );
                        self.spawn_aa_shell(id, army, muzzle, tid, tp, t_alt, t_height, t_vel, &w);
                    } else if w.splash_radius > 0 {
                        self.launch_area_shell(id, army, pos, tp, &w, t_vel, t_air, tid);
                        if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
                            // Phase 55: renderers resolve the shell look from its shooter.
                            p.shooter = id;
                            p.weapon_slot = w.bp_slot;
                            p.is_torpedo = w.torpedo;
                            p.shell.stun_tiers = w.fire.stun_tiers;
                            p.shell.stun_disallow = w.fire.stun_disallow;
                            if let Some((ticks, radius)) = stun {
                                p.stun_ticks = ticks;
                                p.stun_radius = radius;
                            }
                            if self.salvage_active {
                                p.wreck_mass = self
                                    .catalog
                                    .get(&self.units[&id].type_id)
                                    .map(|t| t.ext.salv.wreck_bomb_mass)
                                    .unwrap_or(0);
                            }
                        }
                    } else if t_air {
                        // Beams and weapons with no projectile speed stay hitscan.
                        self.apply_shield_and_damage(tid, w.damage, army, Some(id), &shield_ids);
                    } else {
                        // Phase 29: surface direct fire from the muzzle to the target's centre.
                        let muzzle = (
                            pos.0,
                            pos.1,
                            self.terrain.height_at(pos.0, pos.1) + alt + (my_height * 3 / 4).max(SCALE / 2),
                        );
                        let centre =
                            |p: (i64, i64)| (p.0, p.1, self.terrain.height_at(p.0, p.1) + t_alt + t_height / 2);
                        if w.beam {
                            // Instant beam: the terrain between muzzle and target soaks the shot.
                            let aim = centre(tp);
                            match self.terrain.segment_hit(muzzle, aim, LOF_CLEARANCE, SCALE, tr + SCALE) {
                                Some(_) => {}
                                None => {
                                    self.apply_shield_and_damage(tid, w.damage, army, Some(id), &shield_ids);
                                    if w.damage > 0 {
                                        // SEB-10: the beam impact churns its immediate spot.
                                        self.destroy_props_in_radius(tp, w.splash_radius);
                                    }
                                    if let Some((ticks, radius)) = stun {
                                        self.apply_stun_tiers(
                                            army,
                                            tp,
                                            radius,
                                            ticks,
                                            w.fire.stun_tiers,
                                            w.fire.stun_disallow,
                                        );
                                    }
                                    // Phase 126: chain lightning / Conduit arc lattice bounces.
                                    if let Some((extra_targets, chain_r, chain_stun)) = chain_arc {
                                        if chain_stun > 0 {
                                            self.apply_stun(army, tp, SCALE, chain_stun);
                                        }
                                        let cr2 = (chain_r as i128) * (chain_r as i128);
                                        let mut hops: Vec<(i128, UnitId, (i64, i64))> = self
                                            .units
                                            .values()
                                            .filter(|e| {
                                                e.alive
                                                    && e.id != tid
                                                    && e.domain != NavDomain::Air
                                                    && e.carried_by.is_none()
                                                    && !self.are_allies(army, e.army)
                                                    && e.targetable_by(army)
                                            })
                                            .filter_map(|e| {
                                                let d2 = dist_sq(tp, (e.pos.x, e.pos.y));
                                                (d2 <= cr2).then_some((d2, e.id, (e.pos.x, e.pos.y)))
                                            })
                                            .collect();
                                        hops.sort_unstable_by_key(|&(d2, uid, _)| (d2, uid));
                                        for &(_, hid, hpos) in hops.iter().take(extra_targets as usize) {
                                            self.apply_shield_and_damage(hid, w.damage, army, Some(id), &shield_ids);
                                            if chain_stun > 0 {
                                                self.apply_stun(army, hpos, SCALE, chain_stun);
                                            }
                                            self.emit_event(SimEvent::WeaponFired {
                                                from: (tp.0, tp.1, t_alt + SCALE / 2),
                                                to: (hpos.0, hpos.1, SCALE / 2),
                                                army,
                                                heavy: false,
                                                anti_air: false,
                                            });
                                        }
                                    }
                                }
                            }
                        } else {
                            // Projectile: lead the target by its last-tick velocity.
                            let spd = w.muzzle_velocity.max(SCALE / 2);
                            let mut aim2 = tp;
                            if w.lead_target && t_vel != (0, 0) {
                                for _ in 0..2 {
                                    let t = isqrt(dist_sq(pos, aim2)) / spd;
                                    aim2 = self.clamp_to_map(tp.0 + t_vel.0 * t, tp.1 + t_vel.1 * t);
                                }
                            }
                            self.spawn_direct_projectile(army, id, muzzle, centre(aim2), spd, w.damage);
                            if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
                                p.weapon_slot = w.bp_slot;
                                p.is_torpedo = w.torpedo;
                            }
                            if let Some((ticks, radius)) = stun
                                && let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1))
                            {
                                p.stun_ticks = ticks;
                                p.stun_radius = radius;
                                p.shell.stun_tiers = w.fire.stun_tiers;
                                p.shell.stun_disallow = w.fire.stun_disallow;
                            }
                        }
                    }
                }
            }
            // SEB-5: face the target while a slaved weapon cannot bear (FA: the unit
            // "reorients its position before firing"). Only a stationary mobile turns in
            // place — a moving unit's heading belongs to its orders (stern and side guns
            // bear while passing or fleeing). The turn heads straight at the target, so a
            // forward slaved weapon converges to bearing; an idle unit turns to fight even
            // when a stern gun already bears.
            if face_blocked
                && my_heading_init
                && let Some((_, tp, _, _, _, _, _)) = tinfo
            {
                let want = combat::atan2_mrad(tp.0 - pos.0, tp.1 - pos.1);
                let turn = self
                    .units
                    .get(&id)
                    .filter(|u| u.speed > 0 && !u.moving && u.cur_speed == 0)
                    .map(|u| u.motion.turn_rate_mrad)
                    .unwrap_or(0);
                if turn > 0 {
                    let me = self.units.get_mut(&id).unwrap();
                    let diff = combat::wrap_mrad(want - me.heading_mrad);
                    me.heading_mrad = combat::wrap_mrad(me.heading_mrad + diff.clamp(-turn, turn));
                }
            }
        }
    }

    /// Phase 35: every ready weapon of `id` in range of ground point `g` fires at it.
    fn fire_at_ground(&mut self, id: UnitId, g: (i64, i64), shield_ids: &[UnitId]) {
        let Some((army, pos, alt, height)) =
            self.units.get(&id).map(|u| (u.army, (u.pos.x, u.pos.y), u.altitude, u.height))
        else {
            return;
        };
        let _ = shield_ids;
        // SEB-5: ground fire respects firing arcs like target fire; the point's
        // body-relative bearing gates the body arcs and the turret arc.
        let (my_heading, my_heading_init) =
            self.units.get(&id).map(|u| (u.heading_mrad, u.heading_init)).unwrap_or((0, false));
        let rel = combat::wrap_mrad(combat::atan2_mrad(g.0 - pos.0, g.1 - pos.1) - my_heading);
        let mut face_blocked = false;
        let n = self.units[&id].weapons.len();
        for wi in 0..n {
            // Phase 193 (rules 35): ground fire unpacks like target fire (FA
            // `defaultweapons.lua`) and respects `MinRadius`.
            let d2 = dist_sq(pos, g);
            let min_sq = {
                let m = self.units[&id].weapons[wi].fire.min_range as i128;
                m * m
            };
            if self.units[&id].weapons[wi].fire.unpacks {
                let ws = &mut self.units.get_mut(&id).unwrap().weapons[wi];
                let full = ws.fire.unpack_ticks + 1;
                if ws.anti_surface && d2 <= ws.range_sq && d2 >= min_sq {
                    ws.idle_unpacked = 0;
                    ws.unpacked = (ws.unpacked + 1).min(full);
                } else if ws.unpacked > 0 {
                    ws.idle_unpacked = ws.idle_unpacked.saturating_add(1);
                    if ws.idle_unpacked > ws.fire.repack_wait {
                        ws.unpacked -= 1;
                    }
                }
            }
            let mut w = self.units[&id].weapons[wi].clone();
            if w.cooldown > 0 {
                w.cooldown -= 1;
                self.units.get_mut(&id).unwrap().weapons[wi].cooldown = w.cooldown;
                if w.cooldown > 0 {
                    continue;
                }
            }
            // Phase 259 (rules 44): bombs on the ground point fall like bombs on a unit.
            if w.fire.bomb.is_some() && w.shot_idx > 0 {
                self.bomb_salvo_next(id, wi, &w);
                continue;
            }
            let bomb_drop = match w.fire.bomb {
                Some(b) => {
                    let vel = self.units.get(&id).map_or((0, 0), |u| u.vel);
                    let Some(d) = self.bomb_release(pos, vel, alt, &w, g, (0, 0), 0, b) else {
                        continue;
                    };
                    Some(d)
                }
                None => None,
            };
            // SEB-5: the turret covers its arc (within firing tolerance past the edge),
            // like the clamped slew plus aim check of target fire.
            let arc_blocked = my_heading_init
                && ((w.has_body_arc() && !w.body_arc_allows(rel))
                    || (w.turret_yaw_speed > 0
                        && w.turret_range_mrad > 0
                        && combat::wrap_mrad(rel - w.turret_arc_center()).abs()
                            > w.turret_range_mrad + w.firing_tolerance));
            if my_heading_init
                && ((w.slave_to_body && !w.slave_allows(rel))
                    || (w.turret_yaw_speed > 0
                        && w.turret_range_mrad > 0
                        && combat::wrap_mrad(rel - w.turret_arc_center()).abs()
                            > w.turret_range_mrad + w.firing_tolerance))
            {
                face_blocked = true;
            }
            if w.energy_debt > 0
                || !w.anti_surface
                || w.kamikaze
                || w.naval_only
                || (d2 > w.range_sq && bomb_drop.is_none())
                || (min_sq > 0 && d2 < min_sq)
                || (w.fire.unpacks && w.unpacked <= w.fire.unpack_ticks)
                || arc_blocked
            {
                continue;
            }
            let tick = self.tick;
            let (shots, next_cd, next_idx) = w.burst_next();
            w.damage *= shots;
            let debt = if next_idx == 0 && w.energy_required > 0 {
                AdjState::scale_weapon_energy(w.energy_required, self.units[&id].adj.energy_weapon_ppm)
            } else {
                0
            };
            {
                let me = self.units.get_mut(&id).unwrap();
                me.weapons[wi].cooldown = next_cd;
                me.weapons[wi].shot_idx = next_idx;
                if debt > 0 {
                    me.weapons[wi].energy_debt = debt;
                }
                me.weapons[wi].yaw = combat::atan2_mrad(g.0 - pos.0, g.1 - pos.1);
                me.turret_yaw_mrad = me.weapons[wi].yaw;
                me.last_shot = Some((0, tick));
                me.last_shot_slot = w.bp_slot;
            }
            if debt > 0 {
                self.weapon_charge_active = true;
            }
            self.shots_fired += 1;
            let gz = self.terrain.height_at(g.0, g.1);
            self.emit_event(SimEvent::WeaponFired {
                from: (pos.0, pos.1, alt + SCALE),
                to: (g.0, g.1, gz),
                army,
                heavy: w.splash_radius > 0,
                anti_air: false,
            });
            if let Some(drop) = bomb_drop {
                self.spawn_bomb(id, army, pos, drop, &w);
                self.tag_bomb(id, &w, w.stun);
            } else if w.splash_radius > 0 {
                self.launch_area_shell(id, army, pos, g, &w, (0, 0), false, 0);
                if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
                    p.shooter = id;
                    p.weapon_slot = w.bp_slot;
                    p.is_torpedo = w.torpedo;
                }
            } else if !w.beam {
                let muzzle =
                    (pos.0, pos.1, self.terrain.height_at(pos.0, pos.1) + alt + (height * 3 / 4).max(SCALE / 2));
                self.spawn_direct_projectile(
                    army,
                    id,
                    muzzle,
                    (g.0, g.1, gz),
                    w.muzzle_velocity.max(SCALE / 2),
                    w.damage,
                );
                if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
                    p.weapon_slot = w.bp_slot;
                    p.is_torpedo = w.torpedo;
                }
            }
        }
        // SEB-5: face the ground point while a slaved weapon cannot bear (as for
        // target fire above).
        if face_blocked && my_heading_init {
            let want = combat::atan2_mrad(g.0 - pos.0, g.1 - pos.1);
            let turn = self
                .units
                .get(&id)
                .filter(|u| u.speed > 0 && !u.moving && u.cur_speed == 0)
                .map(|u| u.motion.turn_rate_mrad)
                .unwrap_or(0);
            if turn > 0 {
                let me = self.units.get_mut(&id).unwrap();
                let diff = combat::wrap_mrad(want - me.heading_mrad);
                me.heading_mrad = combat::wrap_mrad(me.heading_mrad + diff.clamp(-turn, turn));
            }
        }
    }

    /// Phase 29 / 193: launches area weapon `w`'s shell from `pos` at `tp` (target velocity
    /// `t_vel` per tick, `homing` the target unit for tracking missiles). Phase 193 (rules 35):
    /// FA artillery flies the engine's ballistic arc ([`artillery_flight`]), leads a moving
    /// target by its flight time (`LeadTarget`), lands inside the `FiringRandomness` disc and
    /// may split into fragments; tactical missiles fly their projectile's speed profile, track
    /// their target and can be intercepted. Other area weapons keep the Phase 29 shell.
    #[allow(clippy::too_many_arguments)]
    fn launch_area_shell(
        &mut self,
        shooter: UnitId,
        army: ArmyId,
        pos: (i64, i64),
        tp: (i64, i64),
        w: &WeaponState,
        t_vel: (i64, i64),
        t_air: bool,
        homing: UnitId,
    ) {
        let spd = if w.muzzle_velocity > 0 { w.muzzle_velocity } else { 14 * SCALE / TICK_HZ as i64 };
        let mut target = tp;
        let mut plan: Option<(u32, i64)> = None;
        let mut extra = ShellExtra::default();
        let mut class = ShellClass::Plain;
        if let Some(a) = w.fire.arty.filter(|_| !t_air) {
            let h0 = self.terrain.height_at(pos.0, pos.1);
            let flight = |s: &Self, p: (i64, i64)| {
                artillery_flight(&a, isqrt(dist_sq(pos, p)), s.terrain.height_at(p.0, p.1) - h0)
            };
            let mut f = flight(self, target);
            if w.lead_target && t_vel != (0, 0) {
                for _ in 0..2 {
                    let t = i64::from(f.0);
                    target = self.clamp_to_map(tp.0 + t_vel.0 * t, tp.1 + t_vel.1 * t);
                    f = flight(self, target);
                }
            }
            let mut rng = shot_rng(self.seed, self.next_projectile_id);
            let d = isqrt(dist_sq(pos, target));
            let r = (a.randomness_milli as i128 * d as i128 / 12_000) as i64;
            if r > 0 && !self.bench_exact_aim {
                let (ox, oy) = rand_in_disc(&mut rng, r);
                target = self.clamp_to_map(target.0 + ox, target.1 + oy);
                f = flight(self, target);
            }
            plan = Some(f);
            extra.fragments = a.fragments;
            extra.fragment_center = a.fragment_center;
            extra.fragment_ring = a.fragment_ring;
            extra.fragment_seed = splitmix(&mut rng);
        } else if let Some(m) = w.fire.missile.filter(|_| !t_air) {
            class = ShellClass::Missile;
            let d = isqrt(dist_sq(pos, target));
            // Tactical missiles climb and dive: about 5 / 4 of the ground distance.
            plan = Some((missile_flight_ticks(&m, d * 5 / 4), (d * 3 / 10).clamp(6 * SCALE, 25 * SCALE)));
            if m.tracking {
                extra.homing = homing;
            }
        }
        self.spawn_projectile_full(
            army,
            Vec2 { x: pos.0, y: pos.1 },
            Vec2 { x: target.0, y: target.1 },
            spd,
            w.damage,
            w.splash_radius,
            class,
            t_air,
        );
        if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
            p.shooter = shooter;
            p.shell = extra;
            if let Some((ticks, apex)) = plan {
                let d = isqrt(dist_sq(pos, target));
                p.total_ticks = ticks.max(1);
                p.arc_height = apex.max(SCALE / 2);
                // Only the end of the flight may stop it (the speed is the arrival radius).
                p.speed = (d / i64::from(ticks.max(1)) / 2).max(1);
            }
        }
    }

    /// Phase 259 (rules 44): where a bomb released now from `pos` (bomber velocity `vel` per
    /// tick, `alt` above the ground) would land, if the string it starts falls on the target
    /// at `tp` (velocity `t_vel`, radius `tr`): the middle bomb of the string, released
    /// `last_offset / 2` ticks later, must land within the threshold (+ `tr`) of where the
    /// target will be then (led by its velocity when the weapon leads). `None` = not yet.
    #[allow(clippy::too_many_arguments)]
    fn bomb_release(
        &self,
        pos: (i64, i64),
        vel: (i64, i64),
        alt: i64,
        w: &WeaponState,
        tp: (i64, i64),
        t_vel: (i64, i64),
        tr: i64,
        b: BombSpec,
    ) -> Option<BombDrop> {
        // Balance-parity bench (a held bomber, cycle × damage): the string falls on the target.
        if self.bench_exact_aim {
            let (fall, _, height) = self.bomb_fall(pos, (0, 0), alt);
            return Some(BombDrop { land: tp, fall, height });
        }
        if vel == (0, 0) {
            return None;
        }
        let (fall, land, h) = self.bomb_fall(pos, vel, alt);
        // Twice the time to the middle bomb's landing (an even string's middle falls between
        // two bombs, half a salvo gap after the earlier one).
        let t2 = 2 * i64::from(fall) + i64::from(w.burst.last_offset());
        let middle = (pos.0 + vel.0 * t2 / 2, pos.1 + vel.1 * t2 / 2);
        let aim = if w.lead_target { (tp.0 + t_vel.0 * t2 / 2, tp.1 + t_vel.1 * t2 / 2) } else { tp };
        let tol = (b.threshold + tr) as i128;
        let now = dist_sq(middle, aim);
        // Inside the window, the tick the string lands closest (the next tick would be closer:
        // wait for it).
        let next = dist_sq((middle.0 + vel.0, middle.1 + vel.1), (aim.0 + t_vel.0, aim.1 + t_vel.1));
        (now <= tol * tol && next >= now).then_some(BombDrop { land, fall, height: h })
    }

    /// Phase 259: fall of a bomb leaving `pos` at `vel` (per tick) `alt` above the ground:
    /// `(ticks, landing point, drop height)`; the height runs from the bomber down to the
    /// ground where it lands (two passes for the slope).
    fn bomb_fall(&self, pos: (i64, i64), vel: (i64, i64), alt: i64) -> (u32, (i64, i64), i64) {
        let top = self.terrain.height_at(pos.0, pos.1) + alt.max(0);
        let mut h = alt.max(SCALE);
        let mut fall = bomb_fall_ticks(h);
        for _ in 0..2 {
            let t = i64::from(fall);
            let land = self.clamp_to_map(pos.0 + vel.0 * t, pos.1 + vel.1 * t);
            h = (top - self.terrain.height_at(land.0, land.1)).max(SCALE);
            fall = bomb_fall_ticks(h);
        }
        let t = i64::from(fall);
        (fall, self.clamp_to_map(pos.0 + vel.0 * t, pos.1 + vel.1 * t), h)
    }

    /// Phase 259: a falling bomb of weapon `w` from the bomber at `pos`: it flies its ground
    /// line at the bomber's speed for the fall time and bursts like a shell (splash damage,
    /// explosion event) where it lands.
    fn spawn_bomb(&mut self, shooter: UnitId, army: ArmyId, pos: (i64, i64), d: BombDrop, w: &WeaponState) {
        self.spawn_projectile_full(
            army,
            Vec2 { x: pos.0, y: pos.1 },
            Vec2 { x: d.land.0, y: d.land.1 },
            SCALE,
            w.damage,
            w.splash_radius,
            ShellClass::Plain,
            false,
        );
        if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
            p.shooter = shooter;
            p.total_ticks = d.fall.max(1);
            p.arc_height = 0;
            p.drop_alt = d.height;
            p.speed = (isqrt(dist_sq(pos, d.land)) / i64::from(d.fall.max(1))).max(1);
            p.is_torpedo = w.torpedo;
        }
    }

    /// Phase 259: the shell record of a bomb just spawned (as [`Self::launch_area_shell`]'s
    /// callers tag theirs): shooter look, stun, scrap wreck.
    fn tag_bomb(&mut self, id: UnitId, w: &WeaponState, stun: Option<(u32, i64)>) {
        let wreck = if self.salvage_active {
            self.units.get(&id).and_then(|u| self.catalog.get(&u.type_id)).map_or(0, |t| t.ext.salv.wreck_bomb_mass)
        } else {
            0
        };
        if let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) {
            p.weapon_slot = w.bp_slot;
            p.shell.stun_tiers = w.fire.stun_tiers;
            p.shell.stun_disallow = w.fire.stun_disallow;
            if let Some((ticks, radius)) = stun {
                p.stun_ticks = ticks;
                p.stun_radius = radius;
            }
            p.wreck_mass = wreck;
        }
    }

    /// Phase 259 (rules 44): the next bomb of a string under way (`w.shot_idx > 0`): it
    /// leaves now along the bomber's track, target or not.
    fn bomb_salvo_next(&mut self, id: UnitId, wi: usize, w: &WeaponState) {
        let Some((army, pos, vel, alt, last)) =
            self.units.get(&id).map(|u| (u.army, (u.pos.x, u.pos.y), u.vel, u.altitude, u.last_shot))
        else {
            return;
        };
        if !self.try_pay_scrap_ammo(id) {
            return;
        }
        let (shots, next_cd, next_idx) = w.burst_next();
        let tick = self.tick;
        {
            let me = self.units.get_mut(&id).unwrap();
            me.weapons[wi].cooldown = next_cd;
            me.weapons[wi].shot_idx = next_idx;
            me.last_shot = Some((last.map_or(0, |l| l.0), tick));
            me.last_shot_slot = w.bp_slot;
        }
        self.shots_fired += 1;
        let (fall, mut land, height) = self.bomb_fall(pos, vel, alt);
        if self.bench_exact_aim
            && let Some(t) = last.and_then(|l| self.units.get(&l.0))
        {
            land = (t.pos.x, t.pos.y);
        }
        let gz = self.terrain.height_at(land.0, land.1);
        self.emit_event(SimEvent::WeaponFired {
            from: (pos.0, pos.1, alt + SCALE),
            to: (land.0, land.1, gz),
            army,
            heavy: true,
            anti_air: false,
        });
        let mut wd = w.clone();
        wd.damage *= shots;
        self.spawn_bomb(id, army, pos, BombDrop { land, fall, height }, &wd);
        let stun = w.stun;
        self.tag_bomb(id, &wd, stun);
    }

    /// Phase 193: the impact points of an exploding shell — its target, or its fragments.
    fn impact_points(p: &Projectile) -> Vec<(i64, i64)> {
        let c = (p.target.x, p.target.y);
        let n = p.shell.fragments as i64;
        if n <= 1 || p.shell.fragment_ring <= 0 {
            return vec![c];
        }
        let mut rng = p.shell.fragment_seed;
        let mut out = Vec::with_capacity(n as usize);
        let ring_n = if p.shell.fragment_center {
            out.push(c);
            n - 1
        } else {
            n
        };
        // A random base direction (ppm), then evenly spaced with jitter (FA: `angleVariation`).
        let (mut bx, mut by) = (0i64, 0i64);
        for _ in 0..16 {
            (bx, by) = rand_in_disc(&mut rng, 1_000_000);
            if bx * bx + by * by > 10_000_000_000 {
                break;
            }
        }
        if bx == 0 && by == 0 {
            bx = 1_000_000;
        }
        let len = isqrt(i128::from(bx) * i128::from(bx) + i128::from(by) * i128::from(by)).max(1);
        let (bx, by) = (bx * 1_000_000 / len, by * 1_000_000 / len);
        // cos / sin of 2π / ring_n (ppm) for 3–6 fragments on the ring.
        let (cs, sn) = match ring_n {
            3 => (-500_000, 866_025),
            4 => (0, 1_000_000),
            5 => (309_017, 951_057),
            _ => (500_000, 866_025),
        };
        let (mut dx, mut dy) = (bx, by);
        for _ in 0..ring_n {
            let jit = (splitmix(&mut rng) % 600_001) as i64 - 300_000;
            let (jx, jy) = (dx - dy * jit / 1_000_000, dy + dx * jit / 1_000_000);
            let jl = isqrt(i128::from(jx) * i128::from(jx) + i128::from(jy) * i128::from(jy)).max(1);
            let r = p.shell.fragment_ring;
            out.push((c.0 + jx * r / jl, c.1 + jy * r / jl));
            (dx, dy) = ((dx * cs - dy * sn) / 1_000_000, (dx * sn + dy * cs) / 1_000_000);
        }
        out
    }

    /// Phase 29: a straight-flying direct-fire shell from `start` to `target` (3-D, milli).
    fn spawn_direct_projectile(
        &mut self,
        army: ArmyId,
        shooter: UnitId,
        start: (i64, i64, i64),
        target: (i64, i64, i64),
        speed: i64,
        damage: i64,
    ) {
        let id = self.next_projectile_id;
        self.next_projectile_id += 1;
        let (dx, dy, dz) = ((target.0 - start.0) as i128, (target.1 - start.1) as i128, (target.2 - start.2) as i128);
        let d = isqrt(dx * dx + dy * dy + dz * dz).max(1);
        let spd = speed.max(1);
        let total_ticks = ((d + spd - 1) / spd).clamp(1, 120) as u32;
        self.projectiles.insert(
            id,
            Projectile {
                id,
                army,
                start: Vec2 { x: start.0, y: start.1 },
                pos: Vec2 { x: start.0, y: start.1 },
                target: Vec2 { x: target.0, y: target.1 },
                speed,
                damage,
                splash_radius: 0,
                arc_height: 0,
                ticks_lived: 0,
                total_ticks,
                class: ShellClass::Plain,
                target_air: false,
                direct: true,
                shooter,
                z: start.2,
                start_z: start.2,
                target_z: target.2,
                stun_ticks: 0,
                stun_radius: 0,
                emp_shield_break: false,
                wreck_mass: 0,
                kind: DamageKind::Normal,
                outer: (0, 0),
                shell: ShellExtra::default(),
                weapon_slot: NO_BP_SLOT,
                drop_alt: 0,
                is_torpedo: false,
            },
        );
    }

    /// Rules 52: fires an anti-air projectile of `w` from `muzzle` at aircraft `tid` (at `tp`,
    /// `t_alt` above the ground, `t_vel` per tick). A gun leads the aircraft by its last-tick
    /// velocity (when the weapon leads) and flies straight on past the aim point to the end of
    /// its range; a tracking missile starts toward the aim point and steers after `tid` at
    /// the projectile's `TurnRate`.
    #[allow(clippy::too_many_arguments)]
    fn spawn_aa_shell(
        &mut self,
        shooter: UnitId,
        army: ArmyId,
        muzzle: (i64, i64, i64),
        tid: UnitId,
        tp: (i64, i64),
        t_alt: i64,
        t_height: i64,
        t_vel: (i64, i64),
        w: &WeaponState,
    ) {
        let (v0, accel, vmax, tracking) = match w.fire.aa_flight {
            Some(f) => (
                (f.v0 / TICK_HZ as i64).max(SCALE / 2),
                f.accel / (TICK_HZ * TICK_HZ) as i64,
                (f.vmax / TICK_HZ as i64).max(SCALE / 2),
                f.tracking,
            ),
            None => (w.muzzle_velocity.max(SCALE / 2), 0, w.muzzle_velocity.max(SCALE / 2), false),
        };
        let vmax = vmax.max(v0);
        let centre = |s: &Self, p: (i64, i64)| s.terrain.height_at(p.0, p.1) + t_alt + t_height / 2;
        // Lead at the average speed of the flight.
        let sl = if accel > 0 { (v0 + vmax) / 2 } else { v0 }.max(1);
        let mut aim = (tp.0, tp.1, centre(self, tp));
        if w.lead_target && t_vel != (0, 0) {
            // (Each pass closes `1 - v_target / v_shell` of the gap: a fighter at 0.6 of the
            // bullet's speed needs a dozen.)
            for _ in 0..16 {
                let (dx, dy, dz) = ((aim.0 - muzzle.0) as i128, (aim.1 - muzzle.1) as i128, (aim.2 - muzzle.2) as i128);
                let d = isqrt(dx * dx + dy * dy + dz * dz) as i128;
                let p = self.clamp_to_map(
                    tp.0 + (t_vel.0 as i128 * d / sl as i128) as i64,
                    tp.1 + (t_vel.1 as i128 * d / sl as i128) as i64,
                );
                aim = (p.0, p.1, centre(self, p));
            }
        }
        let (dx, dy, dz) = (aim.0 - muzzle.0, aim.1 - muzzle.1, aim.2 - muzzle.2);
        let horiz = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
        let yaw = combat::atan2_mrad(dx, dy);
        let pitch = combat::atan2_mrad(dz, horiz);
        let reach = isqrt(w.range_sq);
        let len = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128) + (dz as i128) * (dz as i128));
        // Flight time: a gun runs on to the end of its range; a missile may chase for twice that.
        let flight_len = if tracking { 2 * reach.max(len) } else { reach.max(len) + SCALE };
        let total = (flight_len / sl + 4).clamp(2, 300) as u32;
        self.spawn_direct_projectile(army, shooter, muzzle, aim, v0, w.damage);
        let Some(p) = self.projectiles.get_mut(&(self.next_projectile_id - 1)) else { return };
        let (cp, sp) = Self::cos_sin_mrad(pitch);
        let (ch, sh) = Self::cos_sin_mrad(yaw);
        let end = (
            muzzle.0 + (flight_len as i128 * cp as i128 * sh as i128 / (SCALE as i128 * SCALE as i128)) as i64,
            muzzle.1 + (flight_len as i128 * cp as i128 * ch as i128 / (SCALE as i128 * SCALE as i128)) as i64,
            muzzle.2 + (flight_len as i128 * sp as i128 / SCALE as i128) as i64,
        );
        p.target = Vec2 { x: end.0, y: end.1 };
        p.target_z = end.2;
        p.total_ticks = total;
        p.target_air = true;
        p.splash_radius = w.splash_radius;
        p.shooter = shooter;
        p.weapon_slot = w.bp_slot;
        p.shell = ShellExtra {
            homing: if tracking { tid } else { 0 },
            aa: true,
            yaw,
            pitch,
            speed: v0,
            accel,
            vmax,
            turn: if tracking { w.fire.aa_turn_mrad.max(1) } else { 0 },
            ..ShellExtra::default()
        };
    }

    /// Rules 52: advances anti-air projectile `pid` one tick: a tracking missile turns toward
    /// its target at its turn rate, the speed ramps to its maximum, and the shot hits the first
    /// enemy aircraft its path passes through (a sphere around the airframe); a shot that
    /// reaches the end of its life, or the ground, is a miss. A hit with area damage bursts
    /// like flak.
    fn step_aa_projectile(&mut self, pid: u32, shield_ids: &[UnitId]) {
        let Some(p) = self.projectiles.get(&pid).cloned() else { return };
        let e = p.shell;
        let a = (p.pos.x, p.pos.y, p.z);
        let (mut yaw, mut pitch) = (e.yaw, e.pitch);
        if e.turn > 0
            && let Some(t) = self.units.get(&e.homing).filter(|t| t.alive && t.carried_by.is_none())
            && t.domain == NavDomain::Air
        {
            let cz = self.terrain.height_at(t.pos.x, t.pos.y) + t.altitude + t.height / 2;
            let (dx, dy, dz) = (t.pos.x - a.0, t.pos.y - a.1, cz - a.2);
            let horiz = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
            yaw = combat::wrap_mrad(yaw + combat::wrap_mrad(combat::atan2_mrad(dx, dy) - yaw).clamp(-e.turn, e.turn));
            pitch = combat::wrap_mrad(
                pitch + combat::wrap_mrad(combat::atan2_mrad(dz, horiz) - pitch).clamp(-e.turn, e.turn),
            );
        }
        let speed = (e.speed + e.accel).min(e.vmax.max(e.speed));
        let (cp, sp) = Self::cos_sin_mrad(pitch);
        let (ch, sh) = Self::cos_sin_mrad(yaw);
        let horiz_v = speed as i128 * cp as i128 / SCALE as i128;
        let b = (
            (a.0 as i128 + horiz_v * sh as i128 / SCALE as i128) as i64,
            (a.1 as i128 + horiz_v * ch as i128 / SCALE as i128) as i64,
            a.2 + (speed as i128 * sp as i128 / SCALE as i128) as i64,
        );
        let (sx, sy, sz) = ((b.0 - a.0) as i128, (b.1 - a.1) as i128, (b.2 - a.2) as i128);
        let seg2 = sx * sx + sy * sy + sz * sz;
        // Enemy aircraft: closest approach of the segment to the airframe's centre, as of this
        // tick (the spatial grid is last tick's, so look a little wider than the segment).
        let team = self.armies.get(p.army as usize).map(|a| a.team).unwrap_or(p.army);
        let mid = ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
        let mut cand: Vec<UnitId> = Vec::new();
        let reach = isqrt(seg2) / 2 + AA_HIT_REACH.max(self.snap_reach.air_hit + SCALE);
        let alliances = self.alliances;
        self.spatial.for_each_in_radius(mid.0, mid.1, reach, |idx| {
            let u = &self.spatial_snap[idx as usize];
            if u.domain == NavDomain::Air
                && u.id != p.shooter
                && is_enemy_with_matrix(alliances.as_ref(), p.army, team, u.army, u.team)
            {
                cand.push(u.id);
            }
        });
        let mut hits: Vec<(i128, UnitId)> = Vec::new();
        for uid in cand {
            let Some(u) = self.units.get(&uid).filter(|u| u.alive && u.carried_by.is_none()) else { continue };
            let cz = self.terrain.height_at(u.pos.x, u.pos.y) + u.altitude + u.height / 2;
            let c = ((u.pos.x - a.0) as i128, (u.pos.y - a.1) as i128, (cz - a.2) as i128);
            let t = if seg2 == 0 { 0 } else { ((c.0 * sx + c.1 * sy + c.2 * sz) * 1000 / seg2).clamp(0, 1000) };
            let q = (c.0 - sx * t / 1000, c.1 - sy * t / 1000, c.2 - sz * t / 1000);
            let r = u.radius.max(u.height / 2).max(AA_HIT_MIN) as i128;
            if q.0 * q.0 + q.1 * q.1 + q.2 * q.2 <= r * r {
                hits.push((t, uid));
            }
        }
        hits.sort_unstable();
        let last = p.ticks_lived + 1 >= p.total_ticks;
        let ground = self.terrain.height_at(b.0, b.1);
        if let Some(&(t, uid)) = hits.first() {
            let at = ((a.0 as i128 + sx * t / 1000) as i64, (a.1 as i128 + sy * t / 1000) as i64);
            let shooter = self.units.contains_key(&p.shooter).then_some(p.shooter);
            if p.splash_radius > 0 {
                // Bursts at the airframe like flak: the area blast of `step_projectiles`.
                let q = self.projectiles.get_mut(&pid).unwrap();
                q.direct = false;
                q.pos = Vec2 { x: at.0, y: at.1 };
                q.target = q.pos;
                q.total_ticks = q.ticks_lived;
                q.shell.aa = false;
                q.shell.homing = 0;
            } else {
                self.projectiles.remove(&pid);
                self.apply_shield_and_damage(uid, p.damage, p.army, shooter, shield_ids);
            }
        } else if last || b.2 < ground {
            self.projectiles.remove(&pid);
        } else {
            let q = self.projectiles.get_mut(&pid).unwrap();
            q.ticks_lived += 1;
            q.pos = Vec2 { x: b.0, y: b.1 };
            q.z = b.2;
            q.shell.yaw = yaw;
            q.shell.pitch = pitch;
            q.shell.speed = speed;
        }
    }

    /// Issue #40: where a direct shell gets to this tick and what lies on its way, read from the
    /// terrain and the spatial snapshot alone. Neither changes while the shells land, so all
    /// shells can be looked at ahead of the first hit (and in parallel).
    fn scan_direct_shell(p: &ShellFlight, w: &ShellWorld) -> ShellScan {
        let tt = p.total_ticks.max(1);
        let t1 = (p.ticks_lived + 1).min(tt);
        let lerp = |a: i64, b: i64| a + ((b - a) as i128 * t1 as i128 / tt as i128) as i64;
        let a = p.pos;
        let b = (lerp(p.start.0, p.target.0), lerp(p.start.1, p.target.1), lerp(p.start.2, p.target.2));
        let last = t1 >= tt;
        let (sx, sy, sz) = ((b.0 - a.0) as i128, (b.1 - a.1) as i128, (b.2 - a.2) as i128);
        let seg2 = sx * sx + sy * sy;
        let seg = isqrt(seg2);

        // Terrain: parameter along the segment in 1/1000ths.
        let skip_start = if p.ticks_lived == 0 { SCALE } else { 0 };
        let skip_end = if last { SCALE * 3 / 2 } else { 0 };
        let ground = w.terrain.segment_hit(a, b, LOF_CLEARANCE, skip_start, skip_end).map(|h| {
            let along = isqrt(dist_sq((a.0, a.1), (h.0, h.1)));
            (along as i128 * 1000 / (seg as i128).max(1), h)
        });

        // Units: closest approach of the segment to each candidate's centre, from the
        // spatial snapshot (positions as of this tick's weapons pass). Candidates are tried in
        // (t, id) order and the first one still alive takes the hit.
        let mid = ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
        let (team, alliances, terrain, snap) = (p.team, w.alliances, &w.terrain, &w.snap);
        let mut hits: Vec<(i128, UnitId)> = Vec::new();
        let mut visit_proj = |idx: u32| {
            let u = &snap[idx as usize];
            if !is_enemy_with_matrix(alliances.as_ref(), p.army, team, u.army, u.team)
                || u.domain == NavDomain::Air
                || u.id == p.shooter
            {
                return;
            }
            let (px, py) = ((u.x - a.0) as i128, (u.y - a.1) as i128);
            let t = if seg2 == 0 { 1000 } else { ((px * sx + py * sy) * 1000 / seg2).clamp(0, 1000) };
            let c = (a.0 + (sx * t / 1000) as i64, a.1 + (sy * t / 1000) as i64);
            let r = u.radius as i128;
            if dist_sq(c, (u.x, u.y)) > r * r {
                return;
            }
            let z = a.2 + (sz * t / 1000) as i64;
            let base = terrain.height_at(u.x, u.y);
            if z > base + u.height + LOF_CLEARANCE || z + SCALE < base {
                return;
            }
            hits.push((t, u.id));
        };
        // One more metre: the segment's middle and half length are rounded down.
        let reach = w.reach.max(DIRECT_HIT_REACH) + SCALE;
        if alliances.is_some() {
            w.spatial.for_each_in_radius(mid.0, mid.1, seg / 2 + reach, visit_proj);
        } else {
            w.spatial.for_each_enemy_in_radius(mid.0, mid.1, seg / 2 + reach, team, &mut visit_proj);
        }
        hits.sort_unstable();
        ShellScan { t1, last, b, ground, hits }
    }

    /// Looks at the flying direct shells `ids` ([`Self::scan_direct_shell`]), in order.
    fn scan_direct_shells(&self, ids: &[u32]) -> Vec<ShellScan> {
        let shells: Vec<ShellFlight> = ids
            .iter()
            .map(|id| {
                let p = &self.projectiles[id];
                ShellFlight {
                    army: p.army,
                    team: self.armies.get(p.army as usize).map(|a| a.team).unwrap_or(p.army),
                    shooter: p.shooter,
                    pos: (p.pos.x, p.pos.y, p.z),
                    start: (p.start.x, p.start.y, p.start_z),
                    target: (p.target.x, p.target.y, p.target_z),
                    ticks_lived: p.ticks_lived,
                    total_ticks: p.total_ticks,
                }
            })
            .collect();
        let world = ShellWorld {
            terrain: Arc::clone(&self.terrain),
            spatial: Arc::clone(&self.spatial),
            snap: Arc::clone(&self.spatial_snap),
            reach: self.snap_reach.any,
            alliances: self.alliances,
        };
        match &self.pool {
            Some(pool) if shells.len() >= PAR_MIN && pool.threads() > 1 => pool.par_map_ordered_arc(
                Arc::new(shells),
                Arc::new(move |_: usize, p: &ShellFlight| Self::scan_direct_shell(p, &world)),
            ),
            _ => shells.iter().map(|p| Self::scan_direct_shell(p, &world)).collect(),
        }
    }

    /// Phase 29: advances direct-fire shell `pid` one tick. The shell hits the first thing on
    /// its path this tick — terrain (more than [`LOF_CLEARANCE`] below the ground) or a
    /// non-allied surface unit whose hit box (footprint radius × height) it passes through,
    /// walls included — and otherwise flies on; reaching its aim point without a hit is a miss.
    fn step_direct_projectile(
        &mut self,
        pid: u32,
        shield_ids: &[UnitId],
        torp_sites: &[(UnitId, ArmyId, i64, i64, i64, i64)],
        torp_used: &mut [bool],
        scan: ShellScan,
    ) {
        let Some(p) = self.projectiles.get(&pid).cloned() else { return };
        let ShellScan { t1, last, b, ground, hits } = scan;
        // SEB-9: an enemy torpedo defense kills the torpedo at its new position (FA
        // 1-hp torpedo vs 2-damage countermeasure: one shot), outside its `MinRadius`.
        if p.is_torpedo && !torp_sites.is_empty() {
            let p_team = self.armies.get(p.army as usize).map(|a| a.team).unwrap_or(p.army);
            for (si, &(did, darm, dx, dy, drad, dmin)) in torp_sites.iter().enumerate() {
                if torp_used[si] {
                    continue;
                }
                let d_team = self.armies.get(darm as usize).map(|a| a.team).unwrap_or(darm);
                let d2 = dist_sq((b.0, b.1), (dx, dy));
                if d_team != p_team && d2 <= (drad as i128) * (drad as i128) && d2 > (dmin as i128) * (dmin as i128) {
                    torp_used[si] = true;
                    self.projectiles.remove(&pid);
                    let reset = self
                        .units
                        .get(&did)
                        .and_then(|d| self.catalog.get(&d.type_id))
                        .map(|t| t.ext.intercept_reset)
                        .unwrap_or(20);
                    if let Some(d) = self.units.get_mut(&did) {
                        d.intercept_torp_cd = reset;
                    }
                    self.emit_event(SimEvent::MissileIntercepted { pos: (b.0, b.1, SCALE / 2) });
                    return;
                }
            }
        }
        let best =
            hits.into_iter().find(|&(_, id)| self.units.get(&id).is_some_and(|u| u.alive && u.carried_by.is_none()));

        match (best, ground) {
            (Some((tu, uid)), g) if g.is_none_or(|(tg, _)| tu <= tg) => {
                self.projectiles.remove(&pid);
                let shooter = self.units.contains_key(&p.shooter).then_some(p.shooter);
                self.apply_shield_and_damage(uid, p.damage, p.army, shooter, shield_ids);
                if p.damage > 0 {
                    // SEB-10: the impact churns its immediate spot.
                    let up = self.units.get(&uid).map_or((b.0, b.1), |u| (u.pos.x, u.pos.y));
                    self.destroy_props_in_radius(up, p.splash_radius);
                }
                if p.stun_ticks > 0 {
                    let up = self.units.get(&uid).map_or((b.0, b.1), |u| (u.pos.x, u.pos.y));
                    self.apply_stun_tiers(
                        p.army,
                        up,
                        p.stun_radius,
                        p.stun_ticks,
                        p.shell.stun_tiers,
                        p.shell.stun_disallow,
                    );
                }
            }
            (_, Some((_, h))) => {
                self.projectiles.remove(&pid);
                if p.damage > 0 {
                    self.destroy_props_in_radius((h.0, h.1), p.splash_radius);
                }
            }
            _ if last => {
                self.projectiles.remove(&pid);
            }
            _ => {
                let q = self.projectiles.get_mut(&pid).unwrap();
                q.ticks_lived = t1;
                q.pos = Vec2 { x: b.0, y: b.1 };
                q.z = b.2;
            }
        }
    }

    fn step_projectiles(&mut self) {
        let shield_ids = self.shield_candidates();
        // Missile Defense interception check for incoming tactical & strategic missiles.
        // Phase 18: TMD only stops tactical missiles, SMD only strategic ones (and spends an
        // interceptor from its ammo); each defense engages one missile per reload.
        // SEB-9: any unit with the parsed capability engages (cruisers carry TMD), and
        // torpedo defenses stop `TORPEDO` projectiles on their own reload.
        for u in self.units.values_mut() {
            if u.intercept_cd > 0 {
                u.intercept_cd -= 1;
            }
            if u.intercept_torp_cd > 0 {
                u.intercept_torp_cd -= 1;
            }
        }
        let mut def_sites: Vec<(UnitId, ArmyId, i64, i64, i64, bool, bool)> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .filter_map(|u| {
                let t = self.catalog.get(&u.type_id)?;
                let rad = t.intercept_radius;
                let ammo_ok = t.ext.ammo_cap == 0 || u.silo_missiles > 0;
                let ready = u.intercept_cd == 0 && ammo_ok;
                (rad > 0 && ready && (t.ext.intercept_tactical || t.ext.intercept_strategic)).then_some((
                    u.id,
                    u.army,
                    u.pos.x,
                    u.pos.y,
                    rad,
                    t.ext.intercept_tactical,
                    t.ext.intercept_strategic,
                ))
            })
            .collect();
        if self.bench_no_intercept {
            def_sites.clear();
        }
        let mut site_used = vec![false; def_sites.len()];
        let mut torp_sites: Vec<(UnitId, ArmyId, i64, i64, i64, i64)> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .filter_map(|u| {
                let t = self.catalog.get(&u.type_id)?;
                let rad = t.ext.intercept_torp_radius;
                (rad > 0 && t.ext.intercept_torpedo && u.intercept_torp_cd == 0).then_some((
                    u.id,
                    u.army,
                    u.pos.x,
                    u.pos.y,
                    rad,
                    t.ext.intercept_torp_min,
                ))
            })
            .collect();
        if self.bench_no_intercept {
            torp_sites.clear();
        }
        let mut torp_used = vec![false; torp_sites.len()];

        // Phase 29: direct-fire shells fly and collide on their own.
        let direct: Vec<(u32, bool)> =
            self.projectiles.values().filter(|p| p.direct).map(|p| (p.id, p.shell.aa)).collect();
        let on_ground: Vec<u32> = direct.iter().filter(|(_, aa)| !aa).map(|&(id, _)| id).collect();
        let mut scans = self.scan_direct_shells(&on_ground).into_iter();
        for (pid, aa) in direct {
            if aa {
                self.step_aa_projectile(pid, &shield_ids);
            } else {
                let scan = scans.next().expect("one scan per ground shell");
                self.step_direct_projectile(pid, &shield_ids, &torp_sites, &mut torp_used, scan);
            }
        }
        let pids: Vec<u32> = self.projectiles.values().filter(|p| !p.direct).map(|p| p.id).collect();
        // Phase 193: tracking missiles steer onto their target's current position.
        let homing: Vec<(u32, (i64, i64))> = self
            .projectiles
            .values()
            .filter(|p| !p.direct && p.shell.homing != 0)
            .filter_map(|p| {
                let t = self.units.get(&p.shell.homing).filter(|t| t.alive && t.carried_by.is_none())?;
                Some((p.id, (t.pos.x, t.pos.y)))
            })
            .collect();
        for (pid, tp) in homing {
            if let Some(p) = self.projectiles.get_mut(&pid) {
                p.target = Vec2 { x: tp.0, y: tp.1 };
            }
        }
        let mut exploded = Vec::new();
        let mut intercepted = Vec::new();
        let mut intercepted_torp = Vec::new();
        for pid in pids {
            let p = self.projectiles.get_mut(&pid).unwrap();
            p.ticks_lived += 1;
            // Phase 259: a bomb lands when its fall time is up, not when it nears its point.
            let done = p.ticks_lived >= p.total_ticks
                || (p.drop_alt == 0
                    && dist_sq((p.pos.x, p.pos.y), (p.target.x, p.target.y)) <= (p.speed as i128) * (p.speed as i128));
            if done {
                p.pos = p.target;
                exploded.push(pid);
            } else {
                let t_num = p.ticks_lived as i128;
                let t_den = p.total_ticks.max(1) as i128;
                p.pos.x = p.start.x + ((p.target.x - p.start.x) as i128 * t_num / t_den) as i64;
                p.pos.y = p.start.y + ((p.target.y - p.start.y) as i128 * t_num / t_den) as i64;

                if p.is_missile() {
                    let parm = p.army;
                    let px = p.pos.x;
                    let py = p.pos.y;
                    let is_nuke = p.is_nuke();
                    let team_map = &self.armies;
                    let p_team = team_map.get(parm as usize).map(|a| a.team).unwrap_or(parm);
                    for (si, &(did, darm, dx, dy, drad, vs_tac, vs_strat)) in def_sites.iter().enumerate() {
                        if site_used[si] || (is_nuke && !vs_strat) || (!is_nuke && !vs_tac) {
                            continue;
                        }
                        let d_team = team_map.get(darm as usize).map(|a| a.team).unwrap_or(darm);
                        if d_team != p_team && dist_sq((px, py), (dx, dy)) <= (drad as i128) * (drad as i128) {
                            site_used[si] = true;
                            intercepted.push((pid, did, px, py));
                            break;
                        }
                    }
                }
                // SEB-9: torpedo-bomber drops are intercepted like ship torpedoes.
                if p.is_torpedo {
                    let parm = p.army;
                    let px = p.pos.x;
                    let py = p.pos.y;
                    let team_map = &self.armies;
                    let p_team = team_map.get(parm as usize).map(|a| a.team).unwrap_or(parm);
                    for (si, &(did, darm, dx, dy, drad, dmin)) in torp_sites.iter().enumerate() {
                        if torp_used[si] {
                            continue;
                        }
                        let d_team = team_map.get(darm as usize).map(|a| a.team).unwrap_or(darm);
                        let d2 = dist_sq((px, py), (dx, dy));
                        if d_team != p_team
                            && d2 <= (drad as i128) * (drad as i128)
                            && d2 > (dmin as i128) * (dmin as i128)
                        {
                            torp_used[si] = true;
                            intercepted_torp.push((pid, did, px, py));
                            break;
                        }
                    }
                }
            }
        }

        for (pid, did, px, py) in intercepted {
            self.projectiles.remove(&pid);
            let (reset, ammo) = self
                .units
                .get(&did)
                .and_then(|d| self.catalog.get(&d.type_id))
                .map(|t| (t.ext.intercept_reset, t.ext.ammo_cap > 0))
                .unwrap_or((20, false));
            if let Some(d) = self.units.get_mut(&did) {
                d.intercept_cd = reset;
                if ammo {
                    d.silo_missiles = d.silo_missiles.saturating_sub(1);
                }
            }
            self.emit_event(SimEvent::MissileIntercepted { pos: (px, py, 14 * SCALE) });
        }

        for (pid, did, px, py) in intercepted_torp {
            self.projectiles.remove(&pid);
            let reset = self
                .units
                .get(&did)
                .and_then(|d| self.catalog.get(&d.type_id))
                .map(|t| t.ext.intercept_reset)
                .unwrap_or(20);
            if let Some(d) = self.units.get_mut(&did) {
                d.intercept_torp_cd = reset;
            }
            self.emit_event(SimEvent::MissileIntercepted { pos: (px, py, SCALE / 2) });
        }

        let mut cand = Vec::new();
        for pid in exploded {
            let Some(p) = self.projectiles.remove(&pid) else { continue };
            // Phase 193: a fragmenting shell lands as several impacts, each with full damage.
            for at in Self::impact_points(&p) {
                let layer = self.impact_layer(p.army, at, p.target_air, &shield_ids);
                self.emit_event(SimEvent::Explosion {
                    pos: (at.0, at.1, SCALE / 2),
                    radius: p.splash_radius.max(2 * SCALE),
                    is_nuke: p.is_nuke(),
                    army: p.army,
                    kind: if p.kind == DamageKind::Normal && p.stun_ticks > 0 { DamageKind::Emp } else { p.kind },
                    layer,
                });
                let r = p.splash_radius.max(SCALE);
                // SEB-10: a damaging surface impact clears props (trees, rocks) in
                // the blast; air-burst flak leaves the ground alone.
                if (p.damage > 0 || p.outer.0 > 0) && !(p.target_air && !p.is_nuke()) {
                    self.destroy_props_in_radius(at, r.max(p.outer.1));
                }
                cand.clear();
                self.spatial.for_each_in_radius(at.0, at.1, r.max(p.outer.1) + self.snap_reach.any, |idx| {
                    cand.push(self.spatial_snap[idx as usize].id);
                });
                cand.sort_unstable();
                // Rules 53: the blast credits its shooter (veterancy), as a direct hit does.
                let shooter = self.units.contains_key(&p.shooter).then_some(p.shooter);
                for &uid in &cand {
                    let Some((t_army, tx, ty, tr, t_alt, t_air)) = self
                        .units
                        .get(&uid)
                        .filter(|t| t.alive)
                        .map(|t| (t.army, t.pos.x, t.pos.y, t.radius, t.altitude, t.domain == NavDomain::Air))
                    else {
                        continue;
                    };
                    if self.are_allies(p.army, t_army) {
                        continue;
                    }
                    if t_alt > 4 * SCALE && !p.target_air && !p.is_nuke() {
                        continue;
                    }
                    // AA flak bursts are air-only: a shell aimed at an air target
                    // never damages surface units in its blast (SEB-3).
                    if p.target_air && !p.is_nuke() && !t_air {
                        continue;
                    }
                    let reach = (r + tr) as i128;
                    let d2 = dist_sq(at, (tx, ty));
                    if d2 <= reach * reach {
                        self.apply_shield_and_damage_kind(uid, p.damage, p.army, shooter, p.kind, &shield_ids);
                    }
                    // Phase 152: the outer ring lands on top (FA nuke controllers: two `DamageArea`s).
                    let outer_reach = (p.outer.1 + tr) as i128;
                    if p.outer.0 > 0 && d2 <= outer_reach * outer_reach {
                        self.apply_shield_and_damage_kind(uid, p.outer.0, p.army, shooter, p.kind, &shield_ids);
                    }
                }
            }
            if p.stun_ticks > 0 {
                self.apply_stun_tiers(
                    p.army,
                    (p.target.x, p.target.y),
                    p.stun_radius,
                    p.stun_ticks,
                    p.shell.stun_tiers,
                    p.shell.stun_disallow,
                );
                // Phase 126: Cascade Silo EMP missile shuts down enemy shields in stun radius.
                if p.emp_shield_break {
                    let lim = (p.stun_radius.max(SCALE) as i128).pow(2);
                    let targets: Vec<UnitId> = self
                        .units
                        .values()
                        .filter(|u| {
                            u.alive
                                && u.shield_max_hp > 0
                                && !self.are_allies(p.army, u.army)
                                && dist_sq((p.target.x, p.target.y), (u.pos.x, u.pos.y)) <= lim
                        })
                        .map(|u| u.id)
                        .collect();
                    for tid in targets {
                        if let Some(u) = self.units.get_mut(&tid) {
                            u.shield_hp = 0;
                            u.shield_recharge_cd =
                                u.shield_recharge_cd.max(u.shield_timing.recharge_ticks.max(p.stun_ticks));
                            u.shield_refill = true;
                        }
                    }
                }
            }
            if p.wreck_mass > 0 {
                let wid = self.next_id;
                self.next_id += 1;
                self.wrecks.insert(
                    wid,
                    Wreck {
                        id: wid,
                        type_id: salvage::SCRAP_WRECK_TYPE.into(),
                        pos: p.target,
                        mass_left: p.wreck_mass,
                    },
                );
            }
        }
    }

    /// Phase 33: stuns every non-allied mobile surface unit within `radius` of `p` for
    /// `ticks` (FA `Buffs.Stun`, `TargetAllow = 'MOBILE'`). Phase 126: also disrupts enemy
    /// static field nodes so EMP shuts down their control fields for the stun duration.
    fn apply_stun(&mut self, army: ArmyId, p: (i64, i64), radius: i64, ticks: u32) {
        self.apply_stun_tiers(army, p, radius, ticks, 0, 0);
    }

    /// Phase 193: [`Skirmish::apply_stun`] limited to the units the stun buff's `TargetAllow`
    /// names ([`FireModel::stun_tiers`]; 0 = all), e.g. the Medusa's `TECH1,TECH2`.
    /// SEB-46: and refusing its `TargetDisallow` (`disallow` mask, same bits).
    fn apply_stun_tiers(&mut self, army: ArmyId, p: (i64, i64), radius: i64, ticks: u32, tiers: u8, disallow: u8) {
        if ticks == 0 {
            return;
        }
        let tier_bit = |s: &Self, u: &Unit| {
            s.catalog.get(&u.type_id).map(|t| {
                if t.role == Role::Commander {
                    5
                } else if t.tier >= 4 {
                    4
                } else {
                    t.tier.max(1)
                }
            })
        };
        let allowed = |s: &Self, u: &Unit| {
            (tiers == 0 || tier_bit(s, u).is_some_and(|bit| tiers & (1 << bit) != 0))
                && tier_bit(s, u).is_none_or(|bit| disallow & (1 << bit) == 0)
        };
        let lim = (radius.max(SCALE) as i128).pow(2);
        let has_fields = self.fields().is_some();
        let ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| {
                let mobile_ok = u.speed > 0 && !u.role.is_structure() && u.domain != NavDomain::Air;
                let node_ok = has_fields
                    && u.role.is_structure()
                    && self.catalog.get(&u.type_id).is_some_and(|t| fields::field_radius_of(t, u) > 0);
                u.alive
                    && (mobile_ok || node_ok)
                    && u.carried_by.is_none()
                    && !self.are_allies(army, u.army)
                    && dist_sq(p, (u.pos.x, u.pos.y)) <= lim
                    && allowed(self, u)
            })
            .map(|u| u.id)
            .collect();
        let mut stunned_any = false;
        for id in ids {
            let u = self.units.get_mut(&id).unwrap();
            u.stunned = u.stunned.max(ticks);
            u.path.clear();
            u.path_goal = None;
            stunned_any = true;
        }
        if stunned_any && has_fields {
            self.fields_mark_dirty();
        }
    }

    /// Phase 33: area damage at `p` (`radius` + target hit box) to surface units — enemies of
    /// `army` only, or everyone when `friendly_fire` (death explosions). Ascending id.
    #[allow(clippy::too_many_arguments)]
    fn splash_damage(
        &mut self,
        army: ArmyId,
        p: (i64, i64),
        radius: i64,
        damage: i64,
        attacker: Option<UnitId>,
        friendly_fire: bool,
        shield_ids: &[UnitId],
    ) {
        self.splash_damage_kind(army, p, radius, damage, attacker, friendly_fire, DamageKind::Normal, shield_ids);
    }

    /// SEB-10 (Phase 34 leftover): a damaging surface blast clears the
    /// reclaimable props (trees, rocks) within `radius` (floored at 1 m, like the
    /// impact itself). FA props have no HP — a blast just clears them — and give
    /// no resources when destroyed (only reclaim pays).
    fn destroy_props_in_radius(&mut self, p: (i64, i64), radius: i64) {
        for id in self.props.ids_within(p, radius.max(SCALE)) {
            if let Some(pr) = self.props.remove(&id) {
                self.props_gone.push(pr.src_xz);
                self.props_destroyed.push(pr.pos);
            }
        }
    }

    /// [`Self::splash_damage`] with an FA damage type (armour scales it).
    #[allow(clippy::too_many_arguments)]
    fn splash_damage_kind(
        &mut self,
        army: ArmyId,
        p: (i64, i64),
        radius: i64,
        damage: i64,
        attacker: Option<UnitId>,
        friendly_fire: bool,
        kind: DamageKind,
        shield_ids: &[UnitId],
    ) {
        // SEB-10: the blast clears props (trees, rocks) too.
        if damage > 0 {
            self.destroy_props_in_radius(p, radius);
        }
        let hits: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| {
                u.alive
                    && u.hp > 0
                    && Some(u.id) != attacker
                    && u.carried_by.is_none()
                    && !u.untargetable
                    && u.altitude <= 4 * SCALE
                    && (friendly_fire || self.are_enemies(army, u.army))
                    && dist_sq(p, (u.pos.x, u.pos.y)) <= ((radius + u.radius) as i128).pow(2)
            })
            .map(|u| u.id)
            .collect();
        for uid in hits {
            self.apply_shield_and_damage_kind(uid, damage, army, attacker, kind, shield_ids);
        }
    }

    /// Phase 36 ferries (ascending transport id): at the pick-up point an empty-ish
    /// transport loads idle own land units within [`FERRY_RADIUS`] (ascending id, capacity
    /// checked) and leaves as soon as it carries anyone; at the drop-off point it unloads
    /// in formation and heads back. The route repeats until another order replaces it.
    fn step_ferries(&mut self) {
        type Route = (UnitId, (i64, i64), (i64, i64));
        let ferries: Vec<Route> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .filter_map(|u| match u.orders.front() {
                Some(UnitOrder::Ferry { from, to }) => Some((u.id, *from, *to)),
                _ => None,
            })
            .collect();
        for (tid, from, to) in ferries {
            let (tpos, army, cargo) = {
                let t = &self.units[&tid];
                ((t.pos.x, t.pos.y), t.army, t.cargo.clone())
            };
            if cargo.is_empty() && tpos == from {
                let lim = (FERRY_RADIUS as i128).pow(2);
                let waiting: Vec<UnitId> = self
                    .units
                    .values()
                    .filter(|u| {
                        u.alive
                            && u.army == army
                            && u.domain != NavDomain::Air
                            && u.carried_by.is_none()
                            && u.orders.is_empty()
                            && u.build.is_none()
                            && dist_sq((u.pos.x, u.pos.y), from) <= lim
                    })
                    .map(|u| u.id)
                    .collect();
                for pid in waiting {
                    if !self.can_board(pid, tid) {
                        continue;
                    }
                    let p = self.units.get_mut(&pid).unwrap();
                    p.carried_by = Some(tid);
                    p.path.clear();
                    p.path_goal = None;
                    p.moving = false;
                    p.cur_speed = 0;
                    self.units.get_mut(&tid).unwrap().cargo.push(pid);
                }
            } else if !cargo.is_empty() && tpos == to {
                let n = cargo.len();
                for (i, &c) in cargo.iter().enumerate() {
                    let (sx, sy) = Self::formation_slot(i, n, to.0, to.1);
                    let (sx, sy) = self.walkable_near(c, self.clamp_to_map(sx, sy));
                    if let Some(u) = self.units.get_mut(&c) {
                        u.carried_by = None;
                        u.pos = Vec2 { x: sx, y: sy };
                        u.altitude = 0;
                        u.orders.clear();
                        u.path.clear();
                        u.path_goal = None;
                    }
                }
                let t = self.units.get_mut(&tid).unwrap();
                t.cargo.clear();
                t.path.clear();
                t.path_goal = None;
                self.emit_event(SimEvent::BuildSpark { pos: (to.0, to.1, SCALE), army });
            }
        }
    }

    fn step_cleanup(&mut self) {
        // Phase 18: passengers die with their transport (FA behaviour).
        let doomed: Vec<(Vec<UnitId>, Option<ArmyId>, Option<UnitId>)> = self
            .units
            .values()
            .filter(|u| u.alive && u.hp <= 0 && !u.cargo.is_empty())
            .map(|u| (u.cargo.clone(), u.last_hit_by, u.last_hit_by_unit))
            .collect();
        for (cargo, by, by_unit) in doomed {
            for c in cargo {
                if let Some(p) = self.units.get_mut(&c)
                    && p.alive
                {
                    p.hp = 0;
                    p.last_hit_by = by;
                    p.last_hit_by_unit = by_unit;
                }
            }
        }
        let mut dead_commanders = Vec::new();
        let mut death_fx: Vec<DeathFx> = Vec::new();
        // SEB-9: FA `NotifyOfPodDeath` — a shoulder drone's death uninstalls its slot.
        let pod_deaths: Vec<(UnitId, String)> = self
            .units
            .values()
            .filter(|u| u.alive && u.hp <= 0)
            .filter_map(|u| Some((u.drone_of?, u.pod_slot.clone()?)))
            .collect();
        // Phase 103: the enemy that last killed one of each army's units this tick (share to killer).
        let mut killed_by: Vec<Option<ArmyId>> = vec![None; self.armies.len()];
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        let track_script_deaths = self.map_script.is_some();
        // Phase 124 / 126: layered deaths (biomass / grove / residual field failover).
        let mut layer_deaths: Vec<(ArmyId, (i64, i64), String, i64)> = Vec::new();
        let mut field_deaths: Vec<(ArmyId, (i64, i64), i64, u32)> = Vec::new();
        let track_layers = self.layers.is_some();
        let track_fields = self.fields().is_some();
        for id in &ids {
            let (army, killer, killer_unit, role, pos, type_id, died, naval, no_wreck, airborne) = {
                let u = self.units.get_mut(id).unwrap();
                if u.alive && u.hp <= 0 {
                    u.hp = 0;
                    u.alive = false;
                    self.kills += 1;
                    let naval = u.domain == NavDomain::Naval;
                    (
                        u.army,
                        u.last_hit_by,
                        u.last_hit_by_unit,
                        u.role,
                        u.pos,
                        u.type_id.clone(),
                        true,
                        naval,
                        u.no_wreck,
                        // Phase 197: airborne at death (FA: the wreck falls and
                        // `OnImpact` deals the crash damage).
                        u.altitude > 4 * SCALE,
                    )
                } else {
                    (0, None, None, Role::Mobile, Vec2 { x: 0, y: 0 }, String::new(), false, false, false, false)
                }
            };
            if died && track_layers {
                let bio = self.units.get(id).map(|u| u.lay.bio_r).unwrap_or(0);
                if bio > 0 || self.catalog.get(&type_id).is_some_and(|t| !t.ext.layer.is_empty()) {
                    layer_deaths.push((army, (pos.x, pos.y), type_id.clone(), bio));
                }
            }
            if died
                && track_fields
                && let (Some(u), Some(t)) = (self.units.get(id), self.catalog.get(&type_id))
            {
                let fr = fields::field_radius_of(t, u);
                if fr > 0 {
                    field_deaths.push((army, (pos.x, pos.y), fr, u.enh.layer.field.residual_ticks));
                }
            }
            if died && track_script_deaths {
                self.script_unit_deaths.push(ScriptUnitDeath {
                    id: *id,
                    army,
                    type_id: type_id.clone(),
                    is_commander: role == Role::Commander,
                    killer_unit,
                });
            }
            if died && naval {
                self.naval_lost += 1;
                if killer_unit
                    .and_then(|k| self.units.get(&k))
                    .is_some_and(|k| k.domain == NavDomain::Naval && k.army != army)
                {
                    self.naval_kills += 1;
                }
            }
            if died {
                if let Some(t) = self.catalog.get(&type_id) {
                    let stun = t.ext.stun.filter(|s| s.3).map(|s| (s.0, s.1));
                    if t.ext.death_damage > 0 || t.ext.crash_damage > 0 || stun.is_some() {
                        death_fx.push(DeathFx {
                            army,
                            pos: (pos.x, pos.y),
                            damage: t.ext.death_damage,
                            radius: t.ext.death_radius,
                            outer: t.ext.death_outer,
                            kind: t.ext.death_kind,
                            stun,
                            crash: (t.ext.crash_damage, t.ext.crash_radius, t.ext.crash_kind),
                            airborne,
                        });
                    }
                }
                self.armies[army as usize].units_lost += 1;
                if let Some(k) = killer {
                    self.armies[k as usize].kills += 1;
                    if !self.are_allies(k, army) {
                        killed_by[army as usize] = Some(k);
                    }
                }
                if let Some(ku_id) = killer_unit
                    && let Some(ku) = self.units.get_mut(&ku_id)
                    && ku.alive
                    && ku.hp > 0
                {
                    ku.vet_kills += 1;
                    let thresholds =
                        self.catalog.get(&ku.type_id).map(|t| t.vet_thresholds).unwrap_or([5, 10, 25, 50, 100]);
                    while (ku.vet_level as usize) < 5 && ku.vet_kills >= thresholds[ku.vet_level as usize] {
                        ku.vet_level += 1;
                        let boost = ku.max_hp / 10;
                        ku.max_hp += boost;
                        ku.hp = (ku.hp + boost).min(ku.max_hp);
                    }
                }
                if role == Role::Commander {
                    self.emit_event(SimEvent::AcuDied { pos: (pos.x, pos.y, 2 * SCALE), army });
                    if self.options.victory == VictoryCondition::Assassination {
                        dead_commanders.push(army);
                    }
                } else if let Some(ut) = self.catalog.get(&type_id) {
                    let is_struct = ut.role.is_structure();
                    let ev_rad = (ut.radius * 2).max(2 * SCALE);
                    let mut pct = 81i64;
                    let mut hold_drop = 0i64;
                    if self.salvage_active {
                        if let Some(k) = killer
                            && let Some(r) = self.salvage_rule(k)
                        {
                            pct = pct.max(r.wreck_retention_pct);
                        }
                        if ut.ext.salv.wreck_pct > 0 {
                            pct = pct.max(ut.ext.salv.wreck_pct);
                        }
                        hold_drop = self.units.get(id).map(|u| u.salv.hold).unwrap_or(0);
                        if hold_drop > 0 {
                            self.armies[army as usize].salvage_events[3] += 1;
                        }
                    }
                    let mass_left = (ut.cost_mass * pct) / 100 + hold_drop;
                    if !is_struct {
                        let layer = if self.units.get(id).is_some_and(|u| u.altitude > 4 * SCALE) {
                            ImpactLayer::Air
                        } else if self.is_water_at((pos.x, pos.y)) {
                            ImpactLayer::Water
                        } else {
                            ImpactLayer::Land
                        };
                        self.emit_event(SimEvent::Explosion {
                            pos: (pos.x, pos.y, SCALE),
                            radius: ev_rad,
                            is_nuke: false,
                            army,
                            kind: DamageKind::Normal,
                            layer,
                        });
                    }
                    if mass_left > 0 && !no_wreck {
                        self.wrecks.insert(*id, Wreck { id: *id, type_id, pos, mass_left });
                    }
                }
            }
        }
        self.layers_on_deaths(&layer_deaths);
        self.fields_on_deaths(&field_deaths);
        // SEB-9: a dead drone's slot uninstalls (rebuildable). FA also re-creates the
        // left drone when the right one dies with the left alive; that re-entry into
        // engine `CreateEnhancement` has no defined semantics, so the sim skips it.
        for (parent, slot) in pod_deaths {
            let installed = self
                .units
                .get(&parent)
                .filter(|p| p.alive)
                .is_some_and(|p| p.enh.installed.iter().any(|(_, n)| n == &slot));
            if installed {
                self.units.get_mut(&parent).unwrap().enh.installed.retain(|(_, n)| n != &slot);
                self.refresh_abilities(parent);
            }
        }
        // Phase 33: death weapons hit everything around the wreck (chain deaths resolve next
        // tick); on-death EMP stuns enemy mobiles.
        if !death_fx.is_empty() {
            let shield_ids = self.shield_candidates();
            for DeathFx { army, pos: p, damage: dmg, radius, outer, kind, stun, crash, airborne } in death_fx {
                // Phase 197: crash damage only when the unit died airborne (FA
                // `AirUnit.OnImpact`); a landed aircraft deals none.
                if airborne && crash.0 > 0 && crash.1 > 0 {
                    self.splash_damage_kind(army, p, crash.1, crash.0, None, true, crash.2, &shield_ids);
                    let layer = if self.is_water_at(p) { ImpactLayer::Water } else { ImpactLayer::Land };
                    self.emit_event(SimEvent::Explosion {
                        pos: (p.0, p.1, SCALE),
                        radius: crash.1.max(2 * SCALE),
                        is_nuke: crash.1 >= 15 * SCALE,
                        army,
                        kind: crash.2,
                        layer,
                    });
                }
                if dmg > 0 {
                    // Phase 152: inner ring, then the outer ring over both (FA runs two
                    // `DamageArea` calls, so they stack inside the inner radius).
                    self.splash_damage_kind(army, p, radius, dmg, None, true, kind, &shield_ids);
                    if outer.0 > 0 && outer.1 > 0 {
                        self.splash_damage_kind(army, p, outer.1, outer.0, None, true, kind, &shield_ids);
                    }
                    let layer = if self.is_water_at(p) { ImpactLayer::Water } else { ImpactLayer::Land };
                    let reach = radius.max(outer.1);
                    self.emit_event(SimEvent::Explosion {
                        pos: (p.0, p.1, SCALE),
                        radius: reach.max(2 * SCALE),
                        is_nuke: reach >= 15 * SCALE,
                        army,
                        kind,
                        layer,
                    });
                }
                if let Some((ticks, r)) = stun {
                    self.apply_stun(army, p, r, ticks);
                }
            }
        }
        // Phase 18 victory conditions: supremacy (structures + engineers) / annihilation.
        let victory = self.options.victory;
        if matches!(victory, VictoryCondition::Supremacy | VictoryCondition::Annihilation) {
            for ai in 0..self.armies.len() {
                let army = ai as ArmyId;
                // Phase 103: a mode's scripted army (survival waves) has no base to lose.
                if self.armies[ai].defeated || self.is_scripted_army(army) {
                    continue;
                }
                let holds_on = self.units.values().any(|u| {
                    u.alive
                        && u.army == army
                        && u.role != Role::Wall
                        && (victory == VictoryCondition::Annihilation || u.role.is_structure() || u.role.is_builder())
                });
                if !holds_on {
                    dead_commanders.push(army);
                }
            }
        }
        let share = self.options.share;
        if share != ShareCondition::Destroy {
            dead_commanders.sort_unstable();
            dead_commanders.dedup();
        }
        let dying = dead_commanders.clone();
        for army in dead_commanders {
            // Phase 103 share conditions (the default destroys everything, as before).
            match share {
                ShareCondition::Destroy | ShareCondition::UntilDeath => {}
                ShareCondition::FullShare | ShareCondition::ToKiller => {
                    let to = if share == ShareCondition::FullShare {
                        let team = self.armies[army as usize].team;
                        let mut counts: BTreeMap<ArmyId, u32> = BTreeMap::new();
                        for a in self
                            .armies
                            .iter()
                            .filter(|a| a.id != army && a.team == team && !a.defeated && !dying.contains(&a.id))
                        {
                            counts.insert(a.id, 0);
                        }
                        for u in self.units.values().filter(|u| u.alive) {
                            if let Some(c) = counts.get_mut(&u.army) {
                                *c += 1;
                            }
                        }
                        counts.iter().max_by_key(|(id, c)| (**c, std::cmp::Reverse(**id))).map(|(id, _)| *id)
                    } else {
                        killed_by[army as usize]
                            .filter(|k| self.army(*k).is_some_and(|a| !a.defeated) && !dying.contains(k))
                    };
                    if let Some(to) = to {
                        let ids: Vec<UnitId> =
                            self.units.values().filter(|u| u.alive && u.army == army).map(|u| u.id).collect();
                        self.transfer_units(army, &ids, to, true);
                    }
                }
            }
            self.armies[army as usize].defeated = true;
            for u in self.units.values_mut() {
                if u.army == army && u.alive {
                    u.alive = false;
                    u.hp = 0;
                    self.armies[army as usize].units_lost += 1;
                }
            }
            if share == ShareCondition::UntilDeath {
                for u in self.units.values_mut() {
                    if u.given_by == Some(army) && u.alive {
                        u.alive = false;
                        u.hp = 0;
                        self.armies[u.army as usize].units_lost += 1;
                    }
                }
            }
        }
        for i in 0..self.mass_claims.len() {
            if let Some(holder) = self.mass_claims[i]
                && !self.units.get(&holder).is_some_and(|u| u.alive)
            {
                self.mass_claims[i] = None;
            }
        }
        for i in 0..self.hydro_claims.len() {
            if let Some(holder) = self.hydro_claims[i]
                && !self.units.get(&holder).is_some_and(|u| u.alive)
            {
                self.hydro_claims[i] = None;
            }
        }
        if self.units.values().any(|u| !u.alive && u.role.is_structure()) {
            self.walls_dirty = true;
            self.adjacency_dirty = true;
        }
        self.units.retain(|_, u| u.alive);
        let live: Vec<UnitId> = self.units.keys().copied().collect();
        for u in self.units.values_mut() {
            if !u.cargo.is_empty() {
                u.cargo.retain(|c| live.binary_search(c).is_ok());
            }
        }

        let has_map_script = self.map_script.is_some();
        let alive_armies: Vec<(ArmyId, u8)> = self
            .armies
            .iter()
            .filter(|a| !a.defeated && (!has_map_script || !self.is_scripted_army(a.id)))
            .map(|a| (a.id, a.team))
            .collect();
        let mut distinct_teams: Vec<u8> = alive_armies.iter().map(|&(_, t)| t).collect();
        distinct_teams.sort_unstable();
        distinct_teams.dedup();
        if has_map_script {
            let mut total_player_teams: Vec<u8> =
                self.armies.iter().filter(|a| !self.is_scripted_army(a.id)).map(|a| a.team).collect();
            total_player_teams.sort_unstable();
            total_player_teams.dedup();
            if total_player_teams.len() <= 1 {
                // Single-team co-op / survival map: players win only via script EndGame/OnVictory;
                // players lose immediately when all non-scripted player armies are defeated.
                if alive_armies.is_empty() && victory != VictoryCondition::Sandbox {
                    let p0 = self.armies.iter().find(|a| !self.is_scripted_army(a.id)).map(|a| a.id).unwrap_or(0);
                    let enemy = self
                        .armies
                        .iter()
                        .find(|a| self.is_scripted_army(a.id) && !a.defeated && self.are_enemies(p0, a.id))
                        .or_else(|| self.armies.iter().find(|a| self.is_scripted_army(a.id) && !a.defeated))
                        .map(|a| a.id);
                    self.result = Some(match enemy {
                        Some(e) => GameResult::Victory(e),
                        None => GameResult::Draw,
                    });
                }
            } else {
                self.result = match distinct_teams.len() {
                    _ if victory == VictoryCondition::Sandbox => None,
                    0 => Some(GameResult::Draw),
                    1 => Some(GameResult::Victory(alive_armies[0].0)),
                    _ => None,
                };
            }
        } else {
            self.result = match distinct_teams.len() {
                _ if victory == VictoryCondition::Sandbox => None,
                0 => Some(GameResult::Draw),
                1 => Some(GameResult::Victory(alive_armies[0].0)),
                _ => None,
            };
        }
    }

    // ----- hashing -------------------------------------------------------------

    fn mix(h: &mut u64, bytes: &[u8]) {
        for b in bytes {
            *h ^= *b as u64;
            *h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }

    /// FNV-1a 64 over every piece of tick state, integers only.
    pub fn state_hash(&self) -> u64 {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        let m = Self::mix;
        m(&mut h, SKIRMISH_HASH_MAGIC);
        m(&mut h, &self.seed.to_le_bytes());
        m(&mut h, &self.tick.to_le_bytes());
        m(&mut h, &self.rng.to_le_bytes());
        m(&mut h, &self.next_id.to_le_bytes());
        m(&mut h, &self.next_project.to_le_bytes());
        m(&mut h, &self.next_projectile_id.to_le_bytes());
        m(&mut h, &self.shots_fired.to_le_bytes());
        m(&mut h, &self.kills.to_le_bytes());
        m(&mut h, &(self.props.len() as u64).to_le_bytes());
        if let Some(ms) = &self.mission {
            m(&mut h, &ms.digest().to_le_bytes());
        }
        for eco in &self.mission_eco {
            for v in eco {
                m(&mut h, &v.to_le_bytes());
            }
        }
        if let Some((x0, z0, x1, z1)) = self.playable {
            for v in [x0, z0, x1, z1] {
                m(&mut h, &v.to_le_bytes());
            }
        }
        for p in self.props.values() {
            m(&mut h, &p.mass.to_le_bytes());
            m(&mut h, &p.energy.to_le_bytes());
        }
        for a in &self.armies {
            m(&mut h, &[a.id, a.team, a.defeated as u8]);
            for v in [a.mass, a.energy, a.mass_cap, a.energy_cap, a.damage_dealt] {
                m(&mut h, &v.to_le_bytes());
            }
            for v in [a.units_built, a.units_lost, a.kills] {
                m(&mut h, &v.to_le_bytes());
            }
            for v in [a.eff_mass_ppm, a.eff_energy_ppm, a.req_mass, a.req_energy] {
                m(&mut h, &v.to_le_bytes());
            }
        }
        // Phase 195: share settings (only when any is set).
        self.mix_team_shares(&mut h);
        if self.full_intel != 0 {
            m(&mut h, &self.full_intel.to_le_bytes());
        }
        for c in &self.mass_claims {
            m(&mut h, &c.unwrap_or(0).to_le_bytes());
        }
        for c in &self.hydro_claims {
            m(&mut h, &c.unwrap_or(0).to_le_bytes());
        }
        for (id, u) in self.units.iter() {
            m(&mut h, &id.to_le_bytes());
            m(&mut h, &[u.army, u.role.code(), u.tier, u.vet_level, u8::from(u.shield_on)]);
            m(&mut h, &(u.type_id.len() as u32).to_le_bytes());
            m(&mut h, u.type_id.as_bytes());
            for v in [u.hp, u.pos.x, u.pos.y, u.altitude, u.shield_hp] {
                m(&mut h, &v.to_le_bytes());
            }
            // Phase 59: movement & flight state.
            for v in [u.cur_speed, u.heading_mrad, u.bank_mrad] {
                m(&mut h, &v.to_le_bytes());
            }
            m(&mut h, &[u8::from(u.heading_init)]);
            if let Some(f) = u.block_facing {
                m(&mut h, &f.0.to_le_bytes());
                m(&mut h, &f.1.to_le_bytes());
            }
            m(&mut h, &u.air_breakoff_ticks.to_le_bytes());
            m(&mut h, &u.silo_missiles.to_le_bytes());
            m(&mut h, &u.fuel.to_le_bytes());
            m(&mut h, &[u8::from(u.auto_refuel)]);
            m(&mut h, &u.drone_of.unwrap_or(0).to_le_bytes());
            // SEB-9: hashed only when set (cf. `production_off`), so games without
            // shoulder pods hash exactly as before.
            if let Some(slot) = &u.pod_slot {
                m(&mut h, slot.as_bytes());
            }
            // SEB-9: hashed only when set — a targeted scry changes what the army sees.
            if let Some((rx, ry)) = u.remote_view {
                m(&mut h, &rx.to_le_bytes());
                m(&mut h, &ry.to_le_bytes());
            }
            m(&mut h, &u.pod_timer.to_le_bytes());
            m(&mut h, &u.stunned.to_le_bytes());
            m(&mut h, &[u.fire_state.code(), u8::from(u.build_paused)]);
            // SEB-56: hashed only when set (cf. `progress_frac` below), so games
            // that never touch the production toggle hash exactly as before.
            if u.production_off {
                m(&mut h, &[1]);
            }
            m(&mut h, &(u.orders.len() as u32).to_le_bytes());
            m(&mut h, &(u.production.len() as u32).to_le_bytes());
            m(&mut h, &(u.path.len() as u32).to_le_bytes());
            if let Some(j) = &u.build {
                m(&mut h, &j.project.progress.to_le_bytes());
                if j.project.progress_frac > 0 {
                    m(&mut h, &j.project.progress_frac.to_le_bytes());
                }
            }
            for (wi, w) in u.weapons.iter().enumerate() {
                m(&mut h, &w.cooldown.to_le_bytes());
                if w.shot_idx > 0 {
                    m(&mut h, &w.shot_idx.to_le_bytes());
                }
                if w.energy_debt > 0 {
                    m(&mut h, b"ADJW");
                    m(&mut h, &(wi as u32).to_le_bytes());
                    m(&mut h, &w.energy_debt.to_le_bytes());
                }
            }
            // Rules v26: FA adjacency state & maintenance stall flag.
            u.adj.mix_hash(&mut |b| m(&mut h, b));
            if u.maint_stalled {
                m(&mut h, b"ADJS");
            }
            // Phase 18 state, mixed only when non-default so pre-Phase-18 hashes are kept.
            if u.carried_by.is_some()
                || !u.cargo.is_empty()
                || u.repeat_queue
                || !u.enh.installed.is_empty()
                || u.intercept_cd > 0
            {
                m(&mut h, b"P18U");
                m(&mut h, &u.carried_by.unwrap_or(0).to_le_bytes());
                m(&mut h, &(u.cargo.len() as u32).to_le_bytes());
                for c in &u.cargo {
                    m(&mut h, &c.to_le_bytes());
                }
                m(&mut h, &[u8::from(u.repeat_queue), u8::from(u.cloaked), u8::from(u.radar_stealth)]);
                for (slot, name) in &u.enh.installed {
                    m(&mut h, slot.as_bytes());
                    m(&mut h, name.as_bytes());
                }
                for v in [u.max_hp, u.enh.build_rate, u.intercept_cd as i64] {
                    m(&mut h, &v.to_le_bytes());
                }
            }
            // Phase 197 economy rank state, mixed only with the option on (off keeps
            // the rules-34 hash stream).
            if self.options.eco_ranks && (u.eco_rank > 0 || u.eco_progress > 0) {
                m(&mut h, b"P197E");
                m(&mut h, &[u.eco_rank]);
                m(&mut h, &u.eco_progress.to_le_bytes());
            }
            // SEB-9: torpedo-defense reload, mixed only when set.
            if u.intercept_torp_cd > 0 {
                m(&mut h, b"SETORP");
                m(&mut h, &u.intercept_torp_cd.to_le_bytes());
            }
            // Phase 152 Overcharge / stall state, mixed only when set.
            if u.oc_pause > 0 || u.oc_debt > 0 {
                m(&mut h, b"P152OC");
                m(&mut h, &u.oc_pause.to_le_bytes());
                m(&mut h, &u.oc_debt.to_le_bytes());
            }
            if u.intel_off > 0 || u.shield_low > 0 || u.econ_frac > 0 {
                m(&mut h, b"P152EC");
                m(&mut h, &u.intel_off.to_le_bytes());
                m(&mut h, &[u.shield_low]);
                m(&mut h, &u.econ_frac.to_le_bytes());
            }
            // Phase 89 ability state, mixed only when non-default (pre-Phase-89 hashes kept).
            // SEB-54: the teleport fraction joins the condition and is mixed only when
            // non-zero, so full-efficiency teleports hash exactly as before.
            // SEB-7: capture progress likewise (games without captures hash as before).
            if !u.buffs.is_empty()
                || u.teleport_progress > 0
                || u.teleport_frac != 0
                || u.capture_progress != 0
                || u.enh.missile.is_some()
            {
                m(&mut h, b"P89U");
                for b in &u.buffs {
                    m(&mut h, b.def.name.as_bytes());
                    m(&mut h, &b.expires.to_le_bytes());
                }
                m(&mut h, &u.teleport_progress.to_le_bytes());
                if u.teleport_frac != 0 {
                    m(&mut h, &u.teleport_frac.to_le_bytes());
                }
                if u.capture_progress != 0 {
                    m(&mut h, &u.capture_progress.to_le_bytes());
                }
                m(&mut h, &u.silo_progress.to_le_bytes());
            }
            if u.invulnerable || u.no_wreck {
                m(&mut h, b"P99U");
                m(&mut h, &[u8::from(u.invulnerable), u8::from(u.no_wreck)]);
            }
            // Phase 124 layer state, mixed only when non-default (FA games keep their hashes).
            layers::mix_unit(&mut h, &u.lay);
            // Phase 125 salvage state, mixed only when non-default (FA & Bloom hashes unchanged).
            salvage::mix_unit(&mut h, &u.salv);
        }
        if let Some(l) = &self.layers {
            l.mix_patches(&mut h);
        }
        // Phase 98: formation anchors (mixed only while formations exist).
        if !self.formations.is_empty() {
            m(&mut h, b"P98F");
            for (fid, f) in &self.formations {
                m(&mut h, &fid.to_le_bytes());
                for v in [f.anchor.0, f.anchor.1, f.travelled, f.members.len() as i64, i64::from(f.done), f.pace] {
                    m(&mut h, &v.to_le_bytes());
                }
            }
        }
        if self.options != GameOptions::default() {
            m(&mut h, b"P18O");
            m(&mut h, &[self.options.victory.code()]);
            m(&mut h, &self.options.unit_cap.to_le_bytes());
            if self.options.share != ShareCondition::default() {
                m(&mut h, b"P103S");
                m(&mut h, &[self.options.share.code()]);
            }
            if self.options.eco_ranks {
                m(&mut h, b"P197R");
                for a in &self.armies {
                    m(&mut h, &a.eco_rank_gain_mass.to_le_bytes());
                    m(&mut h, &a.eco_rank_gain_energy.to_le_bytes());
                }
            }
        }
        if let Some(md) = &self.mode {
            m(&mut h, b"P103M");
            m(&mut h, &md.digest().to_le_bytes());
        }
        if let Some(ms) = &self.map_script {
            m(&mut h, b"P99S");
            m(&mut h, &ms.digest().to_le_bytes());
        }
        if let Some(mat) = &self.alliances {
            m(&mut h, b"P99A");
            for row in mat {
                m(&mut h, row);
            }
        }
        if !self.build_restrictions.is_empty() || self.script_ignore_unit_cap != 0 || !self.script_army_caps.is_empty()
        {
            m(&mut h, b"P99R");
            m(&mut h, &self.script_ignore_unit_cap.to_le_bytes());
            for (&a, &c) in &self.script_army_caps {
                m(&mut h, &[a]);
                m(&mut h, &c.to_le_bytes());
            }
            for (&a, set) in &self.build_restrictions {
                m(&mut h, &[a]);
                for s in set {
                    m(&mut h, s.as_bytes());
                    m(&mut h, &[0]);
                }
            }
        }
        for (wid, w) in &self.wrecks {
            m(&mut h, &wid.to_le_bytes());
            m(&mut h, &(w.type_id.len() as u32).to_le_bytes());
            m(&mut h, w.type_id.as_bytes());
            m(&mut h, &w.pos.x.to_le_bytes());
            m(&mut h, &w.pos.y.to_le_bytes());
            m(&mut h, &w.mass_left.to_le_bytes());
        }
        for (pid, p) in &self.projectiles {
            m(&mut h, &pid.to_le_bytes());
            m(&mut h, &[p.army, u8::from(p.is_overcharge()), u8::from(p.is_missile()), u8::from(p.is_nuke())]);
            for v in [p.pos.x, p.pos.y, p.damage] {
                m(&mut h, &v.to_le_bytes());
            }
            // SEB-9: bound only when set, so torpedo-less worlds keep their hash.
            if p.is_torpedo {
                m(&mut h, b"STORP");
                m(&mut h, &pid.to_le_bytes());
            }
        }
        match self.result {
            None => m(&mut h, &[0]),
            Some(GameResult::Draw) => m(&mut h, &[1]),
            Some(GameResult::Victory(a)) => m(&mut h, &[2, a]),
        }
        h
    }

    pub fn hash_hex(&self) -> String {
        format!("{:016x}", self.state_hash())
    }
}

/// Synthetic red-vs-blue catalog and two-army world (no Forged Alliance data). Used by the
/// unit tests (re-exported from `tests`) and by `farust platform-proof` (Phase 114), so the
/// cross-platform determinism proof runs the same worlds the golden-hash tests pin.
pub(crate) mod synthetic {
    use super::*;

    pub(crate) fn ty(id: &str, role: Role, hp: i64, speed: i64, dmg: i64, range: i64) -> UnitType {
        let speed_per_tick = speed * SCALE / 10;
        let domain = NavDomain::Land;
        UnitType {
            id: id.into(),
            name: id.into(),
            role,
            tier: 1,
            type_idx: u32::MAX,
            target_priority_list: u32::MAX,
            domain,
            strategic_icon: default_strategic_icon(role, 1).into(),
            upgrades_to: None,
            max_hp: hp * SCALE,
            speed_per_tick,
            elevation: 0,
            motion: MotionSpec::default_for(domain, speed_per_tick, false),
            weapons: if dmg > 0 {
                vec![WeaponType {
                    label: "Gun".into(),
                    damage: dmg * SCALE,
                    range: range * SCALE,
                    reset: 10,
                    splash_radius: 0,
                    muzzle_velocity: 0,
                    anti_air: role == Role::AntiAir || role == Role::Commander,
                    anti_surface: role != Role::AntiAir,
                    turret_yaw_bone: None,
                    turret_pitch_bone: None,
                    turret_yaw_speed: 0,
                    firing_tolerance: 35,
                    beam: true,
                    lead_target: true,
                    emp: false,
                    kamikaze: false,
                    stun: None,
                    stun_gated_by: None,
                    forward_arc_mrad: 0,
                    turret_center_mrad: 0,
                    turret_range_mrad: 0,
                    slave_to_body: false,
                    slave_arc_mrad: 0,
                    heading_center_mrad: 0,
                    heading_range_mrad: 0,
                    target_priorities: Vec::new(),
                    rof_milli: 1000,
                    naval_only: false,
                    sub_only: false,
                    torpedo: false,
                    projectile_id: String::new(),
                    burst: Burst::SINGLE,
                    energy_required: 0,
                    energy_drain_per_tick: 0,
                    energy_charge_first: false,
                    fire: FireModel::default(),
                    bp_slot: crate::skirmish::NO_BP_SLOT,
                }]
            } else {
                vec![]
            },
            cost_mass: 50 * SCALE,
            cost_energy: 250 * SCALE,
            build_work: 200,
            build_rate: if role == Role::Mobile || role == Role::PointDefense || role == Role::Radar {
                0
            } else if role == Role::Engineer {
                10
            } else {
                20
            },
            build_range: match role {
                Role::Commander => 10 * SCALE,
                Role::Engineer => 6 * SCALE,
                _ => 0,
            },
            mass_per_tick: match role {
                Role::Commander => 100,
                Role::Extractor => 200,
                _ => 0,
            },
            energy_per_tick: match role {
                Role::Commander => 2000,
                Role::Generator => 2000,
                Role::Hydro => 10_000,
                _ => 0,
            },
            storage_mass: if role == Role::Commander {
                650 * SCALE
            } else if role == Role::MassStorage {
                500 * SCALE
            } else {
                0
            },
            storage_energy: if role == Role::Commander {
                4000 * SCALE
            } else if role == Role::EnergyStorage {
                5000 * SCALE
            } else {
                0
            },
            vision_radius: 26 * SCALE,
            radar_radius: if role == Role::Radar { 115 * SCALE } else { 0 },
            sonar_radius: 0,
            shield_max_hp: if role == Role::Shield { 500 * SCALE } else { 0 },
            shield_radius: if role == Role::Shield { 15 * SCALE } else { 0 },
            shield_energy_upkeep: if role == Role::Shield { 10 * SCALE } else { 0 },
            shield_regen_per_tick: if role == Role::Shield { SCALE } else { 0 },
            vet_thresholds: [2, 5, 10, 20, 40],
            missile_cost_mass: if role == Role::MissileSilo { 10 * SCALE } else { 0 },
            missile_cost_energy: if role == Role::MissileSilo { 50 * SCALE } else { 0 },
            missile_damage: if role == Role::MissileSilo { 1000 * SCALE } else { 0 },
            missile_splash: if role == Role::MissileSilo { 4 * SCALE } else { 0 },
            missile_range: if role == Role::MissileSilo { 200 * SCALE } else { 0 },
            missile_stun: None,
            intercept_radius: if role == Role::MissileDefense { 30 * SCALE } else { 0 },
            radius: match role {
                Role::Wall | Role::PointDefense | Role::AntiAir => SCALE / 2,
                Role::Extractor
                | Role::Generator
                | Role::MassStorage
                | Role::EnergyStorage
                | Role::Radar
                | Role::EngStation => SCALE,
                Role::MissileDefense => 3 * SCALE / 2,
                Role::Hydro | Role::Shield | Role::MissileSilo | Role::AirStaging => 3 * SCALE,
                Role::Factory | Role::AirFactory | Role::Orbital => 4 * SCALE,
                Role::NavalFactory => 7 * SCALE,
                _ => SCALE / 2,
            },
            size: [SCALE; 3],
            selection_size: [SCALE; 2],
            footprint_cells: match role {
                Role::Wall
                | Role::PointDefense
                | Role::AntiAir
                | Role::Extractor
                | Role::Generator
                | Role::MassStorage
                | Role::EnergyStorage
                | Role::Radar
                | Role::EngStation => (1, 1),
                Role::MissileDefense => (2, 2),
                Role::Hydro | Role::Shield | Role::MissileSilo | Role::AirStaging => (3, 3),
                Role::Factory | Role::AirFactory | Role::Orbital => (5, 5),
                Role::NavalFactory => (4, 10),
                _ => (1, 1),
            },
            skirt_cells: match role {
                Role::Wall | Role::PointDefense | Role::AntiAir => (1, 1),
                Role::Extractor
                | Role::Generator
                | Role::MassStorage
                | Role::EnergyStorage
                | Role::Radar
                | Role::EngStation => (2, 2),
                Role::MissileDefense => (3, 3),
                Role::Hydro | Role::Shield | Role::MissileSilo | Role::AirStaging => (6, 6),
                Role::Factory | Role::AirFactory | Role::Orbital => (8, 8),
                Role::NavalFactory => (12, 14),
                _ => (1, 1),
            },
            ext: {
                let mut cats = Vec::new();
                if role.is_structure() {
                    cats.push("STRUCTURE".to_string());
                    let sc = match role {
                        Role::Wall | Role::PointDefense | Role::AntiAir => "SIZE4",
                        Role::Extractor
                        | Role::Generator
                        | Role::MassStorage
                        | Role::EnergyStorage
                        | Role::Radar
                        | Role::EngStation => "SIZE4",
                        Role::MissileDefense => "SIZE8",
                        Role::Hydro | Role::Shield | Role::MissileSilo | Role::AirStaging => "SIZE12",
                        Role::Factory | Role::AirFactory | Role::Orbital => "SIZE16",
                        Role::NavalFactory => "SIZE20",
                        _ => "SIZE4",
                    };
                    cats.push(sc.to_string());
                    if matches!(role, Role::MissileSilo | Role::MissileDefense) {
                        cats.push("SILO".to_string());
                    }
                }
                let adjacency = match role {
                    Role::Generator => Some("T1PowerGeneratorAdjacencyBuffs".into()),
                    Role::Hydro => Some("HydrocarbonAdjacencyBuffs".into()),
                    Role::Extractor => Some("T1MassExtractorAdjacencyBuffs".into()),
                    Role::MassStorage => Some("T1MassStorageAdjacencyBuffs".into()),
                    Role::EnergyStorage => Some("T1EnergyStorageAdjacencyBuffs".into()),
                    _ => None,
                };
                UnitTypeExt {
                    transport_class: if matches!(role, Role::Mobile | Role::Engineer | Role::Commander) {
                        1
                    } else {
                        0
                    },
                    intercept_tactical: role == Role::MissileDefense,
                    intercept_reset: if role == Role::MissileDefense { 20 } else { 0 },
                    categories: cats,
                    adjacency,
                    has_buildable_category: role.is_factory() || role.is_builder() || role == Role::EngStation,
                    // FA's default `Intel.ReactivateTime` (10 s).
                    intel: IntelSpec { reactivate_ticks: 100, ..IntelSpec::default() },
                    ..UnitTypeExt::default()
                }
            },
        }
    }

    pub(crate) fn test_catalog() -> Catalog {
        let mut c = Catalog::default();
        for (k, ids, air_id, sh_id, fac2_id, t2u_id) in [
            ("red", ["RC", "RF", "RM", "RP", "RPD", "RRAD", "RENG", "RT", "RA"], "RAIR", "RSH", "RF2", "RT2"),
            ("blue", ["BC", "BF", "BM", "BP", "BPD", "BRAD", "BENG", "BT", "BA"], "BAIR", "BSH", "BF2", "BT2"),
        ] {
            let mut f1 = ty(ids[1], Role::Factory, 1000, 0, 0, 0);
            f1.upgrades_to = Some(fac2_id.into());
            c.types.insert(ids[0].into(), ty(ids[0], Role::Commander, 2000, 2, 20, 20));
            c.types.insert(ids[1].into(), f1);
            let mut f2 = ty(fac2_id, Role::Factory, 2200, 0, 0, 0);
            f2.tier = 2;
            c.types.insert(fac2_id.into(), f2);
            c.types.insert(ids[2].into(), ty(ids[2], Role::Extractor, 300, 0, 0, 0));
            c.types.insert(ids[3].into(), ty(ids[3], Role::Generator, 300, 0, 0, 0));
            c.types.insert(ids[4].into(), ty(ids[4], Role::PointDefense, 600, 0, 50, 26));
            c.types.insert(ids[5].into(), ty(ids[5], Role::Radar, 10, 0, 0, 0));
            c.types.insert(ids[6].into(), ty(ids[6], Role::Engineer, 150, 2, 0, 0));
            c.types.insert(ids[7].into(), ty(ids[7], Role::Mobile, 200, 4, 25, 16));
            let mut arty = ty(ids[8], Role::Mobile, 150, 3, 120, 30);
            arty.weapons[0].splash_radius = 2 * SCALE;
            arty.weapons[0].muzzle_velocity = 14 * SCALE / TICK_HZ as i64;
            arty.weapons[0].reset = 50;
            c.types.insert(ids[8].into(), arty);

            let mut air = ty(air_id, Role::Mobile, 180, 12, 30, 22);
            air.domain = NavDomain::Air;
            air.elevation = 16 * SCALE;
            air.motion = MotionSpec::default_for(NavDomain::Air, air.speed_per_tick, true);
            air.weapons[0].anti_air = true;
            c.types.insert(air_id.into(), air);
            c.types.insert(sh_id.into(), ty(sh_id, Role::Shield, 400, 0, 0, 0));
            let mut t2 = ty(t2u_id, Role::Mobile, 500, 4, 60, 22);
            t2.tier = 2;
            c.types.insert(t2u_id.into(), t2);

            c.factions.push(Faction {
                key: k.into(),
                commander: ids[0].into(),
                factory: ids[1].into(),
                extractor: ids[2].into(),
                generator: ids[3].into(),
                point_defense: ids[4].into(),
                radar: ids[5].into(),
                engineer: ids[6].into(),
                land_units: vec![ids[7].into(), ids[8].into()],
                air_factory: String::new(),
                naval_factory: String::new(),
                hydro: String::new(),
                mass_storage: String::new(),
                energy_storage: String::new(),
                shield: sh_id.into(),
                anti_air: String::new(),
                tac_missile: String::new(),
                strat_missile: String::new(),
                tac_defense: String::new(),
                strat_defense: String::new(),
                experimental: String::new(),
                t2_land_factory: fac2_id.into(),
                t3_land_factory: String::new(),
                t2_mex: String::new(),
                t3_mex: String::new(),
                t2_pgen: String::new(),
                t3_pgen: String::new(),
                t3_shield: String::new(),
                t2_engineer: String::new(),
                t3_engineer: String::new(),
                t2_land_units: vec![t2u_id.into()],
                t3_land_units: vec![],
                air_units: vec![air_id.into()],
                naval_units: vec![],
                ..Faction::default()
            });
        }
        c
    }

    pub(crate) fn test_world(seed: u64) -> Skirmish {
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mass = vec![(40 * SCALE, 40 * SCALE), (60 * SCALE, 40 * SCALE), (210 * SCALE, 210 * SCALE)];
        Skirmish::new(
            test_catalog(),
            grid,
            (256 * SCALE, 256 * SCALE),
            mass,
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
            ],
            seed,
        )
        .unwrap()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use super::synthetic::{test_catalog, test_world, ty};
    use super::*;

    #[test]
    fn bubble_shield_absorbs_damage_and_upgrades_preserve_position() {
        let mut w = test_world(99);
        let sh = w.spawn_unit(0, "RSH", (60 * SCALE, 50 * SCALE)).unwrap();
        let defender = w.spawn_unit(0, "RF", (64 * SCALE, 50 * SCALE)).unwrap();
        let attacker = w.spawn_unit(1, "BT", (72 * SCALE, 50 * SCALE)).unwrap();
        w.rebuild_spatial();
        w.issue(1, Command::Attack { units: vec![attacker], target: defender, queue: false });
        w.run(30);
        assert!(w.unit(sh).unwrap().shield_hp < w.unit(sh).unwrap().shield_max_hp, "shield absorbs hits");
        assert_eq!(w.unit(defender).unwrap().hp, w.unit(defender).unwrap().max_hp, "shielded factory unscathed");

        w.issue(0, Command::Upgrade { unit: defender, target_type: "RF2".into() });
        w.run(260);
        let upg = w.unit(defender).unwrap();
        assert_eq!(upg.type_id, "RF2");
        assert_eq!(upg.tier, 2);
    }

    /// SEB-136: a factory told to upgrade mid-production finishes its current unit
    /// first, then upgrades in the upgrade's own time — it never "completes" the
    /// upgrade as the produced unit, and the queued unit still rolls out.
    #[test]
    fn upgrading_factory_finishes_current_unit_then_upgrades_in_full_time() {
        let mut w = test_world(7);
        let fac = w.spawn_unit(0, "RF", (100 * SCALE, 100 * SCALE)).unwrap();
        let pos = w.unit(fac).unwrap().pos;
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 2 });
        w.run(5);
        assert!(w.unit(fac).unwrap().build.is_some(), "production underway");
        let t0 = w.tick();
        w.issue(0, Command::Upgrade { unit: fac, target_type: "RF2".into() });
        let mut changed_at = None;
        for _ in 0..3000 {
            w.step();
            if w.unit(fac).unwrap().type_id != "RF" {
                changed_at = Some(w.tick());
                break;
            }
        }
        let changed_at = changed_at.expect("factory type changes within 3000 ticks");
        let f = w.unit(fac).unwrap();
        assert_eq!(f.type_id, "RF2", "upgrades to the next-tier factory, not the produced unit");
        assert!(f.role.is_structure() && f.role.is_factory(), "still a factory");
        assert_eq!(f.pos, pos, "same position");
        let rt_count =
            |w: &Skirmish| w.units().filter(|u| u.army == 0 && u.type_id == "RT" && u.role == Role::Mobile).count();
        assert!(rt_count(&w) >= 1, "the in-production unit rolled out before the upgrade");
        // The queued second unit waits out the upgrade and resumes after it.
        for _ in 0..1500 {
            if rt_count(&w) >= 2 {
                break;
            }
            w.step();
        }
        assert_eq!(rt_count(&w), 2, "queued production resumes on the upgraded factory");
        // No faster than a clean upgrade (same seed, no production in the way).
        let mut clean = test_world(7);
        let cfac = clean.spawn_unit(0, "RF", (100 * SCALE, 100 * SCALE)).unwrap();
        clean.issue(0, Command::Upgrade { unit: cfac, target_type: "RF2".into() });
        let ct0 = clean.tick();
        let mut clean_at = None;
        for _ in 0..3000 {
            clean.step();
            if clean.unit(cfac).unwrap().type_id == "RF2" {
                clean_at = Some(clean.tick());
                break;
            }
        }
        let clean_at = clean_at.expect("clean upgrade completes");
        assert!(
            changed_at - t0 >= clean_at - ct0,
            "upgrade takes its full time ({} ticks vs clean {})",
            changed_at - t0,
            clean_at - ct0
        );
    }

    /// SEB-136: engineers assisting an upgrading factory speed the upgrade (and
    /// keep assisting across the morph, since assist orders target the unit id).
    #[test]
    fn assisted_upgrade_finishes_before_unassisted() {
        fn ticks_to_rf2(assist: bool) -> u64 {
            let mut w = test_world(7);
            let fac = w.spawn_unit(0, "RF", (100 * SCALE, 100 * SCALE)).unwrap();
            if assist {
                let eng = w.spawn_unit(0, "RENG", (108 * SCALE, 100 * SCALE)).unwrap();
                w.issue(0, Command::Assist { units: vec![eng], target: fac, queue: false });
            }
            w.issue(0, Command::Upgrade { unit: fac, target_type: "RF2".into() });
            let t0 = w.tick();
            for _ in 0..3000 {
                w.step();
                if w.unit(fac).unwrap().type_id == "RF2" {
                    return w.tick() - t0;
                }
            }
            panic!("upgrade completes");
        }
        let (helped, solo) = (ticks_to_rf2(true), ticks_to_rf2(false));
        assert!(helped < solo, "assisted ({helped}) beats solo ({solo})");
    }

    /// SEB-136: a non-producer told to upgrade while holding a stale foreign job
    /// (e.g. a superseded enhancement) drops the job and upgrades as its target
    /// type — it never adopts the foreign job as the upgrade.
    #[test]
    fn upgrading_structure_drops_stale_foreign_job() {
        let mut w = test_world(7);
        // Fixtures only ship RF→RF2: teach the extractor an upgrade target in-test.
        let mut rm2 = w.catalog.types["RM"].clone();
        rm2.id = "RM2".into();
        rm2.tier = 2;
        w.catalog.types.insert("RM2".into(), rm2);
        w.catalog.types.get_mut("RM").unwrap().upgrades_to = Some("RM2".into());
        let mex = w.spawn_unit(0, "RM", (60 * SCALE, 40 * SCALE)).unwrap();
        let pos = w.unit(mex).unwrap().pos;
        // Plant the stale job directly: it must never complete as the upgrade.
        let pn = w.next_project;
        w.next_project += 1;
        w.units.get_mut(&mex).unwrap().build = Some(BuildJob {
            unit_type: "RT".into(),
            x: pos.x,
            y: pos.y,
            project: crate::economy::ConstructionProject::new(pn, 50 * SCALE, 250 * SCALE, 200, 20),
            mass_point: None,
        });
        w.issue(0, Command::Upgrade { unit: mex, target_type: "RM2".into() });
        w.run(600);
        let m = w.unit(mex).unwrap();
        assert_eq!(m.type_id, "RM2", "upgrades as its target, not the stale job");
        assert!(m.role.is_structure(), "still a structure");
        assert_eq!(m.pos, pos, "same position");
    }

    #[test]
    fn air_domain_bypasses_wall_and_large_group_uses_flowfield() {
        let mut grid = PathGrid::new(64, 64, 4 * SCALE);
        for z in 0..64 {
            grid.set_blocked(32, z, true);
        }
        let mut w = Skirmish::new(
            test_catalog(),
            grid,
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (220 * SCALE, 220 * SCALE), team: 1 },
            ],
            7,
        )
        .unwrap();
        let fighter = w.spawn_unit(0, "RAIR", (40 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![fighter], x: 200 * SCALE, y: 100 * SCALE, queue: false });
        w.run(150);
        let f = w.unit(fighter).unwrap();
        assert!(f.pos.x > 160 * SCALE, "air unit flies cleanly over blocked wall");
        assert_eq!(f.altitude, 16 * SCALE);
    }

    /// Phase 28 fixture: open 256 m map (64×64 cells of 4 m) with a 1 m wall type `RWALL`.
    fn wall_world() -> Skirmish {
        let mut cat = test_catalog();
        let mut wall = ty("RWALL", Role::Wall, 4000, 0, 0, 0);
        wall.radius = SCALE / 2;
        cat.types.insert("RWALL".into(), wall);
        Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (236 * SCALE, 20 * SCALE), team: 1 },
            ],
            11,
        )
        .unwrap()
    }

    #[test]
    fn wall_line_blocks_land_pathing_until_destroyed() {
        let mut w = wall_world();
        // A 1 m-spaced wall line along x = 128 m, from z = 40 m to z = 200 m.
        let mut walls = Vec::new();
        for z in 40..200 {
            walls.push(w.spawn_unit(0, "RWALL", (128 * SCALE + SCALE / 2, z * SCALE + SCALE / 2)).unwrap());
        }
        let tank = w.spawn_unit(0, "RT", (100 * SCALE, 120 * SCALE)).unwrap();
        w.step();
        assert_eq!(w.wall_cell_count(), 40, "160 sections stamp a 40-cell line");
        assert!(w.grid().is_blocked(32, 30));
        w.issue(0, Command::Move { units: vec![tank], x: 156 * SCALE, y: 120 * SCALE, queue: false });
        let mut max_detour = 0i64;
        for _ in 0..1200 {
            w.step();
            let u = w.unit(tank).unwrap();
            assert!(!w.is_wall_cell((u.pos.x, u.pos.y)), "tank entered a wall cell at {:?}", u.pos);
            max_detour = max_detour.max((u.pos.y - 120 * SCALE).abs());
            if u.orders.is_empty() {
                break;
            }
        }
        let u = w.unit(tank).unwrap();
        assert_eq!((u.pos.x, u.pos.y), (156 * SCALE, 120 * SCALE), "tank reaches the far side");
        assert!(max_detour >= 70 * SCALE, "tank walks around the wall end (detour {max_detour})");

        // Destroying the walls re-opens the grid and frees the cells.
        for id in &walls {
            w.units.get_mut(id).unwrap().hp = 0;
        }
        w.step();
        w.step();
        assert_eq!(w.wall_cell_count(), 0);
        assert!(!w.grid().is_blocked(32, 30));
        w.issue(0, Command::Move { units: vec![tank], x: 100 * SCALE, y: 120 * SCALE, queue: false });
        for _ in 0..200 {
            w.step();
            let u = w.unit(tank).unwrap();
            assert!((u.pos.y - 120 * SCALE).abs() <= 2 * SCALE, "straight line once walls are gone");
        }
    }

    #[test]
    fn wall_spawned_on_unit_evicts_it_and_large_groups_reroute() {
        let mut w = wall_world();
        let tank = w.spawn_unit(0, "RT", (50 * SCALE + 200, 50 * SCALE + 200)).unwrap();
        w.spawn_unit(0, "RWALL", (50 * SCALE + SCALE / 2, 50 * SCALE + SCALE / 2)).unwrap();
        w.step();
        let u = w.unit(tank).unwrap();
        assert!(!w.is_wall_cell((u.pos.x, u.pos.y)), "tank pushed off the new wall cell");

        // A flow-field group (>= 6 movers) also respects a wall line built mid-route.
        let mut w = wall_world();
        let group: Vec<UnitId> =
            (0..8).map(|i| w.spawn_unit(0, "RT", (90 * SCALE + i * 2 * SCALE, 120 * SCALE)).unwrap()).collect();
        w.issue(0, Command::Move { units: group.clone(), x: 170 * SCALE, y: 120 * SCALE, queue: false });
        w.run(5);
        for z in 60..180 {
            w.spawn_unit(0, "RWALL", (130 * SCALE + SCALE / 2, z * SCALE + SCALE / 2)).unwrap();
        }
        for _ in 0..1500 {
            w.step();
            for id in &group {
                let u = w.unit(*id).unwrap();
                assert!(!w.is_wall_cell((u.pos.x, u.pos.y)), "group member {id} crossed the wall");
            }
        }
        assert!(group.iter().all(|id| w.unit(*id).unwrap().pos.x > 150 * SCALE), "group gets around the wall");
    }

    #[test]
    fn walls_are_last_resort_targets_and_do_not_hold_off_defeat() {
        let mut w = wall_world();
        let pd = w.spawn_unit(0, "RPD", (120 * SCALE, 150 * SCALE)).unwrap();
        let wall = w.spawn_unit(1, "RWALL", (124 * SCALE + SCALE / 2, 150 * SCALE + SCALE / 2)).unwrap();
        let tank = w.spawn_unit(1, "BT", (140 * SCALE, 150 * SCALE)).unwrap();
        w.run(20);
        assert!(w.unit(tank).is_none_or(|t| t.hp < t.max_hp), "PD shoots the tank first");
        assert_eq!(w.unit(wall).unwrap().hp, w.unit(wall).unwrap().max_hp, "wall ignored while a tank is in range");
        let _ = pd;

        // Annihilation: an army that only has walls left is defeated.
        let mut w = wall_world()
            .with_options(GameOptions { victory: VictoryCondition::Annihilation, ..GameOptions::default() });
        w.spawn_unit(1, "RWALL", (200 * SCALE + SCALE / 2, 200 * SCALE + SCALE / 2)).unwrap();
        let blue_acu = w.commander_of(1).unwrap().id;
        w.units.get_mut(&blue_acu).unwrap().hp = 0;
        w.run(3);
        assert!(w.army(1).unwrap().defeated, "walls alone do not keep an army alive");
        assert_eq!(w.result(), Some(GameResult::Victory(0)));
    }

    #[test]
    fn structure_boxes_accept_touching_and_reject_overlapping() {
        let mut w = wall_world();
        // 1×1 walls stand flush both before and after `step()` stamps path cells.
        w.spawn_unit(0, "RWALL", (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2)).unwrap();
        w.step();
        assert!(w.site_is_free("RWALL", 101 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2), "adjacent wall section");
        assert!(!w.site_is_free("RWALL", 100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2), "same spot");
        assert!(!w.site_is_free("RWALL", 101 * SCALE, 100 * SCALE + SCALE / 2), "overlapping by half a cell");

        // 2×2 generators stand flush edge-to-edge and corner-to-corner, never overlapping.
        w.spawn_unit(0, "RP", (60 * SCALE + SCALE / 2, 60 * SCALE + SCALE / 2)).unwrap();
        w.step();
        assert!(w.site_is_free("RP", 62 * SCALE + SCALE / 2, 60 * SCALE + SCALE / 2), "touching east edge");
        assert!(w.site_is_free("RP", 58 * SCALE + SCALE / 2, 60 * SCALE + SCALE / 2), "touching west edge");
        assert!(w.site_is_free("RP", 60 * SCALE + SCALE / 2, 62 * SCALE + SCALE / 2), "touching south edge");
        assert!(w.site_is_free("RP", 62 * SCALE + SCALE / 2, 62 * SCALE + SCALE / 2), "touching corner");
        assert!(!w.site_is_free("RP", 62 * SCALE + SCALE / 2 - 1, 60 * SCALE + SCALE / 2), "overlapping by 1 milli");
        assert!(!w.site_is_free("RP", 61 * SCALE + SCALE / 2, 60 * SCALE + SCALE / 2), "overlapping by 1 cell");

        // Non-square rectangular box (2×4): touching on X (2 m) vs Z (4 m).
        let mut rect = ty("RRECT", Role::Radar, 100, 0, 0, 0);
        rect.footprint_cells = (2, 4);
        rect.skirt_cells = (2, 4);
        rect.radius = 2 * SCALE;
        w.catalog.types.insert("RRECT".into(), rect);
        w.spawn_unit(0, "RRECT", (140 * SCALE, 140 * SCALE)).unwrap();
        w.step();
        assert!(w.site_is_free("RRECT", 142 * SCALE, 140 * SCALE), "touching along 2 m X span");
        assert!(!w.site_is_free("RRECT", 141 * SCALE, 140 * SCALE), "overlapping along X");
        assert!(w.site_is_free("RRECT", 140 * SCALE, 144 * SCALE), "touching along 4 m Z span");
        assert!(!w.site_is_free("RRECT", 140 * SCALE, 143 * SCALE), "overlapping along Z");

        // Per-cell site grid agrees with `site_is_free` and highlights only the overlapping cells.
        let partial = w.site_cell_grid("RRECT", 141 * SCALE, 140 * SCALE).unwrap();
        assert!(!partial.all_free());
        assert_eq!(partial.nx, 2);
        assert_eq!(partial.nz, 4);
        // Left column (ix=0) overlaps `[139, 141]`, right column (ix=1) is `[141, 142]` (free!).
        for iz in 0..4 {
            assert!(!partial.cell_free(0, iz), "overlapping column blocked");
            assert!(partial.cell_free(1, iz), "non-overlapping column free");
        }
        let flush = w.site_cell_grid("RRECT", 142 * SCALE, 140 * SCALE).unwrap();
        assert!(flush.all_free());
    }

    #[test]
    fn grid_snapping_odd_and_even_and_blueprint_skirts() {
        // Odd footprint snaps to cell centres (.5), even to cell corners (.0).
        assert_eq!(snap_grid_axis(0, 1), 500);
        assert_eq!(snap_grid_axis(999, 1), 500);
        assert_eq!(snap_grid_axis(1_000, 1), 1_500);
        assert_eq!(snap_grid_axis(100_200, 3), 100_500);
        assert_eq!(snap_grid_axis(100_500, 5), 100_500);

        assert_eq!(snap_grid_axis(0, 2), 0);
        assert_eq!(snap_grid_axis(499, 2), 0);
        assert_eq!(snap_grid_axis(500, 2), 1_000);
        assert_eq!(snap_grid_axis(100_400, 4), 100_000);
        assert_eq!(snap_grid_axis(100_600, 6), 101_000);

        // Blueprint parsing extracts Footprint.SizeX/Z and Physics.SkirtSizeX/Z faithfully.
        let mex_bp = blueprint::parse_blueprint(
            r#"UnitBlueprint {
                SizeX = 0.75, SizeY = 1.4, SizeZ = 0.75,
                Categories = { 'STRUCTURE', 'MASSEXTRACTION', 'TECH1', 'UEF' },
                Physics = { SkirtOffsetX = -0.5, SkirtOffsetZ = -0.5, SkirtSizeX = 2, SkirtSizeZ = 2 },
            }"#,
        )
        .unwrap();
        let mex = UnitType::from_blueprint("UEB1103", Role::Extractor, &mex_bp);
        assert_eq!(mex.footprint_cells, (1, 1));
        assert_eq!(mex.skirt_cells, (2, 2));
        assert_eq!(mex.snap_pos(581_300, 872_700), (581_500, 872_500));

        let smd_bp = blueprint::parse_blueprint(
            r#"UnitBlueprint {
                SizeX = 1.75, SizeY = 1.75, SizeZ = 1.75,
                Categories = { 'STRUCTURE', 'ANTIMISSILE', 'TECH3', 'UEF' },
                Physics = { SkirtOffsetX = -0.5, SkirtOffsetZ = -0.5, SkirtSizeX = 3, SkirtSizeZ = 3 },
            }"#,
        )
        .unwrap();
        let smd = UnitType::from_blueprint("UEB4302", Role::MissileDefense, &smd_bp);
        assert_eq!(smd.footprint_cells, (2, 2));
        assert_eq!(smd.skirt_cells, (3, 3));
        assert_eq!(smd.snap_pos(121_200, 99_800), (121_000, 100_000));

        let fac_bp = blueprint::parse_blueprint(
            r#"UnitBlueprint {
                SizeX = 4.2, SizeY = 0.6, SizeZ = 4.4,
                Footprint = { SizeX = 5, SizeZ = 5 },
                Categories = { 'STRUCTURE', 'FACTORY', 'LAND', 'TECH1', 'UEF' },
                Physics = { SkirtOffsetX = -1.5, SkirtOffsetZ = -1.5, SkirtSizeX = 8, SkirtSizeZ = 8 },
            }"#,
        )
        .unwrap();
        let fac = UnitType::from_blueprint("UEB0101", Role::Factory, &fac_bp);
        assert_eq!(fac.footprint_cells, (5, 5));
        assert_eq!(fac.skirt_cells, (8, 8));
        assert_eq!(fac.box_half(), (4 * SCALE, 4 * SCALE));
        assert_eq!(fac.snap_pos(89_100, 967_900), (89_500, 967_500));
    }

    #[test]
    fn four_storages_fit_flush_around_mex_and_pinwheel_pgens_around_fabricator() {
        let mut cat = test_catalog();
        let ms = ty("RMS", Role::MassStorage, 300, 0, 0, 0);
        let mut fab = ty("RFAB3", Role::Generator, 600, 0, 0, 0);
        fab.tier = 3;
        fab.mass_per_tick = 1200;
        fab.energy_per_tick = 0;
        fab.ext.maint_energy_per_tick = 350_000;
        fab.ext.categories = vec!["STRUCTURE".into(), "SIZE12".into()];
        fab.ext.adjacency = Some("T3MassFabricatorAdjacencyBuffs".into());
        fab.footprint_cells = (3, 3);
        fab.skirt_cells = (6, 6);
        fab.radius = 3 * SCALE;
        let mut pgen3 = ty("RP3", Role::Generator, 1000, 0, 0, 0);
        pgen3.tier = 3;
        pgen3.ext.categories = vec!["STRUCTURE".into(), "SIZE16".into()];
        pgen3.ext.adjacency = Some("T3PowerGeneratorAdjacencyBuffs".into());
        pgen3.footprint_cells = (5, 5);
        pgen3.skirt_cells = (8, 8);
        pgen3.radius = 4 * SCALE;
        cat.types.insert("RMS".into(), ms);
        cat.types.insert("RFAB3".into(), fab);
        cat.types.insert("RP3".into(), pgen3);
        cat.factions[0].mass_storage = "RMS".into();

        let mex_pos = (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![mex_pos],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (96 * SCALE, 100 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            17,
        )
        .unwrap();
        let mex_id = w.spawn_unit(0, "RM", mex_pos).unwrap();
        w.mass_claims[0] = Some(mex_id);
        w.step();

        let slots = w.adjacency_ring_slots(mex_id, "RMS");
        assert_eq!(slots.len(), 4);
        assert!(slots.iter().all(|&(_, ok)| ok), "all 4 flush storage slots are free: {slots:?}");
        let mex_box = w.unit(mex_id).unwrap().footprint_box();
        let ms_half = w.catalog.get("RMS").unwrap().box_half();
        for &(p, _) in &slots {
            let b = RectBox::from_center(p.0, p.1, ms_half);
            assert!(!b.overlaps(&mex_box), "storage must not overlap mex");
            assert!(b.touches_edge(&mex_box), "storage must stand flush against mex");
        }

        // Build all 4 storages on the ACU and verify they complete cleanly and boost the mex.
        let acu = w.commander_of(0).unwrap().id;
        w.armies[0].mass = 5_000 * SCALE;
        w.armies[0].energy = 50_000 * SCALE;
        for (i, &(p, _)) in slots.iter().enumerate() {
            assert!(w.apply_command_direct(
                0,
                Command::Build { builder: acu, unit_type: "RMS".into(), x: p.0, y: p.1, queue: i > 0 }
            ));
        }
        w.run(200);
        let built_ms: Vec<&Unit> = w.units().filter(|u| u.role == Role::MassStorage).collect();
        assert_eq!(built_ms.len(), 4, "all 4 flush storages completed");
        assert_eq!(w.unit(mex_id).unwrap().adj.mass_prod_ppm, 1_500_000, "4 adjacent storages = +50% (4 x +12.5%)");

        // T3 Mass Fabricator (6×6) ringed with T1 pgens (2×2 → 12 flush) & T3 pgens (8×8 → 4 pinwheel).
        let fab_id = w.spawn_unit(0, "RFAB3", (160 * SCALE + SCALE / 2, 160 * SCALE + SCALE / 2)).unwrap();
        w.step();
        let t1_ring = w.adjacency_ring_slots(fab_id, "RP");
        assert_eq!(t1_ring.len(), 12);
        assert!(t1_ring.iter().all(|&(_, ok)| ok));
        let t3_ring = w.adjacency_ring_slots(fab_id, "RP3");
        assert_eq!(t3_ring.len(), 4);
        assert!(t3_ring.iter().all(|&(_, ok)| ok));
        let fab_box = w.unit(fab_id).unwrap().footprint_box();
        let p3_half = w.catalog.get("RP3").unwrap().box_half();
        for (i, &(pa, _)) in t3_ring.iter().enumerate() {
            let ba = RectBox::from_center(pa.0, pa.1, p3_half);
            assert!(ba.touches_edge(&fab_box) && !ba.overlaps(&fab_box));
            for &(pb, _) in &t3_ring[i + 1..] {
                assert!(!ba.overlaps(&RectBox::from_center(pb.0, pb.1, p3_half)), "pinwheel slots never overlap");
            }
        }
    }

    /// Phase 29 fixture: `wall_world` plus a static projectile gun `RGUN` (25 dmg, 26 m,
    /// 3 m/tick shells, fixed mount) and an optional 10 m ridge along x = 128 m.
    fn ballistic_world(ridge: bool, gun: impl Fn(&mut WeaponType)) -> Skirmish {
        let mut w = wall_world();
        let mut g = ty("RGUN", Role::Mobile, 500, 0, 25, 26);
        g.weapons[0].beam = false;
        g.weapons[0].muzzle_velocity = 3 * SCALE;
        gun(&mut g.weapons[0]);
        w.catalog.types.insert("RGUN".into(), g);
        if ridge {
            let n = 257usize;
            let mut h = vec![0i64; n * n];
            for z in 0..n {
                h[z * n + 128] = 10 * SCALE;
            }
            w.set_terrain(HeightField::from_samples(256, 256, SCALE, h));
        }
        w
    }

    #[test]
    fn ridge_soaks_shells_and_beams_but_open_ground_does_not() {
        for beam in [false, true] {
            for ridge in [true, false] {
                let mut w = ballistic_world(ridge, |wt| wt.beam = beam);
                w.spawn_unit(0, "RGUN", (116 * SCALE, 150 * SCALE)).unwrap();
                let target = w.spawn_unit(1, "BT", (139 * SCALE, 150 * SCALE)).unwrap();
                w.run(60);
                assert!(w.shots_fired() > 0, "gun fires (beam={beam}, ridge={ridge})");
                let t = w.unit(target);
                let hurt = t.is_none_or(|t| t.hp < t.max_hp);
                assert_eq!(hurt, !ridge, "beam={beam} ridge={ridge}: target hurt={hurt}");
            }
        }
    }

    #[test]
    fn turrets_slew_before_firing_within_tolerance() {
        // 50 mrad/tick: turning from +z (yaw 0) to face -z (yaw π) takes ~63 ticks.
        let mut w = ballistic_world(false, |wt| {
            wt.turret_yaw_speed = 50;
            wt.firing_tolerance = 35;
        });
        let gun = w.spawn_unit(0, "RGUN", (100 * SCALE, 150 * SCALE)).unwrap();
        w.spawn_unit(1, "BT", (100 * SCALE, 130 * SCALE)).unwrap();
        w.run(55);
        assert_eq!(w.shots_fired(), 0, "still slewing");
        assert!(combat::wrap_mrad(w.unit(gun).unwrap().weapons[0].yaw).abs() > 2_500, "turned most of the way");
        w.run(20);
        assert!(w.shots_fired() > 0, "fires once aimed");
    }

    /// SEB-5 fixture: mobile beam gun `GUN` (25 dmg, 26 m) at (100, 150) with its hull
    /// facing `face`, and a hold-fire enemy tank as the target at (100, 130).
    fn arc_world(speed: i64, face: (i64, i64), gun: impl Fn(&mut WeaponType)) -> (Skirmish, UnitId, UnitId) {
        let mut w = wall_world();
        let mut g = ty("GUN", Role::Mobile, 500, speed, 25, 26);
        gun(&mut g.weapons[0]);
        w.catalog.types.insert("GUN".into(), g);
        let gpos = (100 * SCALE, 150 * SCALE);
        let gun = w.spawn_unit(0, "GUN", gpos).unwrap();
        let target = w.spawn_unit(1, "BT", (100 * SCALE, 130 * SCALE)).unwrap();
        w.units.get_mut(&target).unwrap().fire_state = FireState::HoldFire;
        w.bench_hold(gun, gpos, Some(face), false);
        (w, gun, target)
    }

    #[test]
    fn turret_arc_holds_fire_past_its_edge_and_turns_to_bear() {
        let narrow = |wt: &mut WeaponType| {
            wt.turret_yaw_speed = 157;
            wt.turret_center_mrad = 0;
            wt.turret_range_mrad = 175; // ±10°
        };
        // Facing the target: fires inside its arc.
        let (mut w, _, _) = arc_world(3, (100 * SCALE, 130 * SCALE), narrow);
        w.run(30);
        assert!(w.shots_fired() > 0, "fires inside its arc");

        // 90° off without a slave flag: holds fire, turns the hull to bring the
        // turret to bear (FA land units face their attack target; every narrow FA
        // turret faces forward), then fires.
        let (mut w, _, _) = arc_world(3, (120 * SCALE, 150 * SCALE), narrow);
        w.run(5);
        assert_eq!(w.shots_fired(), 0, "holds fire while turning");
        w.run(60);
        assert!(w.shots_fired() > 0, "turns to bear, then fires");

        // The FA pattern for a narrow turret (Blaze: turret ±10°, slave ±5°): the hull
        // faces the target, then the turret aims the last degrees.
        let (mut w, gun, _) = arc_world(3, (120 * SCALE, 150 * SCALE), |wt| {
            narrow(wt);
            wt.slave_to_body = true;
            wt.slave_arc_mrad = 87;
        });
        w.run(5);
        assert_eq!(w.shots_fired(), 0, "holds fire while turning");
        w.run(60);
        assert!(w.shots_fired() > 0, "turns to bear, then fires");
        let want = combat::atan2_mrad(0, -20 * SCALE);
        let heading = w.unit(gun).unwrap().heading_mrad;
        assert!(combat::wrap_mrad(heading - want).abs() <= 87, "faces into the slave arc");

        // 90° off with no drive: never fires; the turret sits at the arc edge.
        let (mut w, gun, _) = arc_world(0, (120 * SCALE, 150 * SCALE), narrow);
        w.run(60);
        assert_eq!(w.shots_fired(), 0, "immobile gun never bears");
        let u = w.unit(gun).unwrap();
        assert_eq!(u.weapons[0].yaw, combat::wrap_mrad(u.heading_mrad + 175), "turret clamped at the arc edge");
    }

    #[test]
    fn slaved_fixed_weapon_needs_body_facing() {
        // ±5° slave arc: fires facing the target, turns to bear from 90° off.
        let slave5 = |wt: &mut WeaponType| {
            wt.slave_to_body = true;
            wt.slave_arc_mrad = 87;
        };
        let (mut w, _, _) = arc_world(3, (100 * SCALE, 130 * SCALE), slave5);
        w.run(30);
        assert!(w.shots_fired() > 0, "fires facing the target");
        let (mut w, gun, _) = arc_world(3, (120 * SCALE, 150 * SCALE), slave5);
        w.run(3);
        assert_eq!(w.shots_fired(), 0, "holds fire across the hull");
        w.run(60);
        assert!(w.shots_fired() > 0, "turns to bear, then fires");
        let want = combat::atan2_mrad(0, -20 * SCALE);
        let heading = w.unit(gun).unwrap().heading_mrad;
        assert!(combat::wrap_mrad(heading - want).abs() <= 87, "faces into the slave arc");

        // No slave arc: the body must face exactly (within firing tolerance).
        let (mut w, _, _) = arc_world(3, (100 * SCALE, 130 * SCALE), |wt| {
            wt.slave_to_body = true;
        });
        w.run(10);
        assert!(w.shots_fired() > 0, "fires facing exactly");
        let (mut w, gun, _) = arc_world(3, (100 * SCALE, 130 * SCALE), |wt| {
            wt.slave_to_body = true;
        });
        w.units.get_mut(&gun).unwrap().heading_mrad += 87; // 5° off
        w.run(1);
        assert_eq!(w.shots_fired(), 0, "5° off does not bear without an arc");
        w.run(30);
        assert!(w.shots_fired() > 0, "turns the last degrees, then fires");
    }

    #[test]
    fn heading_arc_gates_rear_and_side_guns() {
        // A stern gun (180° ± 150°) stays silent chasing, fires abeam.
        let stern = |wt: &mut WeaponType| {
            wt.heading_center_mrad = 3142;
            wt.heading_range_mrad = 2618;
        };
        let (mut w, gun, _) = arc_world(3, (100 * SCALE, 130 * SCALE), stern);
        w.units.get_mut(&gun).unwrap().heading_mrad += 262; // 15° off the target
        let pinned = w.unit(gun).unwrap().heading_mrad;
        w.run(60);
        assert_eq!(w.shots_fired(), 0, "stern gun silent on a target dead ahead");
        assert_eq!(w.unit(gun).unwrap().heading_mrad, pinned, "heading arcs do not turn the hull");
        let (mut w, _, _) = arc_world(3, (120 * SCALE, 150 * SCALE), stern);
        w.run(30);
        assert!(w.shots_fired() > 0, "stern gun fires abeam");

        // A bow gun (0° ± 150°) fires ahead and abeam, not astern.
        let bow = |wt: &mut WeaponType| {
            wt.heading_center_mrad = 0;
            wt.heading_range_mrad = 2618;
        };
        let (mut w, _, _) = arc_world(3, (120 * SCALE, 150 * SCALE), bow);
        w.run(30);
        assert!(w.shots_fired() > 0, "bow gun fires abeam");
    }

    #[test]
    fn unknown_heading_fires_freely_despite_arcs() {
        // A fresh unit has no hull heading yet; its weapons bear (as the Phase 59 arc
        // does) until movement pins one down.
        let mut w = wall_world();
        let mut g = ty("GUN", Role::Mobile, 500, 3, 25, 26);
        g.weapons[0].turret_yaw_speed = 157;
        g.weapons[0].turret_range_mrad = 175;
        g.weapons[0].slave_to_body = true;
        g.weapons[0].slave_arc_mrad = 87;
        g.weapons[0].heading_range_mrad = 524;
        w.catalog.types.insert("GUN".into(), g);
        w.spawn_unit(0, "GUN", (100 * SCALE, 150 * SCALE)).unwrap();
        let target = w.spawn_unit(1, "BT", (100 * SCALE, 130 * SCALE)).unwrap();
        w.units.get_mut(&target).unwrap().fire_state = FireState::HoldFire;
        w.run(30);
        assert!(w.shots_fired() > 0, "fires with an unknown heading");
    }

    #[test]
    fn arcs_parsed_from_blueprint() {
        let parse = |src: &str| {
            let root = blueprint::parse_blueprint(src).unwrap();
            UnitType::from_blueprint("T", Role::Mobile, &root)
        };
        let land = |w: &str| {
            format!(
                "UnitBlueprint {{ Categories = {{'UEF','MOBILE','LAND'}}, Physics = {{ MaxSpeed = 3, MotionType = 'RULEUMT_Land' }}, Weapon = {{ {w} }} }}"
            )
        };
        let t = parse(&land(
            "{ Label = 'Gun', Damage = 10, MaxRadius = 20, RateOfFire = 1, Turreted = true, TurretBoneYaw = 'Turret', TurretYaw = 10, TurretYawRange = 30, TurretYawSpeed = 90, SlavedToBody = true, SlavedToBodyArcRange = 25, HeadingArcCenter = 10, HeadingArcRange = 40, FireTargetLayerCapsTable = { Land = 'Land' } }",
        ));
        let wt = &t.weapons[0];
        assert_eq!((wt.turret_center_mrad, wt.turret_range_mrad), (175, 524));
        assert!(wt.slave_to_body);
        assert_eq!(wt.slave_arc_mrad, 436);
        assert_eq!((wt.heading_center_mrad, wt.heading_range_mrad), (175, 698));

        // A fixed weapon gets no turret arc (FA gives it no aim controller).
        let t = parse(&land(
            "{ Label = 'Rack', Damage = 10, MaxRadius = 20, RateOfFire = 1, Turreted = false, TurretYaw = 10, TurretYawRange = 20, FireTargetLayerCapsTable = { Land = 'Land' } }",
        ));
        assert_eq!((t.weapons[0].turret_center_mrad, t.weapons[0].turret_range_mrad), (0, 0));

        // Full-circle ranges are unrestricted.
        let t = parse(&land(
            "{ Label = 'Gun', Damage = 10, MaxRadius = 20, RateOfFire = 1, Turreted = true, TurretBoneYaw = 'Turret', TurretYawRange = 180, HeadingArcCenter = 0, HeadingArcRange = 360, FireTargetLayerCapsTable = { Land = 'Land' } }",
        ));
        assert_eq!((t.weapons[0].turret_range_mrad, t.weapons[0].heading_range_mrad), (0, 0));

        // A heading arc replaces the winged-air fallback cone.
        let air = parse(
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR'}, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 10, MinAirspeed = 10, TurnSpeed = 1, Winged = true }, Weapon = { { Label = 'Torpedo', Damage = 50, MaxRadius = 40, RateOfFire = 0.5, Turreted = false, HeadingArcCenter = 0, HeadingArcRange = 30, FireTargetLayerCapsTable = { Water = 'Water' } } } }",
        );
        assert_eq!(air.weapons[0].forward_arc_mrad, 0);
        assert_eq!((air.weapons[0].heading_center_mrad, air.weapons[0].heading_range_mrad), (0, 524));
    }

    #[test]
    fn arcs_are_deterministic_across_thread_counts() {
        // The arc gates and hull turning run in the sequential weapon pass: 1 thread and
        // N threads reach the same hash, and the same run twice reaches it again.
        let run_with = |threads: usize| {
            let (mut w, _, _) = arc_world(3, (120 * SCALE, 150 * SCALE), |wt| {
                wt.turret_yaw_speed = 157;
                wt.turret_center_mrad = 0;
                wt.turret_range_mrad = 175;
                wt.slave_to_body = true;
                wt.slave_arc_mrad = 87;
            });
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            w.run(100);
            assert!(w.shots_fired() > 0, "turned and fired");
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    /// SEB-5 on FA data: parsed arcs of a Blaze, an MML, a frigate and a torpedo bomber,
    /// and a frigate's stern gun staying silent on a target dead ahead.
    #[test]
    fn fa_firing_arcs_match_blueprint_data() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let weapon = |id: &str, label: &str| {
            cat.get(id)
                .unwrap_or_else(|| panic!("{id} in catalog"))
                .weapons
                .iter()
                .find(|x| x.label == label)
                .unwrap_or_else(|| panic!("{id} {label}"))
                .clone()
        };
        // Blaze: turret ±10° with a ±5° body slave.
        let blaze = weapon("UAL0201", "MainGun");
        assert!((blaze.turret_center_mrad, blaze.turret_range_mrad) == (0, 175));
        assert!(blaze.slave_to_body && blaze.slave_arc_mrad == 87);
        // MML: fixed, slaved with no arc (faces exactly).
        let mml = weapon("UEL0111", "MissileWeapon");
        assert!(mml.slave_to_body && mml.slave_arc_mrad == 0 && mml.turret_yaw_speed == 0);
        // Aeon frigate stern gun: 180° ± 150° with a ±145° slave.
        let stern = weapon("UAS0103", "MainGun2");
        assert!((stern.heading_center_mrad, stern.heading_range_mrad) == (3142, 2618));
        assert!(stern.slave_to_body && stern.slave_arc_mrad == 2531);
        // Torpedo bomber: fixed torpedo on a ±30° heading arc, no fallback cone.
        let torp = weapon("UAA0204", "Bomb");
        assert!((torp.heading_center_mrad, torp.heading_range_mrad) == (0, 524));
        assert_eq!(torp.forward_arc_mrad, 0);
        let (bow_slot, stern_slot) = (weapon("UAS0103", "MainGun").bp_slot, stern.bp_slot);

        // Live: the bow gun fires dead ahead while the stern gun holds fire.
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let setups = [
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (236 * SCALE, 20 * SCALE), team: 1 },
        ];
        let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 11).unwrap();
        let a = (100 * SCALE, 150 * SCALE);
        let b = (100 * SCALE, 120 * SCALE);
        let frigate = w.spawn_unit(0, "UAS0103", a).unwrap();
        let foe = w.spawn_unit(1, "UES0103", b).unwrap();
        w.units.get_mut(&foe).unwrap().fire_state = FireState::HoldFire;
        w.bench_hold(frigate, a, Some(b), false);
        w.bench_hold(foe, b, Some(a), false);
        // Pre-aimed turrets: the bearing gates decide the first tick, not the slew.
        let bearing = combat::atan2_mrad(b.0 - a.0, b.1 - a.1);
        for ws in &mut w.units.get_mut(&frigate).unwrap().weapons {
            ws.yaw = bearing;
        }
        w.run(3);
        let guns = &w.unit(frigate).unwrap().weapons;
        let bow_idx = guns.iter().position(|x| x.bp_slot == bow_slot).unwrap();
        let stern_idx = guns.iter().position(|x| x.bp_slot == stern_slot).unwrap();
        assert!(guns[bow_idx].cooldown > 0, "bow gun fires dead ahead");
        assert_eq!(guns[stern_idx].cooldown, 0, "stern gun holds fire dead ahead");
    }

    #[test]
    fn bench_hold_pins_winged_aircraft_still_for_measurement() {
        let root = blueprint::parse_blueprint(
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','ANTIAIR','HIGHALTAIR'}, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 15, MinAirspeed = 10, TurnSpeed = 1.5, CombatTurnSpeed = 1.5, BankFactor = 2, BreakOffDistance = 5, BreakOffTrigger = 15, Winged = true }, Weapon = { { Label = 'Rail', Damage = 50, MaxRadius = 25, RateOfFire = 1, Turreted = true, TurretYawRange = 55, FireTargetLayerCapsTable = { Air = 'Air' } } } }",
        )
        .unwrap();
        let t = UnitType::from_blueprint("JET", Role::Mobile, &root);
        assert!(t.motion.winged);
        let mut w = wall_world();
        w.catalog.types.insert("JET".into(), t);
        // Unheld: orbits (moves and turns).
        let free = w.spawn_unit(0, "JET", (100 * SCALE, 150 * SCALE)).unwrap();
        w.run(20);
        let u = w.unit(free).unwrap();
        assert!(u.moving && (u.pos.x != 100 * SCALE || u.pos.y != 150 * SCALE), "unheld winged air orbits");
        // Held: stays pinned exactly (benches measure arcs on the pinned heading).
        let pos = (200 * SCALE, 150 * SCALE);
        let jet = w.spawn_unit(0, "JET", pos).unwrap();
        w.bench_hold(jet, pos, Some((pos.0, pos.1 - 10 * SCALE)), false);
        let pinned = w.unit(jet).unwrap().heading_mrad;
        w.run(20);
        let u = w.unit(jet).unwrap();
        assert!(!u.moving && u.pos.x == pos.0 && u.pos.y == pos.1, "held winged air stays put");
        assert_eq!(u.heading_mrad, pinned, "held heading stays pinned");
    }

    #[test]
    fn acquisition_prefers_priority_class_over_distance() {
        let mut w = wall_world();
        // Shooter prefers TECH3 MOBILE, then TECH1 MOBILE, then anything.
        let mut gun = ty("GUN", Role::Mobile, 500, 0, 25, 30);
        gun.weapons[0].target_priorities =
            ["TECH3 MOBILE", "TECH1 MOBILE", "ALLUNITS"].iter().map(|s| CatExpr::parse_fa(s)).collect();
        let gun2 = ty("GUN2", Role::Mobile, 500, 0, 25, 30);
        let mut t1 = ty("T1", Role::Mobile, 500, 0, 0, 0);
        t1.ext.categories = vec!["TECH1".into(), "MOBILE".into()];
        let mut t3 = ty("T3", Role::Mobile, 500, 0, 0, 0);
        t3.ext.categories = vec!["TECH3".into(), "MOBILE".into()];
        w.catalog.types.insert("GUN".into(), gun);
        w.catalog.types.insert("GUN2".into(), gun2);
        w.catalog.types.insert("T1".into(), t1);
        w.catalog.types.insert("T3".into(), t3);
        w.rebuild_target_priority_tables();
        let gpos = (100 * SCALE, 150 * SCALE);
        let gun = w.spawn_unit(0, "GUN", gpos).unwrap();
        let gun2 = w.spawn_unit(0, "GUN2", (102 * SCALE, 150 * SCALE)).unwrap();
        let near = w.spawn_unit(1, "T1", (100 * SCALE, 140 * SCALE)).unwrap();
        let far = w.spawn_unit(1, "T3", (100 * SCALE, 125 * SCALE)).unwrap();
        w.run(15);
        assert_eq!(w.unit(gun).unwrap().last_shot.map(|(t, _)| t), Some(far), "priority class beats distance");
        assert_eq!(w.unit(gun2).unwrap().last_shot.map(|(t, _)| t), Some(near), "list-less shooter takes the nearest");
    }

    #[test]
    fn acquisition_priorities_are_deterministic_across_thread_counts() {
        let run_with = |threads: usize| {
            let mut w = wall_world();
            let mut gun = ty("GUN", Role::Mobile, 500, 0, 25, 30);
            gun.weapons[0].target_priorities =
                ["TECH3 MOBILE", "ALLUNITS"].iter().map(|s| CatExpr::parse_fa(s)).collect();
            let mut t1 = ty("T1", Role::Mobile, 500, 0, 0, 0);
            t1.ext.categories = vec!["TECH1".into(), "MOBILE".into()];
            let mut t3 = ty("T3", Role::Mobile, 500, 0, 0, 0);
            t3.ext.categories = vec!["TECH3".into(), "MOBILE".into()];
            w.catalog.types.insert("GUN".into(), gun);
            w.catalog.types.insert("T1".into(), t1);
            w.catalog.types.insert("T3".into(), t3);
            w.rebuild_target_priority_tables();
            // 130 armed units: the parallel acquisition path (threshold 128).
            for i in 0..130 {
                w.spawn_unit(0, "GUN", ((20 + i % 20) * SCALE, (40 + i / 20) * SCALE)).unwrap();
            }
            w.spawn_unit(1, "T1", (25 * SCALE, 60 * SCALE)).unwrap();
            w.spawn_unit(1, "T3", (30 * SCALE, 62 * SCALE)).unwrap();
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            w.run(20);
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    /// SEB-11 on FA data: a T1 tank's list ranks MOBILE above STRUCTURE DEFENSE, so it
    /// shoots a far tank while a near point defense stands untouched.
    #[test]
    fn fa_target_priorities_prefer_mobiles_over_defenses() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let setups = [
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (236 * SCALE, 20 * SCALE), team: 1 },
        ];
        let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 12).unwrap();
        // Parsed: the list and the precomputed classes.
        let list = w.catalog.get("UEL0101").unwrap().target_priority_list;
        assert_ne!(list, u32::MAX);
        assert_eq!(w.catalog.target_priority_lists[list as usize].len(), 5);
        let class = |id: &str| {
            let t = w.catalog.get(id).unwrap().type_idx as usize;
            w.catalog.target_priority_classes[list as usize][t]
        };
        assert_eq!(class("UEL0101"), 1, "MOBILE is class 1");
        assert_eq!(class("UEB2101"), 2, "STRUCTURE DEFENSE is class 2");
        // Live: near PD at 12 m off to the side, far tank at 18 m; the tank takes the hits.
        let shooter = w.spawn_unit(0, "UEL0101", (100 * SCALE, 150 * SCALE)).unwrap();
        let pd = w.spawn_unit(1, "UEB2101", (112 * SCALE, 150 * SCALE)).unwrap();
        let tank = w.spawn_unit(1, "UEL0101", (100 * SCALE, 132 * SCALE)).unwrap();
        w.units.get_mut(&pd).unwrap().fire_state = FireState::HoldFire;
        w.units.get_mut(&tank).unwrap().fire_state = FireState::HoldFire;
        let (pd_hp, tank_hp) = (w.unit(pd).unwrap().hp, w.unit(tank).unwrap().hp);
        w.run(40);
        assert!(w.shots_fired() > 0, "shooter fires");
        assert_eq!(w.unit(shooter).unwrap().last_shot.map(|(t, _)| t), Some(tank));
        assert!(w.unit(tank).unwrap().hp < tank_hp, "far tank damaged");
        assert_eq!(w.unit(pd).unwrap().hp, pd_hp, "near PD untouched");
    }

    #[test]
    fn attack_move_stops_turns_and_resumes_with_a_slaved_weapon() {
        // Stop-and-shoot with SEB-5 facing: the gun halts in range, turns onto the target
        // across its hull (it could never fire on the march heading), kills it, and moves on.
        let mut w = wall_world();
        let mut g = ty("GUN", Role::Mobile, 500, 6, 25, 26);
        g.weapons[0].slave_to_body = true;
        g.weapons[0].slave_arc_mrad = 87;
        w.catalog.types.insert("GUN".into(), g);
        let gun = w.spawn_unit(0, "GUN", (60 * SCALE, 60 * SCALE)).unwrap();
        let foe = w.spawn_unit(1, "BT", (130 * SCALE, 75 * SCALE)).unwrap();
        w.units.get_mut(&foe).unwrap().fire_state = FireState::HoldFire;
        w.issue(0, Command::AttackMove { units: vec![gun], x: 200 * SCALE, y: 60 * SCALE, queue: false });
        w.run(600);
        assert!(w.shots_fired() > 0, "stopped and fired across the hull");
        assert!(w.unit(foe).is_none(), "killed the blocker");
        let u = w.unit(gun).unwrap();
        assert!(u.orders.is_empty(), "attack-move completes");
        let d = dist_sq((u.pos.x, u.pos.y), (200 * SCALE, 60 * SCALE));
        assert!(d < (10 * SCALE as i128) * (10 * SCALE as i128), "resumed to the goal");
    }

    #[test]
    fn circling_uses_its_blueprint_turn_multiplier() {
        // Same saturated ~110° steering error: mult 3 turns 3× the base rate per tick.
        for (mult, want) in [(1000, 52), (3000, 156)] {
            let mut w = wall_world();
            let mut g = ty("SHIP", Role::Mobile, 500, 12, 25, 22);
            g.domain = NavDomain::Air;
            g.elevation = 15 * SCALE;
            g.motion = MotionSpec::default_for(NavDomain::Air, g.speed_per_tick, false);
            g.motion.circling_air = true;
            g.motion.turn_rate_mrad = 52;
            g.motion.circling_turn_mult_milli = mult;
            w.catalog.types.insert("SHIP".into(), g);
            let ship = w.spawn_unit(0, "SHIP", (100 * SCALE, 150 * SCALE)).unwrap();
            let foe = w.spawn_unit(1, "BT", (100 * SCALE, 130 * SCALE)).unwrap();
            w.units.get_mut(&foe).unwrap().fire_state = FireState::HoldFire;
            {
                let u = w.units.get_mut(&ship).unwrap();
                u.heading_mrad = 0;
                u.heading_init = true;
            }
            w.issue(0, Command::Attack { units: vec![ship], target: foe, queue: false });
            w.run(1);
            let h = w.unit(ship).unwrap().heading_mrad;
            assert_eq!(h.abs(), want, "mult {mult} turns {want} mrad in one tick");
        }
        // FA data: gunships carry CirclingTurnMult 3.
        let root = blueprint::parse_blueprint(
            "UnitBlueprint { Categories = {'AEON','MOBILE','AIR'}, Physics = { MaxSpeed = 8, MotionType = 'RULEUMT_Air' }, Air = { MaxAirspeed = 8, MinAirspeed = 3, CirclingTurnMult = 3 }, Weapon = { { Label = 'Gun', Damage = 10, MaxRadius = 20, RateOfFire = 1, FireTargetLayerCapsTable = { Land = 'Land' } } } }",
        )
        .unwrap();
        let t = UnitType::from_blueprint("T", Role::Mobile, &root);
        assert!(t.motion.circling_air);
        assert_eq!(t.motion.circling_turn_mult_milli, 3000);
    }

    #[test]
    fn shells_hit_the_first_enemy_on_their_path_and_lead_movers() {
        let mut w = ballistic_world(false, |_| {});
        w.spawn_unit(0, "RGUN", (100 * SCALE, 150 * SCALE)).unwrap();
        let wall = w.spawn_unit(1, "RWALL", (110 * SCALE, 150 * SCALE)).unwrap();
        let tank = w.spawn_unit(1, "BT", (120 * SCALE, 150 * SCALE)).unwrap();
        w.run(40);
        let wl = w.unit(wall).unwrap();
        assert!(wl.hp < wl.max_hp, "wall in the line of fire soaks the shells");
        let t = w.unit(tank).unwrap();
        assert_eq!(t.hp, t.max_hp, "tank behind the wall is untouched");

        // A crossing target is still hit thanks to target leading; without leading the
        // slow shells land behind it.
        let mut hits = [0i64; 2];
        for (i, lead) in [true, false].into_iter().enumerate() {
            let mut w = ballistic_world(false, |wt| {
                wt.lead_target = lead;
                wt.muzzle_velocity = SCALE;
            });
            w.spawn_unit(0, "RGUN", (100 * SCALE, 100 * SCALE)).unwrap();
            let runner = w.spawn_unit(1, "BT", (120 * SCALE, 85 * SCALE)).unwrap();
            w.issue(1, Command::Move { units: vec![runner], x: 120 * SCALE, y: 200 * SCALE, queue: false });
            w.run(70);
            hits[i] = w.unit(runner).map_or(i64::MAX, |u| u.max_hp - u.hp);
        }
        assert!(hits[0] > hits[1], "leading lands more damage ({} vs {})", hits[0], hits[1]);
    }

    #[test]
    fn aa_flak_bursts_hit_air_only_never_the_ground() {
        // SEB-3: a T2-style flak shell (AA splash) bursts over its air target. The
        // blast damages the air unit but never surface units underneath it.
        let mut cat = test_catalog();
        // Hovering (non-winged) target: winged fighters never hold still, even
        // without orders, which would make burst coverage non-deterministic.
        let bair = cat.types.get_mut("BAIR").unwrap();
        bair.motion.winged = false;
        bair.motion.min_speed_per_tick = 0;
        let mut flak = ty("RAA", Role::AntiAir, 800, 0, 50, 48);
        flak.weapons[0].beam = false;
        flak.weapons[0].splash_radius = 3 * SCALE;
        flak.weapons[0].muzzle_velocity = 5 * SCALE;
        cat.types.insert("RAA".into(), flak);
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
            ],
            99,
        )
        .unwrap();
        let gun = w.spawn_unit(0, "RAA", (60 * SCALE, 50 * SCALE)).unwrap();
        let air = w.spawn_unit(1, "BAIR", (100 * SCALE, 50 * SCALE)).unwrap();
        let tank = w.spawn_unit(1, "BT", (100 * SCALE, 50 * SCALE)).unwrap();
        w.rebuild_spatial();
        w.issue(0, Command::Attack { units: vec![gun], target: air, queue: false });
        for _ in 0..300 {
            w.step();
            if w.unit(air).is_none_or(|u| u.hp < u.max_hp) {
                break;
            }
        }
        assert!(w.shots_fired() > 0, "flak fired at the air unit");
        assert!(w.unit(air).is_none_or(|u| u.hp < u.max_hp), "air target takes flak damage");
        // The burst covered the tank: the air target held overhead the whole time.
        if let Some(a) = w.unit(air) {
            let d2 = dist_sq((a.pos.x, a.pos.y), (100 * SCALE, 50 * SCALE));
            assert!(d2 <= (4 * SCALE as i128) * (4 * SCALE as i128), "air held overhead (d2={d2})");
        }
        let t = w.unit(tank).unwrap();
        assert_eq!(t.hp, t.max_hp, "ground unit under an AA burst is untouched");
    }

    #[test]
    fn structures_block_pathing_and_factories_roll_units_off() {
        let mut w = wall_world();
        let fac = w.spawn_unit(0, "RF", (128 * SCALE, 120 * SCALE)).unwrap();
        w.step();
        assert!(w.is_wall_cell((128 * SCALE, 120 * SCALE)), "factory footprint blocks its centre cell");
        let tank = w.spawn_unit(0, "RT", (110 * SCALE, 120 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![tank], x: 146 * SCALE, y: 120 * SCALE, queue: false });
        for _ in 0..400 {
            w.step();
            let u = w.unit(tank).unwrap();
            assert!(!w.is_wall_cell((u.pos.x, u.pos.y)), "tank walked into the factory at {:?}", u.pos);
        }
        assert_eq!(w.unit(tank).unwrap().pos, Vec2 { x: 146 * SCALE, y: 120 * SCALE });

        // Wall the factory's exit side; the produced unit still rolls off onto open ground.
        for x in 120..137 {
            w.spawn_unit(0, "RWALL", (x * SCALE + SCALE / 2, 125 * SCALE + SCALE / 2)).unwrap();
        }
        w.armies[0].mass = 10_000 * SCALE;
        w.armies[0].energy = 100_000 * SCALE;
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 });
        let before: Vec<UnitId> = w.units().map(|u| u.id).collect();
        w.run(60);
        let fresh: Vec<&Unit> = w.units().filter(|u| !before.contains(&u.id) && u.role == Role::Mobile).collect();
        assert_eq!(fresh.len(), 1, "one tank produced");
        assert!(!w.is_wall_cell((fresh[0].pos.x, fresh[0].pos.y)), "rolled off onto an open cell");
    }

    /// Phase 30 fixture: `wall_world` with a 10 s-fuel fighter (`RAIR`, 12 m/s) and an air
    /// staging platform `RSTAGE` (2 slots).
    fn staging_world() -> Skirmish {
        let mut w = wall_world();
        let air = w.catalog.types.get_mut("RAIR").unwrap();
        air.ext.fuel_ticks = 100;
        air.ext.fuel_recharge_milli = 5_000;
        let mut st = ty("RSTAGE", Role::AirStaging, 500, 0, 0, 0);
        st.ext.staging = Some(StagingSpec {
            slots: 2,
            refuel_multiplier: 2,
            repair_permille: 100,
            repair_energy: 5 * SCALE,
            repair_mass: SCALE / 2,
            scan_radius: 300 * SCALE,
        });
        w.catalog.types.insert("RSTAGE".into(), st);
        w.armies[0].mass = 1_000 * SCALE;
        w.armies[0].energy = 10_000 * SCALE;
        w
    }

    #[test]
    fn aircraft_burn_fuel_and_fly_at_half_speed_when_empty() {
        let mut w = staging_world();
        let f = w.spawn_unit(0, "RAIR", (40 * SCALE, 120 * SCALE)).unwrap();
        w.issue(0, Command::SetAutoRefuel { units: vec![f], enabled: false });
        w.issue(0, Command::Patrol { units: vec![f], x: 220 * SCALE, y: 120 * SCALE, queue: false });
        let full = w.unit(f).unwrap().speed;
        w.run(50);
        assert_eq!(w.unit(f).unwrap().fuel, 50);
        assert_eq!(w.unit(f).unwrap().speed, full);
        w.run(60);
        let u = w.unit(f).unwrap();
        assert_eq!(u.fuel, 0);
        assert_eq!(u.speed, full / 2, "out of fuel: half speed");
    }

    #[test]
    fn low_fuel_aircraft_dock_refuel_repair_and_resume() {
        let mut w = staging_world();
        let st = w.spawn_unit(0, "RSTAGE", (60 * SCALE, 60 * SCALE)).unwrap();
        let f = w.spawn_unit(0, "RAIR", (60 * SCALE, 90 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![f], x: 200 * SCALE, y: 200 * SCALE, queue: false });
        w.issue(0, Command::Move { units: vec![f], x: 60 * SCALE, y: 200 * SCALE, queue: true });
        w.step();
        w.units.get_mut(&f).unwrap().hp /= 2;
        let energy0 = w.armies[0].energy;
        let (mut docked, mut ticks) = (false, 0);
        while ticks < 400 {
            w.step();
            ticks += 1;
            let u = w.unit(f).unwrap();
            if u.carried_by == Some(st) {
                docked = true;
                assert_eq!(u.pos, w.unit(st).unwrap().pos);
            } else if docked {
                break;
            }
        }
        assert!(docked, "low-fuel fighter docked at the platform");
        let u = w.unit(f).unwrap();
        assert_eq!((u.fuel, u.hp), (100, u.max_hp), "undocks refuelled and repaired");
        assert!(w.armies[0].energy < energy0, "repair costs energy");
        assert!(matches!(u.orders.front(), Some(UnitOrder::Move { .. })), "resumes its orders: {:?}", u.orders);
    }

    /// SEB-54 (Phase 97 leftover): staging repair pays at the army's efficiency
    /// and heals in proportion instead of gating full heals on full payment.
    #[test]
    fn staging_repair_heals_in_proportion_to_payment() {
        let mut w = staging_world();
        // Repair dearer than the commander's trickle: 20000 E/tick vs 2000 income.
        w.catalog.types.get_mut("RSTAGE").unwrap().ext.staging.as_mut().unwrap().repair_energy = 200 * SCALE;
        let st = w.spawn_unit(0, "RSTAGE", (60 * SCALE, 60 * SCALE)).unwrap();
        let f = w.spawn_unit(0, "RAIR", (60 * SCALE, 70 * SCALE)).unwrap();
        // Damaged, so the fighter stays docked for repair (a pristine one undocks at once).
        w.units.get_mut(&f).unwrap().hp = 10 * SCALE;
        w.issue(0, Command::Dock { units: vec![f], staging: st, queue: false });
        w.run(40);
        assert_eq!(w.unit(f).unwrap().carried_by, Some(st), "docked");
        w.units.get_mut(&f).unwrap().hp /= 2;
        w.armies[0].mass = 0;
        w.armies[0].energy = 0;
        let hp0 = w.unit(f).unwrap().hp;
        w.run(5);
        let hp1 = w.unit(f).unwrap().hp;
        assert!(hp1 > hp0, "partial payment heals partially (all-or-nothing would heal nothing)");
        assert_eq!(w.unit(f).unwrap().carried_by, Some(st), "still docked");
        // Affordable again: full heals, then stays docked (stored) until ordered.
        w.armies[0].energy = 10_000 * SCALE;
        for _ in 0..200 {
            w.step();
            let u = w.unit(f).unwrap();
            if u.hp >= u.max_hp && u.fuel >= 100 {
                break;
            }
        }
        let u = w.unit(f).unwrap();
        assert_eq!((u.fuel, u.hp), (100, u.max_hp));
        assert_eq!(u.carried_by, Some(st), "serviced but stored until ordered");
        // SEB-8: ordering the stored fighter launches it.
        w.issue(0, Command::Move { units: vec![f], x: 200 * SCALE, y: 200 * SCALE, queue: false });
        w.run(10);
        let u = w.unit(f).unwrap();
        assert!(u.carried_by.is_none(), "launched");
        assert!(dist_sq((u.pos.x, u.pos.y), (60 * SCALE, 60 * SCALE)) > (5 * SCALE as i128).pow(2), "flying away");
    }

    #[test]
    fn staging_slots_are_limited_and_dead_platforms_release_aircraft() {
        let mut w = staging_world();
        let st = w.spawn_unit(0, "RSTAGE", (60 * SCALE, 60 * SCALE)).unwrap();
        let fs: Vec<UnitId> =
            (0..3).map(|i| w.spawn_unit(0, "RAIR", (60 * SCALE + i * SCALE, 70 * SCALE)).unwrap()).collect();
        for &f in &fs {
            w.units.get_mut(&f).unwrap().hp = 10 * SCALE;
        }
        w.issue(0, Command::Dock { units: fs.clone(), staging: st, queue: false });
        // Phase 151: the aircraft turn from their spawn facing and brake into the pad.
        w.run(40);
        let docked = fs.iter().filter(|f| w.unit(**f).unwrap().carried_by == Some(st)).count();
        assert_eq!(docked, 2, "only two docking slots");
        assert!(
            !w.apply_command_direct(1, Command::Dock { units: vec![], staging: st, queue: false }),
            "enemy cannot dock"
        );

        w.units.get_mut(&st).unwrap().hp = 0;
        w.run(2);
        for &f in &fs {
            let u = w.unit(f).unwrap();
            assert!(u.alive && u.carried_by.is_none(), "aircraft released when the platform dies");
            assert!(!matches!(u.orders.front(), Some(UnitOrder::Dock(_))));
        }
    }

    /// SEB-8 (Phase 32 leftover): hangar capacity is enforced — a 3-slot
    /// carrier stores 3 aircraft and the 4th waits for room.
    #[test]
    fn carrier_hangar_capacity_is_enforced() {
        let mut w = staging_world();
        w.catalog.types.get_mut("RSTAGE").unwrap().ext.staging.as_mut().unwrap().slots = 3;
        let st = w.spawn_unit(0, "RSTAGE", (60 * SCALE, 60 * SCALE)).unwrap();
        let fs: Vec<UnitId> =
            (0..4).map(|i| w.spawn_unit(0, "RAIR", (60 * SCALE + i * 2 * SCALE, 70 * SCALE)).unwrap()).collect();
        w.issue(0, Command::Dock { units: fs.clone(), staging: st, queue: false });
        for _ in 0..60 {
            w.step();
            if w.docked_at(st).len() == 3 {
                break;
            }
        }
        let docked: Vec<UnitId> = fs.iter().copied().filter(|&f| w.unit(f).unwrap().carried_by == Some(st)).collect();
        assert_eq!(docked.len(), 3, "hangar holds 3");
        let waiting: Vec<UnitId> = fs.iter().copied().filter(|&f| w.unit(f).unwrap().carried_by.is_none()).collect();
        assert_eq!(waiting.len(), 1, "the 4th waits");
        assert!(matches!(w.unit(waiting[0]).unwrap().orders.front(), Some(UnitOrder::Dock(s)) if *s == st));
        // Launching one frees its slot for the waiter.
        w.units.get_mut(&waiting[0]).unwrap().fuel = 100;
        w.issue(0, Command::Move { units: vec![docked[0]], x: 200 * SCALE, y: 200 * SCALE, queue: false });
        for _ in 0..60 {
            w.step();
            if w.unit(waiting[0]).unwrap().carried_by == Some(st) {
                break;
            }
        }
        assert!(w.unit(docked[0]).unwrap().carried_by.is_none(), "launched");
        assert_eq!(w.unit(waiting[0]).unwrap().carried_by, Some(st), "waiter takes the freed slot");
    }

    /// SEB-8: dock / hold / launch is deterministic (same hash twice, 1t == 4t).
    #[test]
    fn staging_dock_hold_launch_is_deterministic_across_thread_counts() {
        let run_with = |threads: usize| {
            let mut w = staging_world();
            let st = w.spawn_unit(0, "RSTAGE", (60 * SCALE, 60 * SCALE)).unwrap();
            let f = w.spawn_unit(0, "RAIR", (60 * SCALE, 70 * SCALE)).unwrap();
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            w.issue(0, Command::Dock { units: vec![f], staging: st, queue: false });
            w.run(40);
            assert_eq!(w.unit(f).unwrap().carried_by, Some(st));
            w.issue(0, Command::Move { units: vec![f], x: 200 * SCALE, y: 200 * SCALE, queue: false });
            w.run(20);
            assert!(w.unit(f).unwrap().carried_by.is_none());
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    /// SEB-8: `CANNOTUSEAIRSTAGING` aircraft (transports) can neither dock
    /// manually nor auto-dock for fuel.
    #[test]
    fn staging_banned_aircraft_cannot_dock() {
        let mut w = staging_world();
        let mut tr = ty("RTR", Role::Mobile, 300, 10, 0, 0);
        tr.domain = NavDomain::Air;
        tr.elevation = 8 * SCALE;
        tr.ext.no_air_staging = true;
        tr.ext.fuel_ticks = 100;
        w.catalog.types.insert("RTR".into(), tr);
        let st = w.spawn_unit(0, "RSTAGE", (60 * SCALE, 60 * SCALE)).unwrap();
        let t = w.spawn_unit(0, "RTR", (65 * SCALE, 65 * SCALE)).unwrap();
        assert!(!w.apply_command_direct(0, Command::Dock { units: vec![t], staging: st, queue: false }));
        // Low fuel and next to the platform: still no auto-dock.
        w.units.get_mut(&t).unwrap().fuel = 10;
        w.run(5);
        assert!(w.unit(t).unwrap().orders.is_empty(), "no auto-dock");
        assert!(w.unit(t).unwrap().carried_by.is_none());
    }

    /// SEB-8: an Attack order launches a stored fighter (not just Move).
    #[test]
    fn attack_orders_launch_stored_aircraft() {
        let mut w = staging_world();
        let st = w.spawn_unit(0, "RSTAGE", (60 * SCALE, 60 * SCALE)).unwrap();
        let f = w.spawn_unit(0, "RAIR", (60 * SCALE, 70 * SCALE)).unwrap();
        let foe = w.spawn_unit(1, "BT", (150 * SCALE, 60 * SCALE)).unwrap();
        w.issue(0, Command::Dock { units: vec![f], staging: st, queue: false });
        w.run(40);
        assert_eq!(w.unit(f).unwrap().carried_by, Some(st), "docked");
        let d0 = dist_sq((60 * SCALE, 60 * SCALE), (150 * SCALE, 60 * SCALE));
        w.issue(0, Command::Attack { units: vec![f], target: foe, queue: false });
        w.run(20);
        let u = w.unit(f).unwrap();
        assert!(u.carried_by.is_none(), "launched");
        assert!(dist_sq((u.pos.x, u.pos.y), (150 * SCALE, 60 * SCALE)) < d0, "closing on the target");
    }

    /// SEB-8: staging capacity parses from deck + hangar slots (carriers hangar
    /// only), defaulting to 4.
    #[test]
    fn staging_capacity_parses_from_deck_and_hangar_slots() {
        let parse = |src: &str| {
            let root = blueprint::parse_blueprint(src).unwrap();
            UnitType::from_blueprint("T", Role::AirStaging, &root)
        };
        let t = parse(
            "UnitBlueprint { Categories = {'UEF','NAVAL','AIRSTAGINGPLATFORM'}, Transport = { StorageSlots = 150 } }",
        );
        assert_eq!(t.ext.staging.as_ref().unwrap().slots, 150);
        let t = parse(
            "UnitBlueprint { Categories = {'UEF','STRUCTURE','AIRSTAGINGPLATFORM'}, Transport = { DockingSlots = 4, StorageSlots = 0 } }",
        );
        assert_eq!(t.ext.staging.as_ref().unwrap().slots, 4);
        let t = parse("UnitBlueprint { Categories = {'UEF','STRUCTURE','AIRSTAGINGPLATFORM'} }");
        assert_eq!(t.ext.staging.as_ref().unwrap().slots, 4);
    }

    /// SEB-8: the staging exclusion parses from categories.
    #[test]
    fn staging_exclusion_parses_from_categories() {
        let parse = |src: &str| {
            let root = blueprint::parse_blueprint(src).unwrap();
            UnitType::from_blueprint("T", Role::Mobile, &root)
        };
        let t = parse("UnitBlueprint { Categories = {'UEF','AIR','MOBILE','CANNOTUSEAIRSTAGING'} }");
        assert!(t.ext.no_air_staging);
        let t = parse("UnitBlueprint { Categories = {'UEF','AIR','MOBILE'} }");
        assert!(!t.ext.no_air_staging);
    }

    /// SEB-8 on FA data: carrier hangar slots and the staging exclusion set.
    #[test]
    fn fa_carrier_slots_and_staging_exclusions_match_blueprint_data() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        for (id, slots) in [
            ("UES0401", 150),
            ("UAS0303", 60),
            ("URS0303", 50),
            ("XSS0303", 60),
            ("UAA0310", 150),
            ("UEB5202", 4),
            ("UEL0401", 4),
        ] {
            assert_eq!(cat.get(id).unwrap().ext.staging.as_ref().unwrap().slots, slots, "{id}");
        }
        let mut got: Vec<String> =
            cat.types.iter().filter(|(_, t)| t.ext.no_air_staging).map(|(id, _)| id.clone()).collect();
        got.sort();
        let mut want = vec![
            "DAA0206", "UAA0104", "UAA0107", "UAA0310", "UEA0104", "UEA0107", "URA0104", "URA0107", "URA0401",
            "XEA0306", "XSA0104", "XSA0107",
        ];
        want.sort_unstable();
        assert_eq!(got, want, "staging-exclusion unit set");
    }

    /// Phase 31 fixture: a Hive-like station `RHIVE` (works itself, 15 m radius) and a
    /// Kennel-like `RKEN` with one pod drone `RPOD` (upgrades to `RKEN2` with two pods).
    fn station_world() -> Skirmish {
        let mut w = wall_world();
        let mut hive = ty("RHIVE", Role::EngStation, 500, 0, 0, 0);
        hive.build_rate = 20;
        hive.build_range = 15 * SCALE;
        hive.radius = SCALE / 2;
        let mut pod = ty("RPOD", Role::Engineer, 6, 10, 0, 0);
        pod.domain = NavDomain::Air;
        pod.elevation = SCALE;
        pod.build_rate = 20;
        pod.build_range = 4 * SCALE;
        pod.cost_mass = 25 * SCALE;
        pod.build_work = 800;
        let mut ken = hive.clone();
        ken.id = "RKEN".into();
        ken.ext.pods = vec!["RPOD".into()];
        ken.upgrades_to = Some("RKEN2".into());
        let mut ken2 = ken.clone();
        ken2.id = "RKEN2".into();
        ken2.tier = 3;
        ken2.upgrades_to = None;
        ken2.ext.pods = vec!["RPOD".into(), "RPOD".into()];
        for t in [hive, pod, ken, ken2] {
            w.catalog.types.insert(t.id.clone(), t);
        }
        w.catalog.types.get_mut("RT").unwrap().build_work = 2_000;
        w.armies[0].mass = 5_000 * SCALE;
        w.armies[0].energy = 50_000 * SCALE;
        w
    }

    /// SEB-54 (Phase 97 leftover): a stalled pod rebuild pays progressively and
    /// slows down (FA `TPodTowerUnit.RebuildingPodState`) instead of waiting out
    /// the full time and then gating a lump sum.
    #[test]
    fn stalled_pod_rebuild_pays_progressively_and_slows_down() {
        let mut w = station_world();
        let ken = w.spawn_unit(0, "RKEN", (100 * SCALE, 100 * SCALE)).unwrap();
        let pod = w.pods_of(ken)[0];
        w.units.get_mut(&pod).unwrap().alive = false;
        w.armies[0].mass = 0;
        w.armies[0].energy = 0;
        // Commander trickle (100 M / 2000 E per tick) against 625 M / 6250 E
        // steps: mass binds at a 0.16 fraction (103 ticks land mid-fraction).
        w.run(103);
        assert!(w.pods_of(ken).is_empty(), "still rebuilding");
        let st = w.unit(ken).unwrap();
        assert!(st.pod_timer < 40, "progress paced by payment, not time (timer {})", st.pod_timer);
        assert!(st.econ_frac > 0, "partial payment accumulates");
        assert!(w.armies[0].mass < 2000, "paid as it comes, not saved for a lump sum");
        w.run(300);
        assert_eq!(w.pods_of(ken).len(), 1, "rebuild completes when paid");
    }

    /// Ticks until factory `fac` (with `RT` queued) rolls out a new unit.
    fn ticks_to_produce(w: &mut Skirmish, fac: UnitId) -> u64 {
        let before: Vec<UnitId> = w.units().map(|u| u.id).collect();
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 });
        for t in 1..=600 {
            w.step();
            if w.units().any(|u| !before.contains(&u.id) && u.role == Role::Mobile) {
                return t;
            }
        }
        panic!("factory never finished");
    }

    #[test]
    fn hive_assists_construction_and_repairs_in_its_radius() {
        let mut alone = station_world();
        let f1 = alone.spawn_unit(0, "RF", (100 * SCALE, 100 * SCALE)).unwrap();
        let solo = ticks_to_produce(&mut alone, f1);

        let mut w = station_world();
        let fac = w.spawn_unit(0, "RF", (100 * SCALE, 100 * SCALE)).unwrap();
        let hive = w.spawn_unit(0, "RHIVE", (108 * SCALE, 100 * SCALE)).unwrap();
        let helped = ticks_to_produce(&mut w, fac);
        assert!(helped * 10 < solo * 8, "hive speeds up production ({helped} vs {solo} ticks)");

        // Repairs the nearest damaged ally in range, ignores one outside it.
        let near = w.spawn_unit(0, "RPD", (112 * SCALE, 110 * SCALE)).unwrap();
        let far = w.spawn_unit(0, "RPD", (160 * SCALE, 100 * SCALE)).unwrap();
        for id in [near, far] {
            let u = w.units.get_mut(&id).unwrap();
            u.hp = u.max_hp / 2;
        }
        w.run(200);
        assert_eq!(w.unit(near).unwrap().hp, w.unit(near).unwrap().max_hp, "near PD repaired");
        assert_eq!(w.unit(far).unwrap().hp, w.unit(far).unwrap().max_hp / 2, "far PD untouched");
        assert!(w.unit(hive).unwrap().pos == Vec2 { x: 108 * SCALE, y: 100 * SCALE }, "hive never moves");
    }

    #[test]
    fn kennel_pods_fly_out_to_work_return_rebuild_and_die_with_the_station() {
        let mut w = station_world();
        let ken = w.spawn_unit(0, "RKEN", (100 * SCALE, 100 * SCALE)).unwrap();
        let pods = w.pods_of(ken);
        assert_eq!(pods.len(), 1, "station spawns with its pod");
        let pod = pods[0];
        assert_eq!(w.unit(pod).unwrap().drone_of, Some(ken));

        let hurt = w.spawn_unit(0, "RPD", (110 * SCALE, 108 * SCALE)).unwrap();
        w.units.get_mut(&hurt).unwrap().hp = 100 * SCALE;
        let mut flew = false;
        for _ in 0..300 {
            w.step();
            let p = w.unit(pod).unwrap();
            flew |= dist_sq((p.pos.x, p.pos.y), (100 * SCALE, 100 * SCALE)) > (4 * SCALE as i128).pow(2);
        }
        assert!(flew, "pod flew out to the damaged PD");
        assert_eq!(w.unit(hurt).unwrap().hp, w.unit(hurt).unwrap().max_hp, "pod repaired it");
        let p = w.unit(pod).unwrap();
        assert!(
            dist_sq((p.pos.x, p.pos.y), (100 * SCALE, 100 * SCALE)) <= (2 * SCALE as i128).pow(2),
            "pod returned home"
        );

        // A destroyed pod is rebuilt (paid), the upgrade adds a second one.
        w.units.get_mut(&pod).unwrap().hp = 0;
        let mass0 = w.armies[0].mass;
        w.run(30);
        assert!(w.pods_of(ken).is_empty(), "rebuild takes time");
        w.run(20);
        assert_eq!(w.pods_of(ken).len(), 1, "pod rebuilt");
        assert!(w.armies[0].mass <= mass0 - 25 * SCALE + 100 * SCALE, "rebuild paid");
        w.issue(0, Command::Upgrade { unit: ken, target_type: "RKEN2".into() });
        w.run(400);
        assert_eq!(w.unit(ken).unwrap().type_id, "RKEN2");
        assert_eq!(w.pods_of(ken).len(), 2, "upgraded station keeps two pods");

        let all = w.pods_of(ken);
        w.units.get_mut(&ken).unwrap().hp = 0;
        w.run(3);
        assert!(all.iter().all(|p| w.unit(*p).is_none()), "pods die with their station");
    }

    /// SEB-7 (Phase 31 leftover): capture gating — only capturers take the order,
    /// only enemy structures are targets.
    #[test]
    fn capture_orders_gate_on_capturer_cap_and_enemy_structure() {
        let mut w = test_world(21);
        w.catalog.types.get_mut("RENG").unwrap().ext.can_capture = true;
        let eng = w.spawn_unit(0, "RENG", (100 * SCALE, 100 * SCALE)).unwrap();
        let tank = w.spawn_unit(0, "RT", (101 * SCALE, 100 * SCALE)).unwrap();
        let foe_pd = w.spawn_unit(1, "BPD", (103 * SCALE, 100 * SCALE)).unwrap();
        let foe_tank = w.spawn_unit(1, "BT", (104 * SCALE, 100 * SCALE)).unwrap();
        let own_pd = w.spawn_unit(0, "RPD", (97 * SCALE, 100 * SCALE)).unwrap();
        let cap = |w: &mut Skirmish, units: Vec<UnitId>, target: UnitId| {
            w.apply_command_direct(0, Command::Capture { units, target, queue: false })
        };
        assert!(!cap(&mut w, vec![tank], foe_pd), "tank has no capture cap");
        assert!(!cap(&mut w, vec![eng], foe_tank), "mobiles are not capturable");
        assert!(!cap(&mut w, vec![eng], own_pd), "own structures are not targets");
        w.units.get_mut(&foe_pd).unwrap().alive = false;
        assert!(!cap(&mut w, vec![eng], foe_pd), "dead targets are rejected");
        w.units.get_mut(&foe_pd).unwrap().alive = true;
        assert!(cap(&mut w, vec![eng, tank], foe_pd), "engineer takes the order");
        assert!(matches!(w.unit(eng).unwrap().orders.front(), Some(UnitOrder::Capture(t)) if *t == foe_pd));
        assert!(w.unit(tank).unwrap().orders.is_empty(), "tank took no order");
    }

    /// SEB-7: an engineer captures an enemy structure (work at build rate against
    /// build_work), which transfers undamaged with cleared orders. Same hash twice,
    /// 1 thread == 4 threads.
    #[test]
    fn engineer_captures_enemy_structure() {
        let run_with = |threads: usize| {
            let mut w = test_world(22);
            w.catalog.types.get_mut("RENG").unwrap().ext.can_capture = true;
            let eng = w.spawn_unit(0, "RENG", (100 * SCALE, 100 * SCALE)).unwrap();
            let foe = w.spawn_unit(1, "BPD", (102 * SCALE, 100 * SCALE)).unwrap();
            w.units.get_mut(&foe).unwrap().fire_state = FireState::HoldFire;
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            assert!(w.apply_command_direct(0, Command::Capture { units: vec![eng], target: foe, queue: false }));
            w.run(10);
            assert_eq!(w.unit(foe).unwrap().capture_progress, 100, "half captured");
            w.run(10);
            let t = w.unit(foe).unwrap();
            assert_eq!(t.army, 0, "transferred");
            assert_eq!(t.capture_progress, 0, "progress reset on transfer");
            assert!(t.orders.is_empty());
            assert_eq!(t.hp, t.max_hp, "undamaged");
            assert!(w.unit(eng).unwrap().orders.is_empty(), "order done");
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    /// SEB-7: capturing a station transfers it with its pod drones (FA pod-transfer
    /// capture, `TPodTowerUnit.OnCaptured`).
    #[test]
    fn capturing_a_station_transfers_it_with_its_pods() {
        let mut w = station_world();
        w.catalog.types.get_mut("RENG").unwrap().ext.can_capture = true;
        let ken = w.spawn_unit(1, "RKEN", (100 * SCALE, 100 * SCALE)).unwrap();
        let pod = w.pods_of(ken)[0];
        let eng = w.spawn_unit(0, "RENG", (102 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::Capture { units: vec![eng], target: ken, queue: false });
        w.run(40);
        assert_eq!(w.unit(ken).unwrap().army, 0, "station transferred");
        assert_eq!(w.unit(pod).unwrap().army, 0, "pod transferred with it");
        assert_eq!(w.unit(pod).unwrap().drone_of, Some(ken));
        assert!(w.unit(ken).unwrap().orders.is_empty());
        assert!(w.unit(eng).unwrap().orders.is_empty(), "order done");
    }

    /// SEB-7: the capture cap parses from `General.CommandCaps` (true / false / absent).
    #[test]
    fn capture_cap_parsed_from_blueprint() {
        let parse = |src: &str| {
            let root = blueprint::parse_blueprint(src).unwrap();
            UnitType::from_blueprint("T", Role::Engineer, &root)
        };
        let t = parse(
            "UnitBlueprint { Categories = {'UEF','MOBILE','ENGINEER'}, General = { CommandCaps = { RULEUCC_Capture = true } } }",
        );
        assert!(t.ext.can_capture);
        let t = parse(
            "UnitBlueprint { Categories = {'UEF','MOBILE','ENGINEER'}, General = { CommandCaps = { RULEUCC_Capture = false } } }",
        );
        assert!(!t.ext.can_capture);
        let t = parse("UnitBlueprint { Categories = {'UEF','MOBILE','ENGINEER'} }");
        assert!(!t.ext.can_capture);
    }

    /// SEB-7 on FA data: the 25 roster engineer/command units carry
    /// `RULEUCC_Capture` (27 in `units.scd`, but the `UEA0001` / `UEA0003` pods are
    /// not in the roster; the engineer `URA0001` has no cap).
    #[test]
    fn fa_capture_caps_match_blueprint_data() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let mut got: Vec<String> =
            cat.types.iter().filter(|(_, t)| t.ext.can_capture).map(|(id, _)| id.clone()).collect();
        got.sort();
        let mut want = vec![
            "UAL0001", "UAL0105", "UAL0208", "UAL0301", "UAL0309", "UEA0001", "UEA0003", "UEL0001", "UEL0105",
            "UEL0208", "UEL0301", "UEL0309", "URL0001", "URL0105", "URL0208", "URL0301", "URL0309", "XEA3204",
            "XEL0209", "XRB0104", "XRB0204", "XRB0304", "XSL0001", "XSL0105", "XSL0208", "XSL0301", "XSL0309",
        ];
        want.sort_unstable();
        assert_eq!(got, want, "capture-cap unit set");
        // SEB-9: shoulder-pod drones are in the catalog (they spawn from enhancements)
        // and carry the cap — they are CAPTURE-category engineers.
        assert!(cat.get("UEA0001").unwrap().ext.can_capture);
        assert!(cat.get("UEA0003").unwrap().ext.can_capture);
        if let Some(odd) = cat.get("URA0001") {
            assert!(!odd.ext.can_capture, "URA0001 has no capture cap");
        }
    }

    /// Phase 32 fixture: a Fatboy-like mobile factory + air staging `RFAT`, a Megalith-like
    /// mobile builder `RMEGA` and an egg `REGG` that hatches into an engineer.
    fn mobile_factory_world() -> Skirmish {
        let mut w = staging_world();
        let mut fat = ty("RFAT", Role::Experimental, 5_000, 2, 0, 0);
        fat.build_rate = 40;
        fat.radius = 3 * SCALE;
        fat.ext.mobile_factory = true;
        fat.ext.staging = Some(StagingSpec {
            slots: 2,
            refuel_multiplier: 1,
            repair_permille: 0,
            repair_energy: 0,
            repair_mass: 0,
            scan_radius: 300 * SCALE,
        });
        let mut mega = ty("RMEGA", Role::Experimental, 5_000, 2, 0, 0);
        mega.build_rate = 40;
        mega.build_range = SCALE;
        mega.ext.mobile_builder = true;
        let mut egg = ty("REGG", Role::Factory, 10, 0, 0, 0);
        egg.radius = SCALE / 2;
        egg.ext.hatch = Some("RENG".into());
        for t in [fat, mega, egg] {
            w.catalog.types.insert(t.id.clone(), t);
        }
        w.catalog.extra_buildable.resize(2, Vec::new());
        w.catalog.extra_buildable[0].push("REGG".into());
        w
    }

    #[test]
    fn mobile_factories_produce_on_the_move_and_dock_aircraft() {
        let mut w = mobile_factory_world();
        let fat = w.spawn_unit(0, "RFAT", (60 * SCALE, 60 * SCALE)).unwrap();
        assert!(w.is_producer(w.unit(fat).unwrap()));
        w.issue(0, Command::Move { units: vec![fat], x: 160 * SCALE, y: 60 * SCALE, queue: false });
        w.issue(0, Command::Produce { factory: fat, unit_type: "RT".into(), count: 1 });
        let before: Vec<UnitId> = w.units().map(|u| u.id).collect();
        let mut made = None;
        for _ in 0..100 {
            w.step();
            if let Some(u) = w.units().find(|u| !before.contains(&u.id) && u.type_id == "RT") {
                made = Some((u.pos, w.unit(fat).unwrap().pos));
                break;
            }
        }
        let (tank, fat_pos) = made.expect("the moving factory produced a tank");
        assert!(fat_pos.x > 60 * SCALE, "it was moving");
        assert!(
            dist_sq((tank.x, tank.y), (fat_pos.x, fat_pos.y)) <= (8 * SCALE as i128).pow(2),
            "tank rolls off next to it"
        );

        // Mobile air staging: a docked fighter rides along.
        let f = w.spawn_unit(0, "RAIR", (fat_pos.x, fat_pos.y + 5 * SCALE)).unwrap();
        w.units.get_mut(&f).unwrap().hp = SCALE;
        w.issue(0, Command::Dock { units: vec![f], staging: fat, queue: false });
        w.run(5);
        assert_eq!(w.unit(f).unwrap().carried_by, Some(fat));
        w.run(10);
        assert_eq!(w.unit(f).unwrap().pos, w.unit(fat).unwrap().pos, "docked fighter follows the platform");
    }

    #[test]
    fn mobile_builders_lay_eggs_that_hatch_into_units() {
        let mut w = mobile_factory_world();
        let mega = w.spawn_unit(0, "RMEGA", (80 * SCALE, 80 * SCALE)).unwrap();
        assert!(w.is_constructor(w.unit(mega).unwrap()));
        assert!(w.apply_command_direct(
            0,
            Command::Build { builder: mega, unit_type: "REGG".into(), x: 84 * SCALE, y: 80 * SCALE, queue: false }
        ));
        w.run(40);
        assert!(w.units().all(|u| u.type_id != "REGG"), "the egg never lingers as a structure");
        let hatched: Vec<&Unit> = w.units().filter(|u| u.type_id == "RENG" && u.army == 0).collect();
        assert_eq!(hatched.len(), 1, "egg hatched into an engineer");
        assert!(dist_sq((hatched[0].pos.x, hatched[0].pos.y), (84 * SCALE, 80 * SCALE)) <= (2 * SCALE as i128).pow(2));
    }

    #[test]
    fn emp_hits_stun_targets_and_they_cannot_move_or_fire() {
        let mut w = wall_world();
        let mut emp = ty("REMP", Role::Mobile, 500, 0, 5, 20);
        emp.weapons[0].stun = Some((30, 3 * SCALE));
        emp.weapons[0].reset = 200;
        w.catalog.types.insert("REMP".into(), emp);
        w.spawn_unit(0, "REMP", (100 * SCALE, 100 * SCALE)).unwrap();
        let tank = w.spawn_unit(1, "BT", (115 * SCALE, 100 * SCALE)).unwrap();
        w.issue(1, Command::Move { units: vec![tank], x: 115 * SCALE, y: 200 * SCALE, queue: false });
        w.step();
        let stunned = w.unit(tank).unwrap().stunned;
        assert!(stunned > 20, "EMP hit stuns the tank ({stunned})");
        let p0 = w.unit(tank).unwrap().pos;
        let shots0 = w.shots_fired();
        w.run(20);
        assert_eq!(w.unit(tank).unwrap().pos, p0, "stunned tank does not move");
        assert_eq!(w.shots_fired(), shots0, "nobody fires: the emitter is reloading, the tank is stunned");
        w.run(20);
        assert!(w.unit(tank).unwrap().pos.y > p0.y, "moves again once the stun wears off");
    }

    /// Phase 197: `DeathImpact` crash damage lands only when the aircraft dies
    /// airborne; the same aircraft killed on the ground deals none. Chain deaths
    /// (a generator's blast killing its neighbour) resolve on the next tick.
    #[test]
    fn phase197_air_crash_only_when_airborne_and_chains_next_tick() {
        let mut crash_t = ty("RCRASH", Role::Mobile, 100, 12, 0, 0);
        crash_t.domain = NavDomain::Air;
        crash_t.elevation = 16 * SCALE;
        crash_t.ext.crash_damage = 50 * SCALE;
        crash_t.ext.crash_radius = 6 * SCALE;
        let mut w = test_world(197);
        w.catalog.types.insert("RCRASH".into(), crash_t);
        // Airborne: the unit below takes the crash damage.
        let plane = w.spawn_unit(0, "RCRASH", (100 * SCALE, 100 * SCALE)).unwrap();
        let below = w.spawn_unit(1, "BENG", (102 * SCALE, 100 * SCALE)).unwrap();
        assert!(w.unit(plane).unwrap().altitude > 4 * SCALE);
        w.units.get_mut(&plane).unwrap().hp = 0;
        w.step();
        assert_eq!(w.unit(below).unwrap().max_hp - w.unit(below).unwrap().hp, 50 * SCALE, "crash hits below");
        // Landed (altitude 0): no crash damage.
        let plane2 = w.spawn_unit(0, "RCRASH", (150 * SCALE, 100 * SCALE)).unwrap();
        let below2 = w.spawn_unit(1, "BENG", (152 * SCALE, 100 * SCALE)).unwrap();
        w.units.get_mut(&plane2).unwrap().altitude = 0;
        w.units.get_mut(&plane2).unwrap().hp = 0;
        w.step();
        assert_eq!(w.unit(below2).unwrap().hp, w.unit(below2).unwrap().max_hp, "landed death deals no crash");

        // Chain: two volatile generators side by side; killing one kills the other
        // only on the following tick.
        let mut w = test_world(197);
        let mut boom_t = ty("RBOOM", Role::Generator, 100, 0, 0, 0);
        boom_t.ext.death_damage = 500 * SCALE;
        boom_t.ext.death_radius = 6 * SCALE;
        w.catalog.types.insert("RBOOM".into(), boom_t);
        let first = w.spawn_unit(0, "RBOOM", (100 * SCALE, 100 * SCALE)).unwrap();
        let second = w.spawn_unit(0, "RBOOM", (104 * SCALE, 100 * SCALE)).unwrap();
        w.units.get_mut(&first).unwrap().hp = 0;
        w.step();
        assert!(w.unit(second).is_some(), "neighbour still alive after the first tick");
        w.step();
        assert!(w.unit(second).is_none(), "neighbour dies to the chain blast next tick");
    }

    #[test]
    fn death_weapons_hit_friend_and_foe_and_kamikazes_detonate_once() {
        let mut w = wall_world();
        let mut boom_t = ty("RBOOM", Role::Generator, 100, 0, 0, 0);
        boom_t.ext.death_damage = 100 * SCALE;
        boom_t.ext.death_radius = 6 * SCALE;
        w.catalog.types.insert("RBOOM".into(), boom_t);
        let boom = w.spawn_unit(0, "RBOOM", (100 * SCALE, 100 * SCALE)).unwrap();
        let own = w.spawn_unit(0, "RENG", (104 * SCALE, 100 * SCALE)).unwrap();
        let foe = w.spawn_unit(1, "BENG", (100 * SCALE, 104 * SCALE)).unwrap();
        let far = w.spawn_unit(1, "BENG", (100 * SCALE, 120 * SCALE)).unwrap();
        w.units.get_mut(&boom).unwrap().hp = 0;
        w.step();
        let dmg = |w: &Skirmish, id| w.unit(id).map_or(i64::MAX, |u| u.max_hp - u.hp);
        assert_eq!(dmg(&w, own), 100 * SCALE, "friendly unit caught in the blast");
        assert_eq!(dmg(&w, foe), 100 * SCALE, "enemy unit caught in the blast");
        assert_eq!(dmg(&w, far), 0, "outside the radius");

        let mut w = wall_world();
        // Tough enough to accelerate up to and reach the (1 m-box) PD through its fire.
        let mut beetle = ty("RBEETLE", Role::Mobile, 1000, 4, 400, 3);
        beetle.weapons[0].kamikaze = true;
        beetle.weapons[0].splash_radius = 3 * SCALE;
        beetle.weapons[0].reset = 1;
        w.catalog.types.insert("RBEETLE".into(), beetle);
        let b = w.spawn_unit(0, "RBEETLE", (100 * SCALE, 100 * SCALE)).unwrap();
        let victim = w.spawn_unit(1, "BPD", (110 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![b], target: victim, queue: false });
        w.run(40);
        assert!(w.unit(b).is_none(), "the kamikaze died in its own blast");
        let v = w.unit(victim).unwrap();
        assert_eq!(v.max_hp - v.hp, 400 * SCALE, "exactly one detonation");
    }

    #[test]
    fn orbital_centre_launches_an_untargetable_satellite_that_dies_with_it() {
        let mut w = wall_world();
        let mut sat = ty("RSAT", Role::Mobile, 100, 10, 75, 30);
        sat.domain = NavDomain::Air;
        sat.elevation = 25 * SCALE;
        sat.ext.untargetable = true;
        let mut novax = ty("RNOVAX", Role::Orbital, 9_000, 0, 0, 0);
        novax.ext.satellite = Some("RSAT".into());
        w.catalog.types.insert("RSAT".into(), sat);
        w.catalog.types.insert("RNOVAX".into(), novax);
        let centre = w.spawn_unit(0, "RNOVAX", (60 * SCALE, 60 * SCALE)).unwrap();
        let sats = w.pods_of(centre);
        assert_eq!(sats.len(), 1, "satellite launched");
        let s = sats[0];
        assert!(w.unit(s).unwrap().untargetable);

        // Enemy AA right below never engages it, and explicit attacks are refused.
        let aa = w.spawn_unit(1, "BAIR", (60 * SCALE, 60 * SCALE)).unwrap();
        w.units.get_mut(&aa).unwrap().speed = 0;
        let hp0 = w.unit(s).unwrap().hp;
        w.issue(1, Command::Attack { units: vec![aa], target: s, queue: false });
        w.run(30);
        assert_eq!(w.unit(s).unwrap().hp, hp0, "satellite untouched");

        w.units.get_mut(&centre).unwrap().hp = 0;
        w.run(3);
        assert!(w.unit(s).is_none(), "satellite falls with its launch centre");
    }

    #[test]
    fn engineers_reclaim_trees_and_rocks_for_mass_and_energy_deterministically() {
        let run = |reclaim: bool| {
            let mut w = wall_world();
            w.set_props(vec![
                MapProp { pos: (100 * SCALE, 100 * SCALE), mass: 4 * SCALE, energy: 40 * SCALE, src_xz: (1, 2) },
                MapProp { pos: (104 * SCALE, 100 * SCALE), mass: 5 * SCALE, energy: 0, src_xz: (3, 4) },
                MapProp { pos: (200 * SCALE, 200 * SCALE), mass: 5 * SCALE, energy: 0, src_xz: (5, 6) },
            ]);
            w.armies[0].mass = 0;
            w.armies[0].energy = 0;
            let eng = w.spawn_unit(0, "RENG", (90 * SCALE, 100 * SCALE)).unwrap();
            assert_eq!(w.prop_at((101 * SCALE, 100 * SCALE), PROP_SNAP).map(|p| p.0), Some(0));
            let (m0, e0) = (w.armies[0].mass, w.armies[0].energy);
            if reclaim {
                w.issue(0, Command::Reclaim { units: vec![eng], x: 100 * SCALE, y: 100 * SCALE, queue: false });
                w.issue(0, Command::Reclaim { units: vec![eng], x: 104 * SCALE, y: 100 * SCALE, queue: true });
            }
            w.run(120);
            (w.armies[0].mass - m0, w.armies[0].energy - e0, w.props().count(), w.props_gone().to_vec(), w.state_hash())
        };
        let (dm, de, left, gone, h1) = run(true);
        let (cm, ce, ..) = run(false);
        assert_eq!(dm - cm, 9 * SCALE, "exactly both props' mass on top of income");
        assert_eq!(de - ce, 40 * SCALE, "exactly the tree's energy on top of income");
        assert_eq!(left, 1, "the far rock still stands");
        assert_eq!(gone, vec![(1, 2), (3, 4)], "reclaimed props reported in order for the renderer");
        assert_eq!(run(true).4, h1, "prop reclaim is deterministic");
    }

    #[test]
    fn observer_apm_and_army_summary_track_commands_without_touching_the_hash() {
        let mut a = test_world(7);
        let mut b = test_world(7);
        let army = a.armies()[0].id;
        let unit = a.units().find(|u| u.army == army && !u.role.is_structure()).map(|u| u.id).unwrap();
        for k in 0..30 {
            a.apply_command_direct(
                army,
                Command::Move { units: vec![unit], x: (100 + k) * SCALE, y: 100 * SCALE, queue: false },
            );
            b.apply_command_direct(
                army,
                Command::Move { units: vec![unit], x: (100 + k) * SCALE, y: 100 * SCALE, queue: false },
            );
            a.step();
            b.step();
        }
        assert_eq!(a.state_hash(), b.state_hash());
        // 30 commands in 30 ticks: the window floor is 10 s, so 30 actions over 10 s -> 180 APM.
        assert_eq!(a.apm(army), 180);
        assert_eq!(a.apm(army + 1), 0);
        let (mobile, _s, value) = a.army_summary(army);
        let expect: i64 = a
            .units()
            .filter(|u| u.alive && u.army == army && !u.role.is_structure() && u.role != Role::Commander)
            .map(|u| a.catalog().get(&u.type_id).unwrap().cost_mass)
            .sum();
        assert!(mobile >= 1);
        assert_eq!(value, expect / SCALE, "army value excludes the commander");
        // Old entries age out of the one-minute window.
        for _ in 0..(APM_WINDOW_TICKS + 5) {
            a.step();
        }
        assert_eq!(a.apm(army), 0);
    }

    #[test]
    fn engineers_reclaim_live_walls_for_their_mass_cost() {
        let mut w = wall_world();
        w.catalog.types.get_mut("RWALL").unwrap().cost_mass = 20 * SCALE;
        let wall = w.spawn_unit(0, "RWALL", (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2)).unwrap();
        let eng = w.spawn_unit(0, "RENG", (94 * SCALE, 100 * SCALE)).unwrap();
        w.step();
        assert!(w.is_wall_cell((100 * SCALE, 100 * SCALE)));
        w.armies[0].mass = 0;
        let mut control = w.clone();
        w.issue(
            0,
            Command::Reclaim { units: vec![eng], x: 100 * SCALE + SCALE / 2, y: 100 * SCALE + SCALE / 2, queue: false },
        );
        w.run(30);
        control.run(30);
        assert!(w.unit(wall).is_none(), "wall reclaimed away");
        assert!(w.wrecks().next().is_none(), "reclaimed units leave no wreck");
        assert_eq!(w.armies[0].mass - control.armies[0].mass, 20 * SCALE, "refunds the wall's mass cost");
        assert!(!w.is_wall_cell((100 * SCALE, 100 * SCALE)), "path grid re-opened");
        assert!(w.unit(eng).unwrap().orders.is_empty());
    }

    /// SEB-7 (Phase 31 leftover): reclaiming a station refunds its mass cost, leaves
    /// no station wreck, re-opens the path grid, and its pods die with it (FA
    /// `TPodTowerUnit.OnDestroy` kills the pods).
    #[test]
    fn engineers_reclaim_stations_and_their_pods_die_with_them() {
        let mut w = station_world();
        let ken = w.spawn_unit(0, "RKEN", (100 * SCALE, 100 * SCALE)).unwrap();
        let eng = w.spawn_unit(0, "RENG", (94 * SCALE, 100 * SCALE)).unwrap();
        assert_eq!(w.pods_of(ken).len(), 1, "station spawns with its pod");
        assert!(!w.site_is_free("RPD", 100 * SCALE, 100 * SCALE), "station blocks its cell");
        w.armies[0].mass = 0;
        let mut control = w.clone();
        w.issue(0, Command::Reclaim { units: vec![eng], x: 100 * SCALE, y: 100 * SCALE, queue: false });
        w.run(60);
        control.run(60);
        assert!(w.unit(ken).is_none(), "station reclaimed away");
        assert!(w.pods_of(ken).is_empty(), "pod died with the station");
        assert_eq!(w.armies[0].mass - control.armies[0].mass, 50 * SCALE, "refunds the mass cost");
        let wrecks: Vec<i64> = w.wrecks().map(|r| r.mass_left).collect();
        assert_eq!(wrecks, vec![25 * SCALE * 81 / 100], "pod wreck only, no station wreck");
        assert_eq!(w.kills, 1, "the pod's death counts, the reclaim does not");
        assert!(w.site_is_free("RPD", 100 * SCALE, 100 * SCALE), "path grid re-opened");
        assert!(w.unit(eng).unwrap().orders.is_empty());
    }

    #[test]
    fn fire_states_hold_return_and_fire_at_will() {
        let setup = |a_state: FireState, b_state: FireState| {
            let mut w = wall_world();
            let a = w.spawn_unit(0, "RT", (100 * SCALE, 100 * SCALE)).unwrap();
            let b = w.spawn_unit(1, "BT", (112 * SCALE, 100 * SCALE)).unwrap();
            w.issue(0, Command::SetFireState { units: vec![a], state: a_state });
            w.issue(1, Command::SetFireState { units: vec![b], state: b_state });
            w.step();
            (w, a, b)
        };
        let hurt = |w: &Skirmish, id: UnitId| w.unit(id).is_none_or(|u| u.hp < u.max_hp);
        let (mut w, a, b) = setup(FireState::HoldFire, FireState::HoldFire);
        w.run(30);
        assert!(!hurt(&w, a) && !hurt(&w, b), "both holding fire");
        let (mut w, a, b) = setup(FireState::ReturnFire, FireState::HoldFire);
        w.run(30);
        assert!(!hurt(&w, b), "return-fire waits to be shot at");
        w.issue(1, Command::Attack { units: vec![b], target: a, queue: false });
        w.run(30);
        assert!(hurt(&w, a) && hurt(&w, b), "attacked, it shoots back");
        let (mut w, _a, b) = setup(FireState::FireAtWill, FireState::HoldFire);
        w.run(30);
        assert!(hurt(&w, b), "fire at will engages on its own");
    }

    #[test]
    fn ground_fire_hits_what_stands_at_the_point_even_when_holding_fire() {
        let mut w = wall_world();
        let arty = w.spawn_unit(0, "RA", (100 * SCALE, 100 * SCALE)).unwrap();
        let target = w.spawn_unit(1, "BENG", (120 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::SetFireState { units: vec![arty], state: FireState::HoldFire });
        w.run(10);
        assert_eq!(w.shots_fired(), 0);
        w.issue(0, Command::AttackGround { units: vec![arty], x: 120 * SCALE, y: 100 * SCALE, queue: false });
        w.run(40);
        assert!(w.shots_fired() >= 1, "ground fire shoots");
        assert!(w.unit(target).is_none_or(|u| u.hp < u.max_hp), "the shell lands on the unit at the point");
        assert!(
            matches!(w.unit(arty).unwrap().orders.front(), Some(UnitOrder::AttackGround { .. })),
            "ground fire persists"
        );
    }

    /// SEB-10 (Phase 34 leftover): an artillery blast clears the props in its
    /// radius and pays nothing for them (only reclaim pays).
    #[test]
    fn artillery_blast_clears_props_without_paying() {
        let mut w = wall_world();
        w.set_props(vec![
            MapProp { pos: (120 * SCALE, 100 * SCALE), mass: 20 * SCALE, energy: 0, src_xz: (1, 1) },
            MapProp { pos: (121 * SCALE, 100 * SCALE), mass: 20 * SCALE, energy: 0, src_xz: (2, 2) },
            MapProp { pos: (125 * SCALE, 100 * SCALE), mass: 20 * SCALE, energy: 0, src_xz: (3, 3) },
        ]);
        let arty = w.spawn_unit(0, "RA", (100 * SCALE, 100 * SCALE)).unwrap();
        w.armies[0].mass = 0;
        w.issue(0, Command::AttackGround { units: vec![arty], x: 120 * SCALE, y: 100 * SCALE, queue: false });
        w.run(60);
        assert!(w.shots_fired() >= 1);
        assert_eq!(w.props().count(), 1, "blast props gone, distant one stands");
        assert!(w.prop_at((125 * SCALE, 100 * SCALE), PROP_SNAP).is_some());
        assert_eq!(w.props_destroyed(), &[(120 * SCALE, 100 * SCALE), (121 * SCALE, 100 * SCALE)]);
        assert_eq!(w.props_gone(), &[(1, 1), (2, 2)], "destroyed instances hide");
        assert!(w.armies[0].mass < 20 * SCALE, "no payout for destruction");
    }

    /// SEB-10: a direct shell churns its immediate spot (1 m floor).
    #[test]
    fn direct_shell_churns_its_immediate_spot() {
        let mut w = wall_world();
        // The test tank is a beam unit; give it a shell so the direct-fire path runs.
        let rt = w.catalog.types.get_mut("RT").unwrap();
        rt.weapons[0].beam = false;
        rt.weapons[0].muzzle_velocity = 14 * SCALE / TICK_HZ as i64;
        w.set_props(vec![
            MapProp { pos: (120 * SCALE, 100 * SCALE), mass: 4 * SCALE, energy: 0, src_xz: (1, 1) },
            MapProp { pos: (123 * SCALE, 100 * SCALE), mass: 4 * SCALE, energy: 0, src_xz: (2, 2) },
        ]);
        let wall = w.spawn_unit(1, "RWALL", (120 * SCALE, 100 * SCALE)).unwrap();
        let tank = w.spawn_unit(0, "RT", (108 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![tank], target: wall, queue: false });
        w.run(60);
        assert!(w.shots_fired() >= 1);
        assert_eq!(w.props().count(), 1);
        assert!(w.prop_at((123 * SCALE, 100 * SCALE), PROP_SNAP).is_some());
        assert_eq!(w.props_destroyed(), &[(120 * SCALE, 100 * SCALE)]);
    }

    /// SEB-9: a torpedo defense kills an enemy torpedo mid-flight (FA: a 1-hp torpedo
    /// vs a 2-damage countermeasure is one shot) but lets an untagged shell through.
    #[test]
    fn torpedo_defense_kills_torpedo_but_not_shell() {
        let run_with = |torpedo: bool| {
            let mut w = wall_world();
            // The test tank is a beam unit; give it a torpedo tube.
            let rt = w.catalog.types.get_mut("RT").unwrap();
            rt.weapons[0].beam = false;
            rt.weapons[0].muzzle_velocity = 14 * SCALE / TICK_HZ as i64;
            rt.weapons[0].torpedo = torpedo;
            // A frigate: an unarmed wall with a torpedo-defense mount.
            let frig = w.catalog.types.get_mut("RWALL").unwrap();
            frig.ext.intercept_torpedo = true;
            frig.ext.intercept_torp_radius = 30 * SCALE;
            frig.ext.intercept_torp_min = 0;
            frig.ext.intercept_reset = 5;
            let target = w.spawn_unit(0, "RWALL", (120 * SCALE, 100 * SCALE)).unwrap();
            let guard = w.spawn_unit(0, "RWALL", (114 * SCALE, 100 * SCALE)).unwrap();
            let sub = w.spawn_unit(1, "RT", (108 * SCALE, 100 * SCALE)).unwrap();
            w.issue(1, Command::Attack { units: vec![sub], target, queue: false });
            w.run(60);
            assert!(w.shots_fired() >= 1);
            (w.unit(guard).unwrap().hp, w.unit(target).unwrap().hp)
        };
        let full = 4000 * SCALE;
        assert_eq!(run_with(true), (full, full), "every torpedo intercepted");
        let (guard_hp, _) = run_with(false);
        assert!(guard_hp < full, "a plain shell hits the guard");
    }

    /// SEB-9: the defense cannot engage inside its `MinRadius` (the destroyer's 15 m):
    /// a torpedo that stays close hits like a normal shell and leaves no reload behind.
    #[test]
    fn torpedo_min_radius_lets_close_torpedoes_through() {
        let mut w = wall_world();
        let rt = w.catalog.types.get_mut("RT").unwrap();
        rt.weapons[0].beam = false;
        rt.weapons[0].muzzle_velocity = 14 * SCALE / TICK_HZ as i64;
        rt.weapons[0].torpedo = true;
        let frig = w.catalog.types.get_mut("RWALL").unwrap();
        frig.ext.intercept_torpedo = true;
        frig.ext.intercept_torp_radius = 30 * SCALE;
        frig.ext.intercept_torp_min = 15 * SCALE;
        frig.ext.intercept_reset = 5;
        let target = w.spawn_unit(0, "RWALL", (120 * SCALE, 100 * SCALE)).unwrap();
        let guard = w.spawn_unit(0, "RWALL", (114 * SCALE, 100 * SCALE)).unwrap();
        let sub = w.spawn_unit(1, "RT", (108 * SCALE, 100 * SCALE)).unwrap();
        w.issue(1, Command::Attack { units: vec![sub], target, queue: false });
        w.run(60);
        assert!(w.shots_fired() >= 1);
        // The whole 12 m flight stays inside the 15 m minimum: no interception, the
        // torpedo strikes the guard, and the mount never goes on reload.
        assert!(w.unit(guard).unwrap().hp < 4000 * SCALE);
        assert_eq!(w.unit(target).unwrap().hp, 4000 * SCALE);
        assert_eq!(w.unit(guard).unwrap().intercept_torp_cd, 0);
    }

    /// SEB-9: a deflector mount stops a tactical missile inside 5 m and goes on
    /// reload; without the mount the missile lands.
    #[test]
    fn deflector_stops_tactical_missile_in_radius() {
        let run_with = |defend: bool, ticks: u64| {
            let mut w = wall_world();
            if defend {
                let rpd = w.catalog.types.get_mut("RPD").unwrap();
                rpd.intercept_radius = 5 * SCALE;
                rpd.ext.intercept_tactical = true;
                rpd.ext.intercept_reset = 10;
            }
            let target = w.spawn_unit(0, "RWALL", (120 * SCALE, 100 * SCALE)).unwrap();
            let guard = w.spawn_unit(0, "RPD", (100 * SCALE, 100 * SCALE)).unwrap();
            // A tactical missile in flight, straight through the guard's radius.
            let pid = w.next_projectile_id;
            w.next_projectile_id += 1;
            w.projectiles.insert(
                pid,
                Projectile {
                    id: pid,
                    army: 1,
                    start: Vec2 { x: 80 * SCALE, y: 100 * SCALE },
                    pos: Vec2 { x: 80 * SCALE, y: 100 * SCALE },
                    target: Vec2 { x: 120 * SCALE, y: 100 * SCALE },
                    speed: 2 * SCALE,
                    damage: 25 * SCALE,
                    splash_radius: 0,
                    arc_height: 0,
                    ticks_lived: 0,
                    total_ticks: 20,
                    class: ShellClass::Missile,
                    target_air: false,
                    direct: false,
                    shooter: 0,
                    z: 0,
                    start_z: 0,
                    target_z: 0,
                    stun_ticks: 0,
                    stun_radius: 0,
                    emp_shield_break: false,
                    wreck_mass: 0,
                    kind: DamageKind::Normal,
                    outer: (0, 0),
                    shell: ShellExtra::default(),
                    weapon_slot: NO_BP_SLOT,
                    drop_alt: 0,
                    is_torpedo: false,
                },
            );
            w.run(ticks);
            (w.unit(target).unwrap().hp, w.unit(guard).unwrap().intercept_cd, w.projectiles.is_empty())
        };
        let full = 4000 * SCALE;
        assert_eq!(run_with(true, 12), (full, 6, true), "intercepted at tick 8, reload 10");
        let (hp, _, _) = run_with(false, 25);
        assert!(hp < full, "an undefended missile lands");
    }

    /// SEB-9: a sonar-only station hears a ship as a blip but not a tank at the same
    /// distance (sonar is naval-only; it carries no radar).
    #[test]
    fn sonar_hears_ships_but_not_tanks() {
        let mut w = wall_world();
        w.catalog.types.get_mut("RPD").unwrap().sonar_radius = 35 * SCALE;
        w.catalog.types.get_mut("BT").unwrap().domain = NavDomain::Naval;
        w.spawn_unit(0, "RPD", (100 * SCALE, 100 * SCALE)).unwrap();
        let ship = w.spawn_unit(1, "BT", (130 * SCALE, 100 * SCALE)).unwrap();
        let tank = w.spawn_unit(1, "RT", (100 * SCALE, 130 * SCALE)).unwrap();
        w.run(1);
        assert_eq!(w.catalog.types["RPD"].radar_radius, 0, "no radar aboard");
        assert_eq!(w.intel_visibility(0, w.unit(ship).unwrap()), IntelVisibility::RadarBlip, "ship heard on sonar");
        assert_eq!(
            w.intel_visibility(0, w.unit(tank).unwrap()),
            IntelVisibility::Hidden,
            "sonar is blind to land units"
        );
    }

    /// Rules 53: a kill by a unit's area weapon (T2/T3 artillery, missiles, bombs) levels the
    /// shooter up like a direct hit does; a shell landing after its shooter died credits nobody.
    fn vet_world(tier: u8, area: bool) -> (Skirmish, UnitId, UnitId) {
        let mut w = test_world(5);
        let t = w.catalog.types.get_mut(if area { "RA" } else { "RT" }).unwrap();
        t.tier = tier;
        t.vet_thresholds = [1, 2, 3, 4, 5];
        let shooter = w.spawn_unit(0, if area { "RA" } else { "RT" }, (100 * SCALE, 100 * SCALE)).unwrap();
        let victim = w.spawn_unit(1, "BT", (110 * SCALE, 100 * SCALE)).unwrap();
        w.bench_unit_mut(victim).unwrap().hp = SCALE;
        w.issue(0, Command::Attack { units: vec![shooter], target: victim, queue: false });
        (w, shooter, victim)
    }

    #[test]
    fn area_weapon_kills_level_up_t2_and_t3_shooters() {
        for tier in [2u8, 3] {
            let (mut w, shooter, victim) = vet_world(tier, true);
            w.run(200);
            assert!(w.unit(victim).is_none_or(|u| !u.alive), "tier {tier}: the shell kills the victim");
            let s = w.unit(shooter).unwrap();
            assert_eq!(s.vet_kills, 1, "tier {tier}: the shooter is credited");
            assert_eq!(s.vet_level, 1, "tier {tier}: and levels up");
        }
    }

    #[test]
    fn direct_fire_kills_still_level_up() {
        let (mut w, shooter, victim) = vet_world(1, false);
        w.run(200);
        assert!(w.unit(victim).is_none_or(|u| !u.alive));
        let s = w.unit(shooter).unwrap();
        assert_eq!((s.vet_kills, s.vet_level), (1, 1));
    }

    #[test]
    fn shell_landing_after_its_shooter_died_credits_nobody() {
        let (mut w, shooter, victim) = vet_world(3, true);
        for _ in 0..200 {
            w.step();
            if !w.projectiles.is_empty() {
                break;
            }
        }
        assert!(!w.projectiles.is_empty(), "a shell is in flight");
        w.kill_unit_for_test(shooter);
        w.run(200);
        assert!(w.unit(victim).is_none_or(|u| !u.alive), "the shell still kills the victim");
        assert!(w.unit(shooter).is_none_or(|u| u.vet_kills == 0 && u.vet_level == 0), "a dead shooter earns nothing");
    }

    /// SEB-46: an `OnFire` stun (Chrono Dampener) novas around the firer when the
    /// weapon fires — nearby enemies are stunned, the distant impact is not — and
    /// `TargetDisallow` tiers are refused.
    #[test]
    fn onfire_stun_novas_around_the_firer_and_refuses_disallowed_tiers() {
        let mut w = wall_world();
        let rt = w.catalog.types.get_mut("RT").unwrap();
        rt.weapons[0].fire.stun_on_fire = Some((35, 5 * SCALE));
        rt.weapons[0].fire.stun_disallow = 1 << 1; // TECH1 refused
        let shooter = w.spawn_unit(0, "RT", (100 * SCALE, 100 * SCALE)).unwrap();
        let target = w.spawn_unit(1, "RWALL", (112 * SCALE, 100 * SCALE)).unwrap();
        let t1 = w.spawn_unit(1, "BT", (103 * SCALE, 100 * SCALE)).unwrap();
        let t2 = w.spawn_unit(1, "BT2", (97 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![shooter], target, queue: false });
        w.run(20);
        assert!(w.shots_fired() >= 1);
        assert_eq!(w.unit(target).unwrap().stunned, 0, "no impact stun");
        assert_eq!(w.unit(t1).unwrap().stunned, 0, "T1 refused");
        assert!(w.unit(t2).unwrap().stunned > 0, "T2 stunned by the nova");
    }

    /// SEB-9: interception is deterministic (same hash twice, 1t == 4t).
    #[test]
    fn torpedo_interception_is_deterministic_across_thread_counts() {
        let run_with = |threads: usize| {
            let mut w = wall_world();
            let rt = w.catalog.types.get_mut("RT").unwrap();
            rt.weapons[0].beam = false;
            rt.weapons[0].muzzle_velocity = 14 * SCALE / TICK_HZ as i64;
            rt.weapons[0].torpedo = true;
            let frig = w.catalog.types.get_mut("RWALL").unwrap();
            frig.ext.intercept_torpedo = true;
            frig.ext.intercept_torp_radius = 30 * SCALE;
            frig.ext.intercept_torp_min = 0;
            frig.ext.intercept_reset = 5;
            let target = w.spawn_unit(0, "RWALL", (120 * SCALE, 100 * SCALE)).unwrap();
            w.spawn_unit(0, "RWALL", (114 * SCALE, 100 * SCALE)).unwrap();
            let sub = w.spawn_unit(1, "RT", (108 * SCALE, 100 * SCALE)).unwrap();
            w.issue(1, Command::Attack { units: vec![sub], target, queue: false });
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            w.run(60);
            assert!(w.shots_fired() >= 1);
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    /// SEB-9 on FA data: torpedo weapons resolve from their projectile's categories
    /// (table-less ship torpedoes are torpedoes; depth charges, cluster shells and Aeon
    /// bomber "torpedoes" are not), and every torpedo defense parses its envelope.
    #[test]
    fn fa_torpedo_flags_and_defenses_match_blueprint_data() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let weapon = |id: &str, label: &str| {
            cat.get(id)
                .unwrap_or_else(|| panic!("{id} in catalog"))
                .weapons
                .iter()
                .find(|x| x.label == label)
                .unwrap_or_else(|| panic!("{id} {label}"))
                .clone()
        };
        // Aeon destroyer: table-less torpedo, depth charge, and the defense itself.
        let torp = weapon("UAS0201", "Torpedo1");
        assert!(torp.torpedo, "Torpedo1 fires AANTorpedo01 (TORPEDO)");
        assert!(torp.naval_only, "table-less torpedoes never hit land");
        let dc = weapon("UAS0201", "DepthCharge");
        assert!(!dc.torpedo, "depth charges are not TORPEDO-category");
        assert!(dc.sub_only && dc.naval_only);
        let dd = cat.get("UAS0201").unwrap();
        assert!(!dd.weapons.iter().any(|x| x.label == "AntiTorpedo"), "defenses never fire at units");
        assert!(dd.ext.intercept_torpedo);
        assert_eq!(dd.ext.intercept_torp_radius, 45 * SCALE);
        assert_eq!(dd.ext.intercept_torp_min, 15 * SCALE);
        assert_eq!(dd.ext.intercept_reset, 39, "RoF 0.26/s at 10 Hz");
        // UEF frigate: the small mount.
        let frig = cat.get("UES0201").unwrap();
        assert!(frig.ext.intercept_torpedo);
        assert_eq!(frig.ext.intercept_torp_radius, 30 * SCALE);
        assert_eq!(frig.ext.intercept_torp_min, 15 * SCALE);
        // The lookalikes: CZAR depth charges and the Aeon bombers' shells are Anti Navy
        // but not torpedoes; UEF/Cybran bomber torpedoes are.
        assert!(!weapon("UAA0310", "DepthCharge01").torpedo);
        assert!(!weapon("UAA0204", "Bomb").torpedo, "Aeon T2 bomber drops depth charges");
        assert!(!weapon("XAA0306", "Bomb").torpedo, "Aeon T3 bomber fires cluster shells");
        assert!(weapon("UEA0204", "Torpedo").torpedo);
        assert!(weapon("UEA0204", "Torpedo").naval_only);
        assert!(weapon("URA0204", "Bomb").torpedo);
        // Ship tactical defenses engage now (cruisers are not `MissileDefense` roles).
        let cruiser = cat.get("UAS0202").unwrap();
        assert!(cruiser.ext.intercept_tactical);
        assert!(!cruiser.ext.intercept_torpedo);
        assert_eq!(cruiser.intercept_radius, 30 * SCALE);
        assert_eq!(cat.get("UAS0302").unwrap().intercept_radius, 50 * SCALE);
        // SEB-9 deploy check (Phase 33 leftover, closed by Phase 193): mobile
        // artillery unpacks and locks motion; the Seraphim sniper keeps the ability
        // string with unpacking disabled in its own blueprint.
        let mma = weapon("UEL0304", "MainGun");
        assert!(mma.fire.unpacks && mma.fire.unpack_locks_motion);
        assert!(weapon("URL0401", "Gun01").fire.unpacks, "Scathis deploys");
        assert!(
            !cat.get("XSL0305").unwrap().weapons.iter().any(|x| x.fire.unpacks),
            "FA disables the Seraphim sniper's unpack"
        );
        assert!(!cat.get("UAL0304").unwrap().weapons.iter().any(|x| x.fire.unpacks), "the Aeon MMA has no unpack keys");
        // Ground batteries unchanged.
        let tmd = cat.get("UAB4201").unwrap();
        assert!(tmd.ext.intercept_tactical && !tmd.ext.intercept_strategic && !tmd.ext.intercept_torpedo);
        assert_eq!(tmd.intercept_radius, 30 * SCALE);
        let smd = cat.get("UAB4302").unwrap();
        assert!(smd.ext.intercept_strategic && smd.ext.ammo_cap == 7, "MaxProjectileStorage 7");
        // SEB-46: `SetRegenRate` enhancements (Nano-Repair and the SCU integrity
        // systems) land on their absolute value instead of adding to the base.
        let roots = Catalog::read_blueprints(&game_dir).unwrap();
        let regen_add = |uid: &str, enh: &str| {
            let e = roots.get(uid).unwrap().get("Enhancements").unwrap().get(enh).unwrap().clone();
            let ctx = crate::skirmish::abilities::EnhCtx {
                unit_id: uid,
                build_rate: 0.0,
                vision: 0,
                omni: 0,
                regen: cat.get(uid).unwrap().ext.regen_per_sec,
                primary: None,
                radii: vec![],
            };
            crate::skirmish::abilities::fa_enhancement_buffs(enh, &e, &ctx)
                .0
                .iter()
                .find(|m| m.affect == crate::skirmish::abilities::BuffAffect::Regen)
                .unwrap()
                .add
        };
        assert_eq!(regen_add("UEL0001", "DamageStablization"), 190 * SCALE, "Nano sets 200 over base 10");
        assert_eq!(regen_add("UAL0301", "SystemIntegrityCompensator"), 283 * SCALE);
        assert_eq!(regen_add("URL0301", "SelfRepairSystem"), 375 * SCALE);
        assert_eq!(regen_add("UEL0001", "AdvancedEngineering"), 20 * SCALE, "buff Adds stay whole");
        // Sonar parses beside radar (the shore launcher hears ships with no radar).
        let launcher = cat.get("UEB2109").unwrap();
        assert_eq!(launcher.radar_radius, 0);
        assert_eq!(launcher.sonar_radius, 35 * SCALE);
        assert_eq!(cat.get("UES0201").unwrap().sonar_radius, 37 * SCALE);
        assert_eq!(cat.get("UES0103").unwrap().sonar_radius, 82 * SCALE);
        // SEB-46: stun `TargetAllow` / `TargetDisallow` masks across the roster.
        assert_eq!(weapon("URL0103", "MainGun").fire.stun_tiers, (1 << 1) | (1 << 2), "Medusa stuns T1/T2");
        assert_eq!(weapon("URA0104", "EMPCannon").fire.stun_disallow, (1 << 3) | (1 << 4) | (1 << 5));
        assert_eq!(weapon("UAA0103", "Bomb").fire.stun_disallow, (1 << 3) | (1 << 4) | (1 << 5));
        assert_eq!(weapon("URL0301", "RightDisintegrator").fire.stun_disallow, (1 << 4) | (1 << 5));
        let sub_nuke = cat.get("URS0304").unwrap().missile_stun.unwrap();
        assert_eq!((sub_nuke.2, sub_nuke.3), (0, (1 << 3) | (1 << 4) | (1 << 5)), "sub-nuke stun refuses T3+");
        // Cybran deflector: radius 5 at one redirect per second, tac only.
        let brick = cat.get("URL0303").unwrap();
        assert!(brick.ext.intercept_tactical);
        assert!(!brick.ext.intercept_strategic && !brick.ext.intercept_torpedo);
        assert_eq!(brick.intercept_radius, 5 * SCALE);
        assert_eq!(brick.ext.intercept_reset, 10, "one redirect per second");
        // The full torpedo-defense roster: 18 units carry a `TORPEDO` countermeasure.
        let mut defended: Vec<&str> =
            cat.types.values().filter(|t| t.ext.intercept_torpedo).map(|t| t.id.as_str()).collect();
        defended.sort_unstable();
        assert_eq!(
            defended,
            [
                "UAS0103", "UAS0201", "UAS0305", "UAS0401", "UES0201", "URS0201", "XAS0204", "XAS0306", "XES0102",
                "XES0307", "XRL0305", "XRL0403", "XRS0204", "XRS0205", "XSB2205", "XSS0201", "XSS0203", "XSS0304",
            ],
            "torpedo-defense roster"
        );
    }

    /// SEB-46: the Cybran SCU's disintegrator stun starts disabled in the unit script
    /// and `EMPCharge` re-enables it (the `DisableBuff`/`ReEnableBuff` pair).
    #[test]
    fn fa_emp_charge_unlocks_scu_disintegrator_stun() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let gun = cat.get("URL0301").unwrap().weapons.iter().find(|x| x.label == "RightDisintegrator").unwrap().clone();
        assert!(gun.stun.is_some(), "the stun buff still parses");
        assert_eq!(gun.stun_gated_by.as_deref(), Some("EMPCharge"));
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let setups = [
            ArmySetup { name: "A".into(), faction: 2, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 0, start: (236 * SCALE, 20 * SCALE), team: 1 },
        ];
        let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 13).unwrap();
        let scu = w.spawn_unit(0, "URL0301", (100 * SCALE, 100 * SCALE)).unwrap();
        let live =
            |w: &Skirmish| w.unit(scu).unwrap().weapons.iter().find(|x| x.bp_slot == gun.bp_slot).unwrap().clone();
        assert!(live(&w).stun.is_none(), "gated stun starts off");
        assert!(live(&w).damage > 0, "the gun still shoots ungated");
        w.complete_enhancement(scu, "EMPCharge");
        assert!(live(&w).stun.is_some(), "EMPCharge unlocks the stun");
        w.complete_enhancement(scu, "EMPChargeRemove");
        assert!(live(&w).stun.is_none(), "removing the charge gates it again");
    }

    /// SEB-9: the Eye of Rhianne's scry sees around its target, charges per
    /// retarget, dies with the Eye and stalls with upkeep. The Seraphim ACU parses to
    /// nothing (its `TargetLocation` button ships inactive in FA).
    #[test]
    fn fa_remote_viewing_scry_sees_stalls_and_dies() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let eye = cat.get("XAB3301").unwrap();
        let rv = eye.ext.remote_viewing.unwrap();
        assert_eq!((rv.radius, rv.initial_drain), (25 * SCALE, 10_000 * SCALE));
        assert_eq!(eye.ext.intel.reactivate_ticks, 100, "ReactivateTime 10 s");
        assert!(cat.get("XSL0001").unwrap().ext.remote_viewing.is_none(), "ACU button inactive");
        let setups = [
            ArmySetup { name: "A".into(), faction: 1, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 0, start: (236 * SCALE, 20 * SCALE), team: 1 },
        ];
        let run_with = |threads: usize| {
            let mut w = Skirmish::new(
                cat.clone(),
                PathGrid::new(64, 64, 4 * SCALE),
                (256 * SCALE, 256 * SCALE),
                vec![],
                &setups,
                15,
            )
            .unwrap();
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            let eye = w.spawn_unit(0, "XAB3301", (20 * SCALE, 20 * SCALE)).unwrap();
            let foe = w.spawn_unit(1, "UEL0202", (200 * SCALE, 200 * SCALE)).unwrap();
            // A real grid: 3× T3 power (+7500/s over the 5000/s upkeep) and 4× storage.
            let mut pgens = Vec::new();
            for i in 0..3 {
                pgens.push(w.spawn_unit(0, "UAB1301", ((60 + i * 4) * SCALE, 20 * SCALE)).unwrap());
            }
            for i in 0..4 {
                w.spawn_unit(0, "UAB1105", (20 * SCALE, (30 + i * 4) * SCALE)).unwrap();
            }
            w.armies[0].energy = 20_000 * SCALE;
            assert_eq!(w.intel_visibility(0, w.unit(foe).unwrap()), IntelVisibility::Hidden);
            assert!(w.set_remote_view(eye, (200 * SCALE, 200 * SCALE)));
            assert_eq!(w.armies[0].energy, 10_000 * SCALE, "activation takes the drain");
            assert_eq!(w.intel_visibility(0, w.unit(foe).unwrap()), IntelVisibility::Visible);
            // A relocate re-charges; the old ground goes dark.
            w.armies[0].energy = 20_000 * SCALE;
            assert!(w.set_remote_view(eye, (40 * SCALE, 40 * SCALE)));
            assert_eq!(w.armies[0].energy, 10_000 * SCALE);
            assert_eq!(w.intel_visibility(0, w.unit(foe).unwrap()), IntelVisibility::Hidden);
            w.armies[0].energy = 20_000 * SCALE;
            assert!(w.set_remote_view(eye, (200 * SCALE, 200 * SCALE)));
            // Strictly-greater funds check, as in FA (`have > need`).
            w.armies[0].energy = 10_000 * SCALE;
            assert!(!w.set_remote_view(eye, (40 * SCALE, 40 * SCALE)), "exact funds refuse");
            w.armies[0].energy = 10_000 * SCALE - 1;
            assert!(!w.set_remote_view(eye, (40 * SCALE, 40 * SCALE)), "short funds refuse");
            // Losing the grid blacks the satellite out; rebuilding it brings the scry
            // back after ReactivateTime.
            for p in &pgens {
                w.kill_unit_for_test(*p);
            }
            w.armies[0].energy = 0;
            w.run(6);
            assert!(w.unit(eye).unwrap().maint_stalled, "the Eye stalls like radar");
            assert_eq!(w.intel_visibility(0, w.unit(foe).unwrap()), IntelVisibility::Hidden);
            pgens.clear();
            for i in 0..3 {
                pgens.push(w.spawn_unit(0, "UAB1301", ((60 + i * 4) * SCALE, 24 * SCALE)).unwrap());
            }
            w.armies[0].energy = 20_000 * SCALE;
            w.run(110);
            assert!(!w.unit(eye).unwrap().maint_stalled);
            assert_eq!(w.intel_visibility(0, w.unit(foe).unwrap()), IntelVisibility::Visible);
            // Death takes the satellite down.
            w.kill_unit_for_test(eye);
            w.run(2);
            assert_eq!(w.intel_visibility(0, w.unit(foe).unwrap()), IntelVisibility::Hidden);
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    /// SEB-9: naval-only weapons ignore land targets — a torpedo-only sub holds fire
    /// with only a tank in range and puts torpedoes in the water for a frigate.
    #[test]
    fn fa_naval_only_weapons_ignore_land_targets() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let sub_t = cat.get("XRS0204").unwrap();
        assert!(sub_t.weapons.iter().all(|w| !w.anti_surface || w.naval_only), "torpedo-only");
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let setups = [
            ArmySetup { name: "A".into(), faction: 2, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 0, start: (236 * SCALE, 20 * SCALE), team: 1 },
        ];
        let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 16).unwrap();
        let _sub = w.spawn_unit(0, "XRS0204", (100 * SCALE, 150 * SCALE)).unwrap();
        let tank = w.spawn_unit(1, "UEL0202", (100 * SCALE, 120 * SCALE)).unwrap();
        let tank_hp = w.unit(tank).unwrap().hp;
        w.run(100);
        assert_eq!(w.shots_fired(), 0, "no torpedo for a land target");
        assert_eq!(w.unit(tank).unwrap().hp, tank_hp, "the tank is untouched");
        let frig = w.spawn_unit(1, "UES0201", (130 * SCALE, 150 * SCALE)).unwrap();
        w.units.get_mut(&frig).unwrap().fire_state = FireState::HoldFire;
        w.run(100);
        assert!(w.shots_fired() > 0, "torpedoes away at the frigate");
    }

    /// SEB-9: regen never resurrects — a 0-hp unit dies at cleanup even with a huge
    /// regen rate (found via the pod parent-death leg: the SCU's 20 hp/s outran the kill).
    #[test]
    fn zero_hp_unit_dies_despite_regen() {
        let mut w = wall_world();
        let tank = w.spawn_unit(0, "RT", (100 * SCALE, 120 * SCALE)).unwrap();
        w.units.get_mut(&tank).unwrap().enh.regen_per_tick = 1_000_000;
        w.kill_unit_for_test(tank);
        w.run(1);
        assert!(w.unit(tank).is_none_or(|u| !u.alive), "0 hp is dead");
    }

    /// SEB-9: UEF shoulder-pod drones spawn on install, coexist with everything in
    /// their slot, die on remove or with their parent, and uninstall on death.
    #[test]
    fn fa_shoulder_pods_spawn_die_and_uninstall() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        assert!(cat.get("UEA0001").is_some() && cat.get("UEA0003").is_some(), "pod drones parse");
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let setups = [
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (236 * SCALE, 20 * SCALE), team: 1 },
        ];
        let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 14).unwrap();
        let acu = w.spawn_unit(0, "UEL0001", (100 * SCALE, 100 * SCALE)).unwrap();
        let names =
            |w: &Skirmish, id: UnitId| w.available_enhancements(id).iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert!(names(&w, acu).contains(&"LeftPod".to_string()));
        assert!(!names(&w, acu).contains(&"RightPod".to_string()), "RightPod needs LeftPod");
        w.complete_enhancement(acu, "LeftPod");
        assert!(names(&w, acu).contains(&"RightPod".to_string()), "prerequisite chain opens");
        w.complete_enhancement(acu, "RightPod");
        // Both pods plus a same-slot shield, as FA runs them.
        w.complete_enhancement(acu, "Shield");
        let installed =
            |w: &Skirmish| w.unit(acu).unwrap().enh.installed.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>();
        assert!(installed(&w).contains(&"LeftPod".to_string()), "RightPod does not evict LeftPod");
        assert!(installed(&w).contains(&"RightPod".to_string()));
        assert!(installed(&w).contains(&"Shield".to_string()), "pods do not block the shield");
        let pods = w.pods_of(acu);
        assert_eq!(pods.len(), 2);
        for p in &pods {
            assert_eq!(w.unit(*p).unwrap().type_id, "UEA0001");
            assert!(w.unit(*p).unwrap().alive);
        }
        let mut slots: Vec<String> = pods.iter().map(|p| w.unit(*p).unwrap().pod_slot.clone().unwrap()).collect();
        slots.sort();
        assert_eq!(slots, ["LeftPod", "RightPod"]);
        // Either remove kills both drones (FA kills both on either remove).
        w.complete_enhancement(acu, "LeftPodRemove");
        w.run(2);
        assert!(pods.iter().all(|p| w.unit(*p).is_none_or(|u| !u.alive)), "both drones die");
        assert!(!installed(&w).contains(&"LeftPod".to_string()));
        assert!(installed(&w).contains(&"Shield".to_string()), "the remove keeps the shield");
        // The SCU's engineering drone uninstalls when the drone dies.
        let scu = w.spawn_unit(0, "UEL0301", (120 * SCALE, 100 * SCALE)).unwrap();
        w.complete_enhancement(scu, "Pod");
        let drone = w.pods_of(scu);
        assert_eq!(drone.len(), 1);
        assert_eq!(w.unit(drone[0]).unwrap().type_id, "UEA0003");
        assert_eq!(w.unit(drone[0]).unwrap().pod_slot.as_deref(), Some("Pod"));
        w.kill_unit_for_test(drone[0]);
        w.run(2);
        assert!(w.unit(drone[0]).is_none_or(|u| !u.alive));
        assert!(!w.unit(scu).unwrap().enh.installed.iter().any(|(_, n)| n == "Pod"), "drone death uninstalls the slot");
        // Drones die with their parent.
        w.complete_enhancement(scu, "Pod");
        let drone = w.pods_of(scu);
        assert_eq!(drone.len(), 1);
        w.kill_unit_for_test(scu);
        w.run(3);
        assert!(w.unit(drone[0]).is_none_or(|u| !u.alive), "orphaned drone dies");
    }

    /// SEB-10: a death blast clears props, but air-burst flak spares the ground.
    #[test]
    fn death_blast_clears_props_but_flak_spares_them() {
        let mut w = wall_world();
        w.set_props(vec![
            MapProp { pos: (100 * SCALE, 101 * SCALE), mass: 4 * SCALE, energy: 0, src_xz: (1, 1) },
            MapProp { pos: (150 * SCALE, 150 * SCALE), mass: 4 * SCALE, energy: 0, src_xz: (2, 2) },
        ]);
        let mut boom_t = ty("RBOOM", Role::Generator, 100, 0, 0, 0);
        boom_t.ext.death_damage = 100 * SCALE;
        boom_t.ext.death_radius = 6 * SCALE;
        w.catalog.types.insert("RBOOM".into(), boom_t);
        let boom = w.spawn_unit(0, "RBOOM", (100 * SCALE, 100 * SCALE)).unwrap();
        w.units.get_mut(&boom).unwrap().hp = 0;
        w.step();
        assert_eq!(w.props().count(), 1, "death blast cleared its prop");
        assert_eq!(w.props_destroyed(), &[(100 * SCALE, 101 * SCALE)]);
        // An air-burst flak shell above the survivor leaves it standing.
        w.spawn_projectile_full(
            0,
            Vec2 { x: 150 * SCALE, y: 150 * SCALE },
            Vec2 { x: 150 * SCALE, y: 150 * SCALE },
            SCALE,
            50 * SCALE,
            3 * SCALE,
            ShellClass::Plain,
            true,
        );
        w.run(10);
        assert_eq!(w.props().count(), 1, "flak spares the ground");
        assert!(w.prop_at((150 * SCALE, 150 * SCALE), PROP_SNAP).is_some());
    }

    /// SEB-10: prop destruction is deterministic (same hash twice, 1t == 4t).
    #[test]
    fn prop_destruction_is_deterministic_across_thread_counts() {
        let run_with = |threads: usize| {
            let mut w = test_world(99);
            w.set_props(vec![
                MapProp { pos: (120 * SCALE, 100 * SCALE), mass: 20 * SCALE, energy: 0, src_xz: (1, 1) },
                MapProp { pos: (125 * SCALE, 100 * SCALE), mass: 20 * SCALE, energy: 0, src_xz: (2, 2) },
            ]);
            let arty = w.spawn_unit(0, "RA", (100 * SCALE, 100 * SCALE)).unwrap();
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            w.issue(0, Command::AttackGround { units: vec![arty], x: 120 * SCALE, y: 100 * SCALE, queue: false });
            w.run(60);
            assert_eq!(w.props().count(), 1);
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    #[test]
    fn ground_fire_respects_arcs_and_turns_slaved_hulls() {
        // Slaved shell gun facing east, ground point north: turns, then fires.
        let mut w = wall_world();
        let mut g = ty("GUN", Role::Mobile, 500, 3, 25, 26);
        g.weapons[0].beam = false;
        g.weapons[0].muzzle_velocity = 3 * SCALE;
        g.weapons[0].slave_to_body = true;
        g.weapons[0].slave_arc_mrad = 87;
        w.catalog.types.insert("GUN".into(), g);
        let gpos = (100 * SCALE, 150 * SCALE);
        let gun = w.spawn_unit(0, "GUN", gpos).unwrap();
        w.bench_hold(gun, gpos, Some((120 * SCALE, 150 * SCALE)), false);
        w.issue(0, Command::AttackGround { units: vec![gun], x: 100 * SCALE, y: 130 * SCALE, queue: false });
        w.run(3);
        assert_eq!(w.shots_fired(), 0, "holds ground fire across the hull");
        w.run(60);
        assert!(w.shots_fired() > 0, "turns, then fires at the point");

        // Stern-arc gun ordered at a point dead ahead of its hull: never fires.
        let mut w = wall_world();
        let mut g = ty("GUN", Role::Mobile, 500, 3, 25, 26);
        g.weapons[0].beam = false;
        g.weapons[0].muzzle_velocity = 3 * SCALE;
        g.weapons[0].heading_center_mrad = 3142;
        g.weapons[0].heading_range_mrad = 2618;
        w.catalog.types.insert("GUN".into(), g);
        let gun = w.spawn_unit(0, "GUN", gpos).unwrap();
        w.bench_hold(gun, gpos, Some((100 * SCALE, 130 * SCALE)), false);
        w.issue(0, Command::AttackGround { units: vec![gun], x: 100 * SCALE, y: 130 * SCALE, queue: false });
        w.run(60);
        assert_eq!(w.shots_fired(), 0, "stern arc never bears dead ahead");
    }

    #[test]
    fn guards_follow_and_defend_and_paused_factories_stop() {
        let mut w = wall_world();
        let vip = w.spawn_unit(0, "RENG", (60 * SCALE, 60 * SCALE)).unwrap();
        let guard = w.spawn_unit(0, "RT", (50 * SCALE, 60 * SCALE)).unwrap();
        w.issue(0, Command::Guard { units: vec![guard], target: vip, queue: false });
        w.issue(0, Command::Move { units: vec![vip], x: 140 * SCALE, y: 60 * SCALE, queue: false });
        w.run(250);
        let (g, v) = (w.unit(guard).unwrap().pos, w.unit(vip).unwrap().pos);
        assert!(dist_sq((g.x, g.y), (v.x, v.y)) <= (12 * SCALE as i128).pow(2), "guard kept up ({g:?} vs {v:?})");
        let raider = w.spawn_unit(1, "BENG", (v.x + 10 * SCALE, v.y)).unwrap();
        w.run(60);
        assert!(w.unit(raider).is_none_or(|u| u.hp < u.max_hp), "guard engaged the threat");

        let mut w = wall_world();
        let fac = w.spawn_unit(0, "RF", (100 * SCALE, 100 * SCALE)).unwrap();
        w.catalog.types.get_mut("RT").unwrap().build_work = 2_000;
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 });
        w.run(20);
        let p1 = w.unit(fac).unwrap().build.as_ref().unwrap().project.progress;
        w.issue(0, Command::SetBuildPaused { units: vec![fac], paused: true });
        w.run(30);
        let p2 = w.unit(fac).unwrap().build.as_ref().unwrap().project.progress;
        assert!(p2 <= p1 + 20, "paused factory makes no progress ({p1} -> {p2})");
        w.issue(0, Command::SetBuildPaused { units: vec![fac], paused: false });
        w.run(20);
        assert!(w.unit(fac).unwrap().build.as_ref().is_none_or(|b| b.project.progress > p2), "resumes");
    }

    /// SEB-56 (Phase 100 leftover): the FA production toggle (script bit 4) switches
    /// a fabricator-like producer off — no output, no upkeep — and back on. Generic
    /// pause (script bit 6) is construction only and leaves production running.
    #[test]
    fn production_toggle_switches_fabricator_off_and_on() {
        let mut w = test_world(7);
        // A fabricator: mass output with an energy upkeep, carrying the toggle cap.
        // (Commander: 100 mass + 2000 energy/tick; extractor: 200 mass/tick.)
        let fab_ty = w.catalog.types.get_mut("RM").unwrap();
        fab_ty.ext.production_toggle = true;
        fab_ty.ext.maint_energy_per_tick = 50;
        // The world starts with a commander and full storage; drain so deltas are exact.
        w.armies[0].mass = 0;
        w.armies[0].energy = 0;
        let fab = w.spawn_unit(0, "RM", (60 * SCALE, 60 * SCALE)).unwrap();
        let stores = |w: &Skirmish| (w.armies[0].mass, w.armies[0].energy);
        let (m0, e0) = stores(&w);
        w.run(50);
        let (m1, e1) = stores(&w);
        assert_eq!((m1 - m0, e1 - e0), (50 * 300, 50 * 1950), "on: fab + commander output, upkeep paid");
        // Generic pause stops construction, not production.
        w.issue(0, Command::SetBuildPaused { units: vec![fab], paused: true });
        w.run(50);
        let (m2, e2) = stores(&w);
        assert_eq!((m2 - m1, e2 - e1), (50 * 300, 50 * 1950), "generic pause leaves production running");
        w.issue(0, Command::SetBuildPaused { units: vec![fab], paused: false });
        // Production toggle off: commander output only, no upkeep.
        w.issue(0, Command::ToggleProduction { units: vec![fab], enabled: false });
        w.run(50);
        let (m3, e3) = stores(&w);
        assert_eq!((m3 - m2, e3 - e2), (50 * 100, 50 * 2000), "off: no output, no upkeep");
        let u = w.unit(fab).unwrap();
        assert!(u.production_off);
        assert!(!u.maint_stalled, "off is not stalled");
        // Back on: full output again.
        w.issue(0, Command::ToggleProduction { units: vec![fab], enabled: true });
        w.run(50);
        let (m4, e4) = stores(&w);
        assert_eq!((m4 - m3, e4 - e3), (50 * 300, 50 * 1950), "re-enabled");
        assert!(!w.unit(fab).unwrap().production_off);
    }

    /// SEB-56: the toggle only switches own living units whose blueprint carries the cap.
    #[test]
    fn production_toggle_ignores_units_without_the_cap() {
        let mut w = test_world(7);
        for id in ["RM", "BM"] {
            w.catalog.types.get_mut(id).unwrap().ext.production_toggle = true;
        }
        let fab = w.spawn_unit(0, "RM", (60 * SCALE, 60 * SCALE)).unwrap();
        let pgen = w.spawn_unit(0, "RP", (70 * SCALE, 70 * SCALE)).unwrap();
        let enemy = w.spawn_unit(1, "BM", (200 * SCALE, 200 * SCALE)).unwrap();
        // No cap (power plant), enemy unit, dead unit, unknown id: all rejected.
        assert!(!w.apply_command_direct(0, Command::ToggleProduction { units: vec![pgen], enabled: false }));
        assert!(!w.unit(pgen).unwrap().production_off);
        assert!(!w.apply_command_direct(0, Command::ToggleProduction { units: vec![enemy], enabled: false }));
        assert!(!w.unit(enemy).unwrap().production_off);
        w.units.get_mut(&fab).unwrap().alive = false;
        assert!(!w.apply_command_direct(0, Command::ToggleProduction { units: vec![fab], enabled: false }));
        assert!(!w.apply_command_direct(0, Command::ToggleProduction { units: vec![9999], enabled: false }));
        // Own living capped unit switches.
        w.units.get_mut(&fab).unwrap().alive = true;
        assert!(w.apply_command_direct(0, Command::ToggleProduction { units: vec![fab], enabled: false }));
        assert!(w.unit(fab).unwrap().production_off);
        assert!(w.apply_command_direct(1, Command::ToggleProduction { units: vec![enemy], enabled: false }));
        assert!(w.unit(enemy).unwrap().production_off);
    }

    /// SEB-56: toggling mid-run is deterministic (same hash twice, 1 thread == 4 threads).
    #[test]
    fn production_toggle_is_deterministic_across_thread_counts() {
        let run_with = |threads: usize| {
            let mut w = test_world(11);
            let fab_ty = w.catalog.types.get_mut("RM").unwrap();
            fab_ty.ext.production_toggle = true;
            fab_ty.ext.maint_energy_per_tick = 50;
            let fab = w.spawn_unit(0, "RM", (60 * SCALE, 60 * SCALE)).unwrap();
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            w.run(30);
            w.issue(0, Command::ToggleProduction { units: vec![fab], enabled: false });
            w.run(30);
            assert!(w.unit(fab).unwrap().production_off);
            w.issue(0, Command::ToggleProduction { units: vec![fab], enabled: true });
            w.run(40);
            assert!(!w.unit(fab).unwrap().production_off);
            w.hash_hex()
        };
        let h1 = run_with(1);
        assert_eq!(h1, run_with(1), "same hash twice");
        assert_eq!(h1, run_with(4), "1 thread == 4 threads");
    }

    /// SEB-56: the toggle cap parses from `General.ToggleCaps` (true, explicit false,
    /// and absent).
    #[test]
    fn production_toggle_cap_parsed_from_blueprint() {
        let parse = |src: &str| {
            let root = blueprint::parse_blueprint(src).unwrap();
            UnitType::from_blueprint("T", Role::Extractor, &root)
        };
        let t = parse(
            "UnitBlueprint { Categories = {'UEF','STRUCTURE','ECONOMIC'}, General = { ToggleCaps = { RULEUTC_ProductionToggle = true } } }",
        );
        assert!(t.ext.production_toggle);
        // The Paragon explicitly opts out (`= false`).
        let t = parse(
            "UnitBlueprint { Categories = {'UEF','STRUCTURE','ECONOMIC'}, General = { ToggleCaps = { RULEUTC_ProductionToggle = false } } }",
        );
        assert!(!t.ext.production_toggle);
        let t = parse("UnitBlueprint { Categories = {'UEF','STRUCTURE','ECONOMIC'} }");
        assert!(!t.ext.production_toggle);
    }

    /// SEB-56 on FA data: exactly the extractors, fabricators and Hives carry
    /// `RULEUTC_ProductionToggle` (23 blueprints; the Paragon sets it `false`).
    #[test]
    fn fa_production_toggle_caps_match_blueprint_data() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let mut got: Vec<String> =
            cat.types.iter().filter(|(_, t)| t.ext.production_toggle).map(|(id, _)| id.clone()).collect();
        got.sort();
        let mut want = vec![
            "UAB1103", "UAB1104", "UAB1202", "UAB1302", "UAB1303", "UEB1103", "UEB1104", "UEB1202", "UEB1302",
            "UEB1303", "URB1103", "URB1104", "URB1202", "URB1302", "URB1303", "XRB0104", "XRB0204", "XRB0304",
            "XSB1103", "XSB1104", "XSB1202", "XSB1302", "XSB1303",
        ];
        want.sort_unstable();
        assert_eq!(got, want, "toggle-cap unit set");
        if let Some(paragon) = cat.get("XAB1401") {
            assert!(!paragon.ext.production_toggle, "Paragon opts out");
        }
    }

    #[test]
    fn ferries_shuttle_idle_land_units_between_two_points() {
        let mut w = wall_world();
        let mut tr = ty("RTRANS", Role::Mobile, 300, 10, 0, 0);
        tr.domain = NavDomain::Air;
        tr.elevation = 8 * SCALE;
        tr.ext.transport = Some(TransportSpec {
            small: 6,
            medium: 2,
            large: 1,
            class2_size: 2,
            class3_size: 4,
            carries_commander: false,
        });
        w.catalog.types.insert("RTRANS".into(), tr);
        let t = w.spawn_unit(0, "RTRANS", (40 * SCALE, 40 * SCALE)).unwrap();
        let pax: Vec<UnitId> =
            (0..3).map(|i| w.spawn_unit(0, "RT", (60 * SCALE + i * 2 * SCALE, 60 * SCALE)).unwrap()).collect();
        let busy = w.spawn_unit(0, "RT", (61 * SCALE, 62 * SCALE)).unwrap();
        w.issue(0, Command::Move { units: vec![busy], x: 30 * SCALE, y: 200 * SCALE, queue: false });
        w.issue(
            0,
            Command::Ferry {
                transports: vec![t],
                from: (60 * SCALE, 60 * SCALE),
                to: (180 * SCALE, 160 * SCALE),
                queue: false,
            },
        );
        let mut delivered = false;
        for _ in 0..400 {
            w.step();
            if pax.iter().all(|p| {
                let u = w.unit(*p).unwrap();
                u.carried_by.is_none()
                    && dist_sq((u.pos.x, u.pos.y), (180 * SCALE, 160 * SCALE)) <= (10 * SCALE as i128).pow(2)
            }) {
                delivered = true;
                break;
            }
        }
        assert!(delivered, "all idle units at the pick-up point were ferried across");
        assert!(w.unit(busy).unwrap().pos.y > 70 * SCALE, "a unit with its own orders was not picked up");
        assert!(matches!(w.unit(t).unwrap().orders.front(), Some(UnitOrder::Ferry { .. })), "the route repeats");
    }

    #[test]
    fn isqrt_exact() {
        for v in [0i128, 1, 2, 3, 4, 15, 16, 17, 999_999, 1_000_000, (1i128 << 62) + 7] {
            let r = isqrt(v) as i128;
            assert!(r * r <= v && (r + 1) * (r + 1) > v, "v={v}");
        }
    }

    #[test]
    fn starts_with_full_storage_and_commanders() {
        let w = test_world(1);
        assert_eq!(w.units().count(), 2);
        assert_eq!(w.armies()[0].mass, 650 * SCALE);
        assert_eq!(w.armies()[0].energy, 4000 * SCALE);
        assert!(w.commander_of(0).is_some() && w.commander_of(1).is_some());
    }

    #[test]
    fn commander_builds_factory_and_factory_produces() {
        let mut w = test_world(2);
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Build { builder: acu, unit_type: "RF".into(), x: 70 * SCALE, y: 50 * SCALE, queue: false });
        w.run(400);
        let fac = w.units().find(|u| u.role == Role::Factory && u.army == 0).map(|u| u.id);
        let fac = fac.expect("factory built");
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 2 });
        w.run(300);
        let tanks = w.units().filter(|u| u.army == 0 && u.role == Role::Mobile).count();
        assert_eq!(tanks, 2);
        assert_eq!(w.armies()[0].units_built, 3);
    }

    #[test]
    fn extractor_snaps_to_mass_and_adds_income() {
        let mut w = test_world(3);
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Build { builder: acu, unit_type: "RM".into(), x: 41 * SCALE, y: 39 * SCALE, queue: false });
        w.run(200);
        let mex = w.units().find(|u| u.role == Role::Extractor).expect("mex");
        assert_eq!((mex.pos.x, mex.pos.y), (40 * SCALE, 40 * SCALE));
        assert_eq!(w.mass_claim(0), Some(mex.id));
        assert_eq!(w.armies()[0].income_mass, 300);
    }

    /// Phase 197: thresholds scale with the type's own rate; the bonus is +5 % per
    /// rank on adjacency-scaled output and gains are tracked per army.
    #[test]
    fn phase197_eco_rank_thresholds_and_bonus() {
        // T1-generator-like type: 2000 milli/tick = 20/s. Rank spans are the deltas
        // 240/300/360/420/480 s, so rank-ups land at 4/9/15/22/30 minutes.
        assert_eq!(eco_rank_threshold(2000, 0), Some(2000 * 10 * 240));
        assert_eq!(eco_rank_threshold(2000, 1), Some(2000 * 10 * 300));
        assert_eq!(eco_rank_threshold(2000, 4), Some(2000 * 10 * 480));
        assert_eq!(eco_rank_threshold(2000, 5), None);
        let mut w = test_world(197);
        w.set_options(GameOptions { eco_ranks: true, ..Default::default() });
        let pgen = w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
        w.run(2399);
        assert_eq!(w.unit(pgen).unwrap().eco_rank, 0, "no rank before 240 s of production");
        w.run(1);
        let u = w.unit(pgen).unwrap();
        assert_eq!((u.eco_rank, u.eco_progress), (1, 0), "rank 1 exactly at the threshold");
        // Income from the next tick: commander 2000 + generator 2000 * 1.05 (milli/tick).
        w.run(1);
        assert_eq!(w.armies()[0].income_energy, 2000 + 2100);
        let g0 = w.armies()[0].eco_rank_gain_energy;
        w.run(10);
        assert_eq!(w.armies()[0].eco_rank_gain_energy, g0 + 10 * 100, "bonus tracked per tick");
        assert_eq!(w.unit(pgen).unwrap().eco_rank, 1, "bonus output does not speed up rank 2");
        // Rank 5 lands at 30 minutes of production in total (1800 s = 18000 ticks);
        // the +25% rate applies from the next tick.
        w.run(18000 - 2411);
        assert_eq!(w.unit(pgen).unwrap().eco_rank, 5, "rank 5 at 30 minutes");
        w.run(1);
        assert_eq!(w.armies()[0].income_energy, 2000 + 2500, "rank 5 is +25%");
    }

    /// Phase 277: income multipliers scale production credit exactly (integer), mass and
    /// energy separately, and never change costs or the other resource.
    #[test]
    fn phase277_income_multiplier_scales_production_exactly() {
        let income = |m: u8, e: u8| {
            let mut w = test_world(277);
            w.set_options(GameOptions { mass_income_mult: m, energy_income_mult: e, ..Default::default() });
            w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
            w.spawn_unit(0, "RM", (40 * SCALE, 40 * SCALE)).unwrap();
            w.run(50);
            let a = &w.armies()[0];
            (a.income_mass, a.income_energy)
        };
        let (m1, e1) = income(1, 1);
        assert!(m1 > 0 && e1 > 0, "baseline must produce both ({m1}, {e1})");
        assert_eq!(income(2, 1), (2 * m1, e1), "mass x2 only");
        assert_eq!(income(1, 2), (m1, 2 * e1), "energy x2 only");
        assert_eq!(income(3, 4), (3 * m1, 4 * e1), "independent factors");
    }

    /// Phase 277: same non-default values give equal hashes; default stays unchanged and
    /// differs from the multiplied run.
    #[test]
    fn phase277_multiplier_is_deterministic_and_default_is_untouched() {
        let hash = |m: u8, e: u8| {
            let mut w = test_world(277);
            w.set_options(GameOptions { mass_income_mult: m, energy_income_mult: e, ..Default::default() });
            w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
            w.run(400);
            w.state_hash()
        };
        assert_eq!(hash(2, 2), hash(2, 2));
        assert_ne!(hash(2, 2), hash(1, 1));
        assert_eq!(hash(1, 1), {
            let mut w = test_world(277);
            w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
            w.run(400);
            w.state_hash()
        });
    }

    /// Phase 197: with the option off the original rules hold — no ranks, no bonus,
    /// no progress (and the state hash matches the rules-34 stream, see golden pins).
    #[test]
    fn phase197_eco_ranks_off_is_original_rules() {
        let mut w = test_world(197);
        let pgen = w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
        w.run(3000);
        let u = w.unit(pgen).unwrap();
        assert_eq!((u.eco_rank, u.eco_progress), (0, 0));
        assert_eq!(w.armies()[0].income_energy, 4000);
        assert_eq!(w.armies()[0].eco_rank_gain_energy, 0);
    }

    /// Phase 197: a paused (switched-off) building earns no progress while paused.
    #[test]
    fn phase197_paused_building_earns_nothing() {
        let mut w = test_world(197);
        w.set_options(GameOptions { eco_ranks: true, ..Default::default() });
        let pgen = w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
        w.issue(0, Command::SetBuildPaused { units: vec![pgen], paused: true });
        w.run(100);
        assert_eq!(w.unit(pgen).unwrap().eco_progress, 0);
        w.issue(0, Command::SetBuildPaused { units: vec![pgen], paused: false });
        w.run(100);
        assert_eq!(w.unit(pgen).unwrap().eco_progress, 100 * 2000);
    }

    /// Phase 197: an in-place upgrade restarts at rank 0; a gifted building keeps its
    /// rank. (Wreck rebuilds spawn fresh units, which start at 0 by construction.)
    #[test]
    fn phase197_upgrade_resets_and_gift_keeps_rank() {
        let mut w = test_world(197);
        w.set_options(GameOptions { eco_ranks: true, ..Default::default() });
        let fac = w.spawn_unit(0, "RF", (60 * SCALE, 60 * SCALE)).unwrap();
        let pgen = w.spawn_unit(0, "RP", (70 * SCALE, 60 * SCALE)).unwrap();
        for id in [fac, pgen] {
            let u = w.units.get_mut(&id).unwrap();
            u.eco_rank = 3;
            u.eco_progress = 12345;
        }
        // Factory RF -> RF2 is an in-place upgrade (synthetic catalog).
        w.complete_upgrade(fac, "RF2");
        let u = w.unit(fac).unwrap();
        assert_eq!((u.eco_rank, u.eco_progress), (0, 0), "new building, new rank");
        // Gifts go to allies: put both armies on one team, then hand the building over.
        w.armies[1].team = 0;
        w.give_units(0, &[pgen], 1);
        let u = w.unit(pgen).unwrap();
        assert_eq!((u.army, u.eco_rank, u.eco_progress), (1, 3, 12345), "gift keeps the rank");
    }

    #[test]
    fn rejects_foreign_and_invalid_commands() {
        let mut w = test_world(4);
        let enemy_acu = w.commander_of(1).unwrap().id;
        w.issue(0, Command::Move { units: vec![enemy_acu], x: 0, y: 0, queue: false });
        w.issue(0, Command::Build { builder: enemy_acu, unit_type: "RF".into(), x: 0, y: 0, queue: false });
        w.issue(
            0,
            Command::Build { builder: w.commander_of(0).unwrap().id, unit_type: "BF".into(), x: 0, y: 0, queue: false },
        );
        w.step();
        assert_eq!(w.commands_rejected(), 3);
        assert_eq!(w.commands_applied(), 0);
    }

    #[test]
    fn move_order_arrives_in_formation() {
        let mut w = test_world(5);
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Move { units: vec![acu], x: 80 * SCALE, y: 90 * SCALE, queue: false });
        w.run(400);
        let u = w.unit(acu).unwrap();
        assert_eq!((u.pos.x, u.pos.y), (80 * SCALE, 90 * SCALE));
        assert!(u.orders.is_empty());
        assert_eq!(Skirmish::formation_slot(0, 4, 0, 0), (-1500, -1500));
        assert_eq!(Skirmish::formation_slot(3, 4, 0, 0), (1500, 1500));
    }

    #[test]
    fn engineer_build_repair_assist_reclaim_and_overcharge() {
        let mut w = test_world(8);
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Build { builder: acu, unit_type: "RF".into(), x: 64 * SCALE, y: 50 * SCALE, queue: false });
        w.run(250);
        let fac = w.units().find(|u| u.role == Role::Factory && u.army == 0).unwrap().id;
        w.issue(0, Command::Produce { factory: fac, unit_type: "RENG".into(), count: 1 });
        w.run(200);
        let eng = w.units().find(|u| u.role == Role::Engineer && u.army == 0).expect("engineer produced").id;

        w.issue(
            0,
            Command::Build { builder: eng, unit_type: "RPD".into(), x: 76 * SCALE, y: 50 * SCALE, queue: false },
        );
        w.issue(
            0,
            Command::Build { builder: eng, unit_type: "RRAD".into(), x: 52 * SCALE, y: 62 * SCALE, queue: true },
        );
        w.run(500);
        assert!(w.units().any(|u| u.role == Role::PointDefense));
        assert!(w.units().any(|u| u.role == Role::Radar));

        let enemy_acu = w.commander_of(1).unwrap().id;
        w.units.get_mut(&enemy_acu).unwrap().pos = Vec2 { x: 120 * SCALE, y: 50 * SCALE };
        w.rebuild_spatial();
        assert_eq!(w.intel_visibility(0, w.unit(enemy_acu).unwrap()), IntelVisibility::RadarBlip);

        let tank = w.spawn_unit(1, "BT", (82 * SCALE, 50 * SCALE)).unwrap();
        w.run(120);
        assert!(w.unit(tank).is_none(), "PointDefense kills nearby enemy tank");
        assert!(w.wrecks().count() >= 1, "Dead tank leaves reclaimable wreck");

        let before_m = w.armies()[0].mass;
        w.issue(0, Command::Reclaim { units: vec![eng], x: 82 * SCALE, y: 50 * SCALE, queue: false });
        w.run(200);
        assert!(w.armies()[0].mass >= before_m || w.wrecks().count() == 0);
    }

    #[test]
    fn artillery_launches_ballistic_aoe_projectile() {
        let mut w = test_world(9);
        let arty = w.spawn_unit(0, "RA", (50 * SCALE, 50 * SCALE)).unwrap();
        let t1 = w.spawn_unit(1, "BT", (75 * SCALE, 50 * SCALE)).unwrap();
        let t2 = w.spawn_unit(1, "BT", (76 * SCALE, 50 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![arty], target: t1, queue: false });
        w.run(5);
        assert!(w.projectiles().count() >= 1, "artillery should spawn ballistic shell");
        w.run(30);
        assert!(w.unit(t1).unwrap().hp < w.unit(t1).unwrap().max_hp);
        assert!(w.unit(t2).unwrap().hp < w.unit(t2).unwrap().max_hp, "AoE splash should hit adjacent unit");
    }

    #[test]
    fn assassination_ends_game() {
        let mut w = test_world(6);
        let a = w.commander_of(0).unwrap().id;
        let b = w.commander_of(1).unwrap().id;
        w.issue(0, Command::Attack { units: vec![a], target: b, queue: false });
        w.run(20_000);
        let r = w.result().expect("game over");
        assert!(matches!(r, GameResult::Victory(_) | GameResult::Draw));
        assert!(w.shots_fired() > 0);
    }

    #[test]
    fn parallel_skirmish_matches_single_thread_hash() {
        let run_with = |threads: usize| {
            let mut w = test_world(77);
            if threads > 1 {
                w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
            }
            for i in 0..32i64 {
                let u0 = w
                    .spawn_unit(0, "RT", (20 * SCALE + (i % 8) * 3 * SCALE, 20 * SCALE + (i / 8) * 3 * SCALE))
                    .unwrap();
                let u1 = w
                    .spawn_unit(1, "BT", (220 * SCALE + (i % 8) * 3 * SCALE, 220 * SCALE + (i / 8) * 3 * SCALE))
                    .unwrap();
                w.issue(0, Command::AttackMove { units: vec![u0], x: 200 * SCALE, y: 200 * SCALE, queue: false });
                w.issue(1, Command::AttackMove { units: vec![u1], x: 50 * SCALE, y: 50 * SCALE, queue: false });
            }
            w.run(120);
            w.hash_hex()
        };
        assert_eq!(run_with(1), run_with(4));
    }

    #[test]
    fn all_aircraft_types_use_air_max_airspeed_not_physics_placeholder() {
        let parse = |id: &str, role: Role, src: &str| {
            let root = blueprint::parse_blueprint(src).unwrap();
            UnitType::from_blueprint(id, role, &root)
        };
        let interceptor = parse(
            "UEA0102",
            Role::Mobile,
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','ANTIAIR','HIGHALTAIR'}, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 15, MinAirspeed = 10, TurnSpeed = 1.5, CombatTurnSpeed = 1.5, BankFactor = 2, BreakOffDistance = 5, BreakOffTrigger = 15, Winged = true }, Weapon = { { Label = 'Rail', Damage = 50, MaxRadius = 25, RateOfFire = 1, Turreted = true, TurretYawRange = 55, FireTargetLayerCapsTable = { Air = 'Air' } } } }",
        );
        assert_eq!(interceptor.speed_per_tick, 1_500);
        assert!(interceptor.motion.winged && !interceptor.motion.bomber);
        assert_eq!(interceptor.motion.turn_rate_mrad, 150);
        assert_eq!(interceptor.motion.bank_factor_milli, 2_000);
        assert_eq!(interceptor.motion.min_speed_per_tick, 1_000);
        assert!(interceptor.weapons[0].forward_arc_mrad > 900 && interceptor.weapons[0].forward_arc_mrad < 1_000);

        let bomber = parse(
            "UEA0103",
            Role::Mobile,
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','BOMBER','HIGHALTAIR'}, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 10, MinAirspeed = 10, TurnSpeed = 0.7, BankFactor = 3, BreakOffDistance = 30, BreakOffTrigger = 20, Winged = true }, Weapon = { { Label = 'Bomb', Damage = 50, DamageRadius = 3, MaxRadius = 40, RateOfFire = 0.5, NeedToComputeBombDrop = true, WeaponCategory = 'Bomb', Turreted = false } } }",
        );
        assert_eq!(bomber.speed_per_tick, 1_000);
        assert!(bomber.motion.winged && bomber.motion.bomber);
        assert_eq!(bomber.motion.turn_rate_mrad, 70);
        assert_eq!(bomber.motion.break_off_dist, 30 * SCALE);

        let gunship = parse(
            "UEA0203",
            Role::Mobile,
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','GROUNDATTACK'}, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 10 }, Air = { MaxAirspeed = 12, MinAirspeed = 3, KMove = 0.8, KTurn = 0.8, BankFactor = 0.1 }, Weapon = { { Label = 'Turret01', Damage = 20, MaxRadius = 22, RateOfFire = 3 } } }",
        );
        assert_eq!(gunship.speed_per_tick, 1_200);
        assert!(!gunship.motion.winged && gunship.motion.circling_air);

        let scout = parse(
            "UEA0101",
            Role::Mobile,
            "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','SCOUT'}, Physics = { MaxSpeed = 10, MaxAcceleration = 10, MotionType = 'RULEUMT_Air', Elevation = 20 }, Air = { MaxAirspeed = 20, MinAirspeed = 17, TurnSpeed = 0.8, BankFactor = 2, Winged = true } }",
        );
        assert_eq!(scout.speed_per_tick, 2_000);
        assert_eq!(scout.motion.accel_per_tick, 100);

        let czar = parse(
            "UAA0310",
            Role::Experimental,
            "UnitBlueprint { Categories = {'AEON','MOBILE','AIR','EXPERIMENTAL'}, Physics = { MaxSpeed = 1, MaxAcceleration = 1, TurnRate = 20, MotionType = 'RULEUMT_Air', Elevation = 25 }, Air = { MaxAirspeed = 8, MinAirspeed = 0, HoverOverAttack = true, BankFactor = 0 } }",
        );
        assert_eq!(czar.speed_per_tick, 800);
        assert!(!czar.motion.winged && !czar.motion.circling_air);

        let tank = parse(
            "UEL0201",
            Role::Mobile,
            "UnitBlueprint { Categories = {'UEF','MOBILE','LAND'}, Physics = { MaxSpeed = 3.4, MaxAcceleration = 3.4, MaxBrake = 3.4, TurnRate = 90, MotionType = 'RULEUMT_Land' } }",
        );
        assert_eq!(tank.speed_per_tick, 340);
        assert_eq!(tank.motion.accel_per_tick, 34);
        assert_eq!(tank.motion.motion_kind, MotionKind::Land);

        let mobile_sonar = parse(
            "UAS0305",
            Role::Radar,
            "UnitBlueprint { Categories = {'AEON','MOBILE','SONAR','MOBILESONAR'}, Physics = { MaxSpeed = 4.5, MaxAcceleration = 4.5, TurnRate = 60, MotionType = 'RULEUMT_Water' } }",
        );
        assert_eq!(mobile_sonar.speed_per_tick, 450);
        assert_eq!(mobile_sonar.domain, NavDomain::Naval);
    }

    #[test]
    fn land_units_accelerate_from_rest_and_turn_at_blueprint_rate() {
        let mut w = wall_world();
        let slow_accel = UnitType::from_blueprint(
            "RSLOW",
            Role::Mobile,
            &blueprint::parse_blueprint(
                "UnitBlueprint { Categories = {'UEF','MOBILE','LAND'}, Defense = { MaxHealth = 200 }, Physics = { MaxSpeed = 4.0, MaxAcceleration = 2.0, MaxBrake = 2.0, TurnRate = 90, MotionType = 'RULEUMT_Land' } }",
            )
            .unwrap(),
        );
        w.catalog.types.insert("RSLOW".into(), slow_accel);
        let u = w.spawn_unit(0, "RSLOW", (40 * SCALE, 120 * SCALE)).unwrap();
        // Phase 151 (rules 28): a fresh unit turns from its spawn facing (+Z) at 90°/s before it
        // drives east: no snap to the order's direction.
        w.issue(0, Command::Move { units: vec![u], x: 200 * SCALE, y: 120 * SCALE, queue: false });
        w.step();
        let h1 = w.unit(u).unwrap().heading_mrad;
        assert_eq!(h1, 157, "turns at TurnRate on the first move");
        assert_eq!(w.unit(u).unwrap().cur_speed, 0, "pivots before driving off");
        // Re-spawn one already facing east for the acceleration ramp.
        w.units.get_mut(&u).unwrap().alive = false;
        let u = w.spawn_unit(0, "RSLOW", (40 * SCALE, 130 * SCALE)).unwrap();
        w.units.get_mut(&u).unwrap().heading_mrad = 1_571;
        w.units.get_mut(&u).unwrap().heading_init = true;
        w.issue(0, Command::Move { units: vec![u], x: 200 * SCALE, y: 130 * SCALE, queue: false });
        // Tick 1: speed starts ramping at 2.0 m/s² -> 20 milli/tick (well below 400 top speed).
        w.step();
        let s1 = w.unit(u).unwrap().cur_speed;
        assert_eq!(s1, 20, "ramps up from rest at MaxAcceleration");
        assert!(s1 < w.unit(u).unwrap().speed / 10);
        // After 10 ticks: half speed (200); after 25 ticks: full speed (400).
        w.run(9);
        assert_eq!(w.unit(u).unwrap().cur_speed, 200);
        w.run(15);
        assert_eq!(w.unit(u).unwrap().cur_speed, 400);

        // Reverse 180° west: takes multiple ticks to pivot at 90 deg/s (~157 mrad/tick) before accelerating.
        let x_before = w.unit(u).unwrap().pos.x;
        w.issue(0, Command::Move { units: vec![u], x: 20 * SCALE, y: 120 * SCALE, queue: false });
        w.run(5);
        let u_mid = w.unit(u).unwrap();
        assert!(u_mid.pos.x >= x_before, "pivots before reversing west (x={} vs {x_before})", u_mid.pos.x);
        assert!(u_mid.cur_speed < 400, "brakes while turning 180°");
        w.run(40);
        assert!(w.unit(u).unwrap().pos.x < x_before - 5 * SCALE, "finishes turning and drives west");
    }

    #[test]
    fn bombers_make_passes_and_bank_instead_of_hovering() {
        let mut w = wall_world();
        let bomber = UnitType::from_blueprint(
            "RBOMB",
            Role::Mobile,
            &blueprint::parse_blueprint(
                "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','BOMBER'}, Defense = { MaxHealth = 300 }, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 10, MinAirspeed = 10, TurnSpeed = 0.7, CombatTurnSpeed = 0.7, BankFactor = 3, BreakOffDistance = 30, BreakOffTrigger = 20, Winged = true }, Weapon = { { Label = 'Bomb', Damage = 80, DamageRadius = 3, MaxRadius = 35, RateOfFire = 0.5, NeedToComputeBombDrop = true, WeaponCategory = 'Bomb', Turreted = false } } }",
            )
            .unwrap(),
        );
        w.catalog.types.insert("RBOMB".into(), bomber);
        let target = w.spawn_unit(1, "RF", (140 * SCALE, 128 * SCALE)).unwrap();
        let b = w.spawn_unit(0, "RBOMB", (60 * SCALE, 128 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![b], target, queue: false });

        let mut saw_breakoff = false;
        let mut max_bank = 0i64;
        let mut hover_ticks = 0u32;
        let mut streak = 0u32;
        let mut min_air_speed = i64::MAX;
        for t in 0..260 {
            w.step();
            let u = w.unit(b).unwrap();
            if t >= 12 {
                min_air_speed = min_air_speed.min(u.cur_speed);
            }
            if u.air_breakoff_ticks > 0 {
                saw_breakoff = true;
            }
            max_bank = max_bank.max(u.bank_mrad.abs());
            if dist_sq((u.pos.x, u.pos.y), (140 * SCALE, 128 * SCALE)) < (3 * SCALE as i128).pow(2) {
                streak += 1;
                hover_ticks = hover_ticks.max(streak);
            } else {
                streak = 0;
            }
        }
        assert!(saw_breakoff, "bomber extended past target in a break-off pass");
        assert!(max_bank > 250, "bomber banked into its turn (max_bank={max_bank} mrad)");
        assert!(min_air_speed >= 900, "bomber kept flying instead of hovering (min={min_air_speed})");
        assert!(
            hover_ticks <= 6,
            "bomber flew over rather than hovering (longest stay over target {hover_ticks} ticks)"
        );
        assert!(w.shots_fired() >= 2, "bomber completed multiple bombing runs (shots={})", w.shots_fired());
        assert!(w.unit(target).unwrap().hp < w.unit(target).unwrap().max_hp, "target damaged");
    }

    #[test]
    fn bomb_fall_ticks_follow_fa_gravity() {
        // sqrt(2h / 4.9): 18 m 2.71 s, 20 m 2.86 s, 25 m 3.19 s.
        assert_eq!(bomb_fall_ticks(18 * SCALE), 27);
        assert_eq!(bomb_fall_ticks(20 * SCALE), 29);
        assert_eq!(bomb_fall_ticks(25 * SCALE), 32);
        assert_eq!(bomb_fall_ticks(0), 1, "at least one tick");
        let burst = Burst { racks: 1, events: 5, event_shots: 1, event_delay: 2, rack_interval: 0 };
        // 1 m/tick: fall 27 ticks + half the 8-tick string, plus the 3 m tolerance.
        assert_eq!(bomb_reach(SCALE, 18 * SCALE, &burst, 3 * SCALE), 34 * SCALE);
    }

    /// Phase 259 (rules 44): a bomber releases a string ahead of a still target; every bomb
    /// falls from the bomber's altitude for FA's fall time, inherits its velocity, and the
    /// string lands along the flight line, centred on the target.
    #[test]
    fn bombs_fall_ahead_of_the_bomber_as_a_string_centred_on_the_target() {
        let mut w = wall_world();
        let bomber = UnitType::from_blueprint(
            "RBOMB5",
            Role::Mobile,
            &blueprint::parse_blueprint(
                "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','BOMBER'}, Defense = { MaxHealth = 300 }, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 10, MinAirspeed = 10, TurnSpeed = 0.7, CombatTurnSpeed = 0.7, BankFactor = 3, BreakOffDistance = 30, BreakOffTrigger = 20, Winged = true }, Weapon = { { Label = 'Bomb', Damage = 60, DamageRadius = 2.5, MaxRadius = 40, RateOfFire = 0.25, MuzzleVelocity = 0, MuzzleSalvoSize = 5, MuzzleSalvoDelay = 0.2, BombDropThreshold = 3, NeedToComputeBombDrop = true, WeaponCategory = 'Bomb', Turreted = false } } }",
            )
            .unwrap(),
        );
        let wt = &bomber.weapons[0];
        assert!(!wt.beam, "a bomb is not a beam weapon");
        assert_eq!(wt.fire.bomb, Some(BombSpec { threshold: 3 * SCALE }));
        w.catalog.types.insert("RBOMB5".into(), bomber);
        let target_pos = (160 * SCALE, 128 * SCALE);
        let target = w.spawn_unit(1, "RF", target_pos).unwrap();
        let b = w.spawn_unit(0, "RBOMB5", (40 * SCALE, 128 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![b], target, queue: false });

        // id -> (spawn tick, start, landing, fall ticks, drop height)
        #[allow(clippy::type_complexity)]
        let mut bombs: std::collections::BTreeMap<u32, (u32, (i64, i64), (i64, i64), u32, i64)> = Default::default();
        for t in 0..200u32 {
            w.step();
            for p in w.projectiles() {
                if p.drop_alt > 0 {
                    bombs.entry(p.id).or_insert((
                        t,
                        (p.start.x, p.start.y),
                        (p.target.x, p.target.y),
                        p.total_ticks,
                        p.drop_alt,
                    ));
                }
            }
        }
        let first: Vec<_> = bombs.values().take(5).copied().collect();
        assert_eq!(first.len(), 5, "a whole string of five bombs left ({} bombs)", bombs.len());
        for (k, &(tick, start, land, fall, h)) in first.iter().enumerate() {
            assert_eq!(fall, 27, "bomb {k} falls 18 m in 27 ticks");
            assert!((17 * SCALE..=19 * SCALE).contains(&h), "bomb {k} dropped from the bomber's altitude ({h})");
            let throw = isqrt(dist_sq(start, land));
            assert!((25 * SCALE..=29 * SCALE).contains(&throw), "bomb {k} carried forward 27 m ({throw})");
            if k > 0 {
                let (pt, ps, pl, _, _) = first[k - 1];
                assert_eq!(tick - pt, 2, "bombs 0.2 s apart");
                let gap = isqrt(dist_sq(pl, land));
                assert!((1_700..=2_300).contains(&gap), "landings 2 m apart along the track ({gap})");
                // Along the flight line: the landing step is parallel to the release step.
                let (ax, ay) = (start.0 - ps.0, start.1 - ps.1);
                let (bx, by) = (land.0 - pl.0, land.1 - pl.1);
                assert!((ax * by - ay * bx).abs() <= 400_000, "string along the flight line");
            }
        }
        let mid = first[2].2;
        let miss = isqrt(dist_sq(mid, target_pos));
        let tr = w.unit(target).unwrap().radius;
        assert!(miss <= 3 * SCALE + tr, "middle bomb lands on the target ({miss} milli off)");
        assert!(w.unit(target).unwrap().hp < w.unit(target).unwrap().max_hp, "target damaged");
    }

    #[test]
    fn fighters_dogfight_in_curves_and_gunships_circle_targets() {
        let mut w = wall_world();
        let fighter = UnitType::from_blueprint(
            "RFGT",
            Role::Mobile,
            &blueprint::parse_blueprint(
                "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','ANTIAIR'}, Defense = { MaxHealth = 500 }, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 15, MinAirspeed = 10, TurnSpeed = 1.5, CombatTurnSpeed = 1.5, BankFactor = 2, BreakOffDistance = 5, BreakOffTrigger = 15, Winged = true }, Weapon = { { Label = 'Rail', Damage = 25, MaxRadius = 25, RateOfFire = 1, Turreted = true, TurretYawRange = 55, FireTargetLayerCapsTable = { Air = 'Air' } } } }",
            )
            .unwrap(),
        );
        let gunship = UnitType::from_blueprint(
            "RGUNSHIP",
            Role::Mobile,
            &blueprint::parse_blueprint(
                "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','GROUNDATTACK'}, Defense = { MaxHealth = 600 }, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 10 }, Air = { MaxAirspeed = 12, MinAirspeed = 3, KMove = 0.8, KTurn = 0.8, BankFactor = 0.1 }, Weapon = { { Label = 'Turret01', Damage = 15, MaxRadius = 22, RateOfFire = 2 } } }",
            )
            .unwrap(),
        );
        w.catalog.types.insert("RFGT".into(), fighter);
        w.catalog.types.insert("RGUNSHIP".into(), gunship);

        // Two interceptors head-to-head dogfight.
        let f0 = w.spawn_unit(0, "RFGT", (70 * SCALE, 128 * SCALE)).unwrap();
        let f1 = w.spawn_unit(1, "RFGT", (180 * SCALE, 128 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![f0], target: f1, queue: false });
        w.issue(1, Command::Attack { units: vec![f1], target: f0, queue: false });
        let mut max_bank = 0i64;
        let mut slowed_in_turn = false;
        let mut saw_dogfight_turn = false;
        for t in 0..160 {
            w.step();
            if let Some(u) = w.unit(f0) {
                max_bank = max_bank.max(u.bank_mrad.abs());
                if t > 15 && u.cur_speed < u.speed {
                    slowed_in_turn = true;
                }
                if t > 20 && u.heading_mrad.abs() > 2_000 {
                    saw_dogfight_turn = true;
                }
            }
        }
        assert!(w.shots_fired() >= 2, "dogfighting fighters fired shots");
        assert!(max_bank > 300, "fighters banked hard in dogfight (max_bank={max_bank})");
        assert!(slowed_in_turn, "fighters slowed toward MinAirspeed during tight turns");
        assert!(saw_dogfight_turn, "fighters turned back around after passing");

        // Gunship strafe-circles a surface target instead of sitting on top of it.
        let mut gw = wall_world();
        gw.catalog.types.insert("RGUNSHIP".into(), w.catalog.get("RGUNSHIP").unwrap().clone());
        let tgt = gw.spawn_unit(1, "RF", (128 * SCALE, 128 * SCALE)).unwrap();
        let gs = gw.spawn_unit(0, "RGUNSHIP", (80 * SCALE, 128 * SCALE)).unwrap();
        gw.issue(0, Command::Attack { units: vec![gs], target: tgt, queue: false });
        let mut quadrants = 0u8;
        let mut on_top_ticks = 0u32;
        for _ in 0..180 {
            gw.step();
            let u = gw.unit(gs).unwrap();
            let (dx, dy) = (u.pos.x - 128 * SCALE, u.pos.y - 128 * SCALE);
            if dx * dx + dy * dy < (2 * SCALE) * (2 * SCALE) {
                on_top_ticks += 1;
            }
            if dx >= 0 && dy >= 0 {
                quadrants |= 1;
            }
            if dx < 0 && dy >= 0 {
                quadrants |= 2;
            }
            if dx < 0 && dy < 0 {
                quadrants |= 4;
            }
            if dx >= 0 && dy < 0 {
                quadrants |= 8;
            }
        }
        assert!(quadrants.count_ones() >= 3, "gunship orbited around target (quadrants={quadrants:#b})");
        assert_eq!(on_top_ticks, 0, "gunship never parked dead on top of target");
        assert!(gw.unit(tgt).is_none_or(|t| t.hp < t.max_hp), "gunship damaged target while circling");
    }

    #[test]
    fn interceptor_crosses_map_in_fa_time() {
        // Synthetic 1024x1024 map (always runs, even with FA_PATH=/nonexistent).
        let mut cat = test_catalog();
        let int = UnitType::from_blueprint(
            "UEA0102",
            Role::Mobile,
            &blueprint::parse_blueprint(
                "UnitBlueprint { Categories = {'UEF','MOBILE','AIR','ANTIAIR','HIGHALTAIR'}, Defense = { MaxHealth = 135 }, Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, Air = { MaxAirspeed = 15, MinAirspeed = 10, TurnSpeed = 1.5, BankFactor = 2, Winged = true } }",
            )
            .unwrap(),
        );
        cat.types.insert("UEA0102".into(), int);
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(256, 256, 4 * SCALE),
            (1024 * SCALE, 1024 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (64 * SCALE, 64 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (960 * SCALE, 960 * SCALE), team: 1 },
            ],
            1,
        )
        .unwrap();
        let f = w.spawn_unit(0, "UEA0102", (16 * SCALE, 512 * SCALE)).unwrap();
        let goal = (1008 * SCALE, 512 * SCALE);
        w.issue(0, Command::Move { units: vec![f], x: goal.0, y: goal.1, queue: false });
        let mut arrived = None;
        for t in 1..=2000u64 {
            w.step();
            if w.unit(f).unwrap().orders.is_empty() {
                arrived = Some(t);
                break;
            }
        }
        let ticks = arrived.expect("synthetic interceptor crossed 1024x1024 map");
        // Expected FA time: 992 m / 15 m/s = 66.13 s = 661 ticks (±10% -> 595..=727).
        assert!((595..=727).contains(&ticks), "synthetic crossing took {ticks} ticks (expected 661 ± 10%)");

        // If real FA game data is installed, also verify real SCMP_001 + UEA0102 + full speed audit.
        let game_dir = crate::scd::default_game_dir();
        if crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file()
            && let (Ok(roots), Ok(real_cat), Ok(map)) =
                (Catalog::read_blueprints(&game_dir), Catalog::load(&game_dir), MapContext::load(&game_dir, "SCMP_001"))
        {
            let audit = crate::roster::audit_speeds(&roots, &real_cat);
            let bad: Vec<_> = audit.iter().filter(|r| r.mismatch).map(|r| r.id.as_str()).collect();
            assert!(bad.is_empty(), "real FA speed audit mismatches: {bad:?}");
            assert!(audit.len() >= 350, "audited full FA catalog ({})", audit.len());

            let max_airspeed = real_cat.get("UEA0102").unwrap().speed_per_tick * TICK_HZ as i64 / SCALE;
            assert_eq!(max_airspeed, 15, "UEA0102 uses Air.MaxAirspeed = 15");
            let mut rw = Skirmish::on_map(real_cat, &map, &[(0, 0), (1, 1)], 1)
                .unwrap()
                .with_options(GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() });
            let y_mid = map.size.1 / 2;
            let start_x = 16 * SCALE;
            let end_x = map.size.0 - 16 * SCALE;
            let rf = rw.spawn_unit(0, "UEA0102", (start_x, y_mid)).unwrap();
            rw.issue(0, Command::Move { units: vec![rf], x: end_x, y: y_mid, queue: false });
            let mut real_ticks = None;
            for t in 1..=2000u64 {
                rw.step();
                if rw.unit(rf).unwrap().orders.is_empty() {
                    real_ticks = Some(t);
                    break;
                }
            }
            let rt = real_ticks.expect("UEA0102 crossed SCMP_001");
            let dist_m = (end_x - start_x) as f64 / SCALE as f64;
            let fa_ticks = (dist_m / 15.0) * TICK_HZ as f64;
            let lo = (fa_ticks * 0.90).floor() as u64;
            let hi = (fa_ticks * 1.10).ceil() as u64;
            assert!(
                (lo..=hi).contains(&rt),
                "UEA0102 crossed SCMP_001 ({dist_m} m) in {rt} ticks, expected {fa_ticks:.1} ± 10% ({lo}..={hi})"
            );
        }
    }

    /// Regression: the Seraphim ACU's `Missile` (Laanse TML: 6000 damage, MaxRadius 256,
    /// `ManualFire`, switched on only by the `Missile` enhancement) used to be an
    /// always-on auto weapon, so Seraphim ACUs sniped enemy ACUs from ~207 units at 0:13.
    /// Same class: `EnabledByEnhancement` weapons (Cybran ACU `Torpedo`, SCU `NMissile`).
    #[test]
    fn manual_fire_and_enhancement_weapons_are_not_auto_weapons() {
        let src = "UnitBlueprint { Categories = {'SERAPHIM','COMMAND','MOBILE','LAND'}, \
            Defense = { MaxHealth = 11000 }, Physics = { MaxSpeed = 1.7, MotionType = 'RULEUMT_Amphibious' }, \
            Enhancements = { Slots = { Back = {}, LCH = {}, RCH = {} }, \
              Missile = { BuildCostEnergy = 30000, BuildCostMass = 1200, BuildTime = 600, Slot = 'Back' } }, \
            Weapon = { \
              { Label = 'ChronotronCannon', Damage = 100, MaxRadius = 22, RateOfFire = 1, MuzzleVelocity = 40, \
                WeaponCategory = 'Direct Fire', FireTargetLayerCapsTable = { Land = 'Land|Water|Seabed' } }, \
              { Label = 'OverCharge', Damage = 12000, DamageRadius = 2.5, MaxRadius = 22, RateOfFire = 0.3, \
                ManualFire = true, WeaponCategory = 'Direct Fire' }, \
              { Label = 'DeathWeapon', Damage = 0, DamageRadius = 0, FireOnDeath = true, MaxRadius = 1, \
                NukeInnerRingDamage = 45000, NukeInnerRingRadius = 30, NukeOuterRingDamage = 5000, \
                NukeOuterRingRadius = 40, RateOfFire = 1, WeaponCategory = 'Death' }, \
              { Label = 'Missile', Damage = 6000, DamageRadius = 3, MaxRadius = 256, MinRadius = 5, \
                ManualFire = true, MaxProjectileStorage = 1, MuzzleVelocity = 5, RateOfFire = 1, \
                RangeCategory = 'UWRC_IndirectFire', WeaponCategory = 'Missile', \
                FireTargetLayerCapsTable = { Land = 'Land|Water|Seabed' } }, \
              { Label = 'Torpedo', Damage = 250, MaxRadius = 60, RateOfFire = 0.25, \
                EnabledByEnhancement = 'NaniteTorpedoTube', WeaponCategory = 'Anti Navy', \
                FireTargetLayerCapsTable = { Land = 'Seabed|Sub|Water' } } } }";
        let root = blueprint::parse_blueprint(src).unwrap();
        let acu = UnitType::from_blueprint("XSL0001", Role::Commander, &root);
        let labels: Vec<&str> = acu.weapons.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["ChronotronCannon"], "only the main gun auto-fires");
        assert_eq!(acu.weapons[0].range, 22 * SCALE);
        assert_eq!(acu.weapons[0].damage, 100 * SCALE);
        assert_eq!(acu.missile_range, 0, "a commander is no missile silo");
        assert_eq!((acu.ext.death_damage, acu.ext.death_radius), (45_000 * SCALE, 30 * SCALE));
        assert!(acu.ext.enhancement("Missile").is_some(), "the enhancement itself is still listed");

        // A missile silo's `ManualFire` launcher still feeds the silo missile stats.
        let silo_src = "UnitBlueprint { Categories = {'SERAPHIM','STRUCTURE','SILO','TECH2'}, \
            Weapon = { { Label = 'CruiseMissile', Damage = 6000, DamageRadius = 3, MaxRadius = 256, \
              ManualFire = true, RateOfFire = 1, WeaponCategory = 'Missile' } } }";
        let silo =
            UnitType::from_blueprint("XSB2108", Role::MissileSilo, &blueprint::parse_blueprint(silo_src).unwrap());
        assert!(silo.weapons.is_empty());
        assert_eq!((silo.missile_damage, silo.missile_range), (6_000 * SCALE, 256 * SCALE));
    }

    /// Phase 144: every FA ACU's `DeathWeapon` ("Death Nuke") in the install reads
    /// `NukeInnerRingDamage = 45000`, `NukeInnerRingRadius = 30` (outer ring 5000 / 40);
    /// the loader must surface the inner ring as the death weapon. Skips without FA data.
    #[test]
    fn fa_acu_death_weapons_match_blueprints() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load(&game_dir) else {
            return crate::test_support::skip::skip_no_fa();
        };
        for id in ["UEL0001", "UAL0001", "URL0001", "XSL0001"] {
            let t = cat.get(id).unwrap_or_else(|| panic!("{id} in catalog"));
            println!(
                "Phase144 ACU {id}: loaded death_damage={} death_radius={} (blueprint inner 45000/30, outer 5000/40)",
                t.ext.death_damage / SCALE,
                t.ext.death_radius / SCALE
            );
            assert_eq!(
                (t.ext.death_damage, t.ext.death_radius),
                (45_000 * SCALE, 30 * SCALE),
                "{id} death weapon = FA Death Nuke inner ring"
            );
            // Phase 152: the outer ring, `DamageType = 'Deathnuke'` and `ArmorType = 'Commander'`.
            assert_eq!(t.ext.death_outer, (5_000 * SCALE, 40 * SCALE), "{id} outer ring");
            assert_eq!(t.ext.death_kind, DamageKind::Deathnuke, "{id} damage type");
            assert_eq!(t.ext.armor, ArmorClass::Commander, "{id} armour");
            assert_eq!(t.ext.overcharge, Some(OverchargeSpec::FA_ACU), "{id} OverCharge weapon");
        }
        // Phase 152: strategic launchers carry the 500 / 40 outer ring (`NukeMissiles`).
        for id in ["UEB2305", "URB2305", "UAB2305", "XSB2305"] {
            let t = cat.get(id).unwrap_or_else(|| panic!("{id} in catalog"));
            assert_eq!(t.ext.missile_outer, (500 * SCALE, 40 * SCALE), "{id} missile outer ring");
            assert_eq!(t.ext.armor, ArmorClass::Structure, "{id} armour");
        }
    }

    /// Phase 144: a dead commander stamps the nuke scorch + crater (it leaves no wreck).
    #[test]
    fn commander_death_leaves_a_nuke_scorch_decal() {
        let mut w = test_world(5);
        let mut decals = crate::decals::DecalTracker::default();
        decals.observe(&w);
        let acu = w.commander_of(0).expect("army 0 commander").id;
        w.units.get_mut(&acu).unwrap().hp = 0;
        w.step();
        decals.observe(&w);
        if crate::nuke_fx::enabled() {
            // Phase 207: FA's death weapon runs the faction's nuke controller; its permanent
            // decals land after the controller's delay (0.5–0.8 s; Seraphim 5 s).
            for _ in 0..60 {
                w.step();
                decals.observe(&w);
            }
            let nuke = &decals.marks[crate::decals::NUKE_BASE..];
            // The smallest FA nuke mark is Cybran's 28 m `nuke_scorch_001`.
            assert!(nuke.iter().any(|q| q.iter().any(|m| m.radius >= 14.0)), "nuke mark after ACU death: {nuke:?}");
            assert!(
                crate::decals::LIFE_TICKS[crate::decals::NUKE_BASE..crate::decals::DEATH_SCORCH_BASE]
                    .iter()
                    .all(|&l| l == 0),
                "permanent"
            );
            return;
        }
        assert!(
            decals.marks[crate::decals::SCORCH].iter().any(|m| m.radius >= 25.0),
            "large scorch after ACU death: {:?}",
            decals.marks[crate::decals::SCORCH]
        );
        assert!(!decals.marks[crate::decals::CRATER].is_empty(), "crater after ACU death");
    }

    /// Regression (needs FA game data, skipped otherwise): on the SCMP_013 duel map no
    /// commander dies in the first two minutes, for every faction pairing with Seraphim and
    /// with the scripted AI playing, and every real ACU's auto weapons reach <= 22.
    #[test]
    fn fa_seraphim_acu_cannot_snipe_on_scmp_013() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let (Ok(cat), Ok(map)) = (Catalog::load(&game_dir), MapContext::load(&game_dir, "SCMP_013")) else {
            return crate::test_support::skip::skip_no_fa();
        };
        for id in ["UEL0001", "UAL0001", "URL0001", "XSL0001"] {
            let t = cat.get(id).unwrap();
            let max = t.weapons.iter().map(|w| w.range).max().unwrap_or(0);
            assert_eq!(max, 22 * SCALE, "{id} auto-weapon range");
        }
        let sera = cat.faction_index("seraphim").unwrap();
        for other in 0..cat.factions.len() {
            let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, sera), (1, other)], 7).unwrap();
            let mut ais: Vec<crate::skirmish_ai::ScriptedAi> =
                (0..2).map(|a| crate::skirmish_ai::ScriptedAi::new(a as ArmyId)).collect();
            for _ in 0..120 * TICK_HZ {
                for ai in &mut ais {
                    for cmd in ai.decide(&w) {
                        w.issue(ai.army, cmd);
                    }
                }
                w.step();
            }
            assert!(w.result().is_none(), "seraphim vs faction {other}: {:?}", w.result());
            for a in 0..2 {
                assert!(w.commander_of(a).is_some(), "seraphim vs faction {other}: army {a} lost its ACU");
            }
        }
    }

    /// Phase 70: lend units to an ally (co-op "give units").
    #[test]
    fn give_units_transfers_to_allies_only_with_cargo_and_drops_orders() {
        let setups = [
            ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 0, start: (70 * SCALE, 50 * SCALE), team: 0 },
            ArmySetup { name: "C".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
        ];
        let mut w = Skirmish::new(
            test_catalog(),
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &setups,
            3,
        )
        .unwrap();
        let t1 = w.spawn_unit(0, "RT", (60 * SCALE, 60 * SCALE)).unwrap();
        let t2 = w.spawn_unit(0, "RT", (62 * SCALE, 60 * SCALE)).unwrap();
        let fac = w.spawn_unit(0, "RF", (40 * SCALE, 70 * SCALE)).unwrap();
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Move { units: vec![t1, t2], x: 120 * SCALE, y: 60 * SCALE, queue: false });
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 3 });
        w.step();
        assert!(!w.unit(t1).unwrap().orders.is_empty());
        // To the enemy, to itself or the commander: refused.
        for (to, units) in [(2, vec![t1]), (0, vec![t1]), (1, vec![acu])] {
            w.issue(0, Command::GiveUnits { units, to });
        }
        // Someone else's units cannot be given away.
        w.issue(1, Command::GiveUnits { units: vec![t2], to: 1 });
        w.step();
        assert!(w.units().filter(|u| [t1, t2, acu].contains(&u.id)).all(|u| u.army == 0));
        let before = w.commands_rejected;
        w.issue(0, Command::GiveUnits { units: vec![t1, fac, t1], to: 1 });
        w.step();
        assert_eq!(w.commands_rejected, before);
        let (u1, f) = (w.unit(t1).unwrap(), w.unit(fac).unwrap());
        assert_eq!((u1.army, f.army), (1, 1));
        assert!(u1.orders.is_empty() && f.production.is_empty(), "orders and queues are dropped");
        assert_eq!(w.unit(t2).unwrap().army, 0);
        // The receiver commands the lent unit; the giver no longer can.
        w.issue(0, Command::Move { units: vec![t1], x: 10 * SCALE, y: 10 * SCALE, queue: false });
        w.issue(1, Command::Move { units: vec![t1], x: 90 * SCALE, y: 90 * SCALE, queue: false });
        w.step();
        assert!(matches!(w.unit(t1).unwrap().orders.front(), Some(UnitOrder::Move { x, .. }) if *x == 90 * SCALE));
        // Cargo goes with its carrier; the receiver's unit cap is respected.
        let tr = w.spawn_unit(0, "RT", (64 * SCALE, 64 * SCALE)).unwrap();
        let rider = w.spawn_unit(0, "RT", (64 * SCALE, 64 * SCALE)).unwrap();
        w.units.get_mut(&tr).unwrap().cargo.push(rider);
        w.units.get_mut(&rider).unwrap().carried_by = Some(tr);
        w.issue(0, Command::GiveUnits { units: vec![rider], to: 1 });
        w.step();
        assert_eq!(w.unit(rider).unwrap().army, 0, "carried units go only with their carrier");
        w.issue(0, Command::GiveUnits { units: vec![tr], to: 1 });
        w.step();
        assert_eq!((w.unit(tr).unwrap().army, w.unit(rider).unwrap().army), (1, 1));
        w.set_options(GameOptions { unit_cap: w.army_unit_count(1), ..w.options() });
        w.issue(0, Command::GiveUnits { units: vec![t2], to: 1 });
        w.step();
        assert_eq!(w.unit(t2).unwrap().army, 0, "receiver at its unit cap");
    }
}

#[cfg(test)]
#[path = "build_rule_tests.rs"]
mod build_rule_tests;
