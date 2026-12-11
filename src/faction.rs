//! Phase 122 faction framework: a faction is data.
//!
//! A [`FactionDef`] is read from a `FactionBlueprint { .. }` file (the engine's blueprint
//! syntax) and carries everything that used to be hard-coded per faction:
//!
//! * identity: stable string `Key`, display `Name`, blueprint `Category` (the category
//!   that selects the faction's units in every `BuildableCategory` expression), the
//!   wire id (index into the catalog's faction list; UEF 0, Cybran 1, Aeon 2, Seraphim 3
//!   for ever) and a content hash;
//! * roster: the named slots the AI / scripted openings use (`Commander`, `Factory`, ...,
//!   `LandUnits`, ...). Build trees per factory / engineer tier are *derived* (Phase 24)
//!   from the blueprints' `BuildableCategory` restricted to the faction's `Category`;
//! * the ACU and its enhancement set (a reskinned ACU may whitelist enhancements);
//! * faction mechanic hooks ([`Mechanics`]: economy, construction, movement rules), each a
//!   data-selected variant whose default `Standard` is the FA behaviour;
//! * presentation: HUD theme colours, announcer / unit voice set, weapon-effect style;
//! * AI build-order tables (the Phase 19 openings).
//!
//! The four FA factions are built-in definitions in `data/factions/*.bp` (compiled in).
//! A mod declares more factions with `factions/*.bp` files (or `FactionBlueprint` files
//! anywhere under `units/`), so they are covered by the mod's content hash, streamed with
//! the mod and checked by the handshake / replay mod identities. A mod faction can be built
//! from re-skinned FA units purely as data (`Reskin` rules and `Units` picks clone FA
//! blueprints under new ids and the faction's category), and from the mod's own unit
//! blueprints, which use Phase 89 abilities (buffs, auras, teleport, enhancement weapons)
//! as their building blocks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use crate::ai_build::{FactoryStep, Step};
use crate::blueprint::{self, Entry, Value};
use crate::mods::Mod;
use crate::skirmish::Role;

/// Number of FA factions; their wire ids `0..4` are fixed.
pub const FA_FACTION_COUNT: usize = 4;

/// Built-in definitions, in wire-id order.
const BUILTIN_FILES: [(&str, &str); FA_FACTION_COUNT] = [
    ("data/factions/uef.bp", include_str!("../data/factions/uef.bp")),
    ("data/factions/cybran.bp", include_str!("../data/factions/cybran.bp")),
    ("data/factions/aeon.bp", include_str!("../data/factions/aeon.bp")),
    ("data/factions/seraphim.bp", include_str!("../data/factions/seraphim.bp")),
];

/// Where a faction definition comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactionSource {
    BuiltIn,
    Mod { name: String, uid: String },
}

/// Economy rule hook. Applied by the catalog to the faction's own unit types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EconomyRule {
    /// FA economy.
    #[default]
    Standard,
    /// Resource production of the faction's units scaled (percent).
    Scaled { mass_pct: u32, energy_pct: u32 },
}

/// Construction rule hook (where / how fast the faction builds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConstructionRule {
    /// FA construction: any legal site, blueprint build rates.
    #[default]
    Standard,
    /// Build rate of the faction's builders scaled (percent); sites as FA.
    Scaled { build_rate_pct: u32 },
    /// Phase 124 (Verdant Bloom): structures need root reach. Root sources (blueprint
    /// `FactionLayers.RootReach`) grow their reach at `growth_milli_per_sec`; a structure
    /// outside every reach is severed after `severed_delay_ticks` (no biomass regeneration,
    /// builds / produces at `severed_build_pct`). See `skirmish::layers`.
    RootNetwork { growth_milli_per_sec: i64, severed_delay_ticks: u32, severed_build_pct: u32 },
}

/// Phase 124 AI table: counter-battery production (see [`FactionDef::counter_battery`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterBattery {
    pub min_dps: i32,
    pub full_dps: i32,
    pub weight: u32,
    pub units: Vec<String>,
    /// Phase 126 (`RampFromMin = true`): the weight ramps from `MinDps` (≈ 0) to `FullDps`
    /// instead of from 0 DPS, so weak artillery barely triggers it (default false: Phase 124).
    pub ramp_from_min: bool,
    /// Phase 127 (`Curve = { { Dps, Weight }, .. }`, ascending DPS): the weight as a piecewise
    /// linear function of the strongest enemy artillery seen (0 below the first point, the last
    /// point's weight above it). Replaces `MinDps` / `FullDps` / `Weight` when present, so
    /// artillery of different strength can get weights that are not proportional to its DPS.
    pub curve: Vec<(i32, u32)>,
}

impl CounterBattery {
    /// Production weight of the counter-battery units against artillery of `dps` per unit.
    pub fn weight_for(&self, dps: i32) -> u32 {
        if !self.curve.is_empty() {
            let Some(&(d0, _)) = self.curve.first() else { return 0 };
            if dps < d0 {
                return 0;
            }
            for pair in self.curve.windows(2) {
                let ((da, wa), (db, wb)) = (pair[0], pair[1]);
                if dps <= db {
                    let span = i64::from((db - da).max(1));
                    let t = i64::from((dps - da).max(0));
                    return (i64::from(wa) + (i64::from(wb) - i64::from(wa)) * t / span).max(0) as u32;
                }
            }
            return self.curve.last().map(|c| c.1).unwrap_or(0);
        }
        if dps <= 0 || dps < self.min_dps {
            return 0;
        }
        let d = i64::from(dps.min(self.full_dps));
        if self.ramp_from_min {
            // Phase 126: from `MinDps` (just above 0) to `FullDps` (full weight).
            let (lo, hi) = (i64::from(self.min_dps), i64::from(self.full_dps.max(self.min_dps)));
            (i64::from(self.weight) * (d - lo + 1).max(0) / (hi - lo + 1)) as u32
        } else {
            (i64::from(self.weight) * d / i64::from(self.full_dps.max(1))) as u32
        }
    }
}

/// Phase 155 AI table: reactive composition (see [`FactionDef::react_ai`]). The default
/// curve ([`ReactAi::DEFAULT`]) is what every faction without the table plays, so tuning a
/// faction's reaction is data, not a code branch on its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReactAi {
    /// Enemy mobile-artillery DPS per unit that starts the counter-battery reaction.
    pub arty_min_dps: i32,
    /// Enemy mobile-artillery DPS per unit at which the reaction is at full weight.
    pub arty_full_dps: i32,
    /// Land-factory production weight of own artillery at `arty_full_dps` (ramped from
    /// `arty_min_dps`, like `Ai.CounterBattery` with `RampFromMin`).
    pub arty_weight: u32,
}

impl ReactAi {
    /// Generic curve: the Phase 124 Bloom trigger (25 DPS ≈ one T1 mobile artillery)
    /// ramping to full weight against T2/T3 artillery (170 DPS).
    pub const DEFAULT: Self = Self { arty_min_dps: 25, arty_full_dps: 170, arty_weight: 90 };

    /// Production weight against observed enemy artillery `dps` (0 below the trigger).
    pub fn arty_weight_at(self, dps: i32) -> u32 {
        if dps < self.arty_min_dps {
            return 0;
        }
        let (lo, hi) = (i64::from(self.arty_min_dps), i64::from(self.arty_full_dps.max(self.arty_min_dps)));
        let d = i64::from(dps.min(self.arty_full_dps.max(self.arty_min_dps)));
        (i64::from(self.arty_weight) * (d - lo + 1) / (hi - lo + 1)) as u32
    }
}

/// Phase 125 AI table: salvage economy play (see [`FactionDef::salvage_ai`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SalvageAi {
    /// Share (percent) of the engineers that salvage before building.
    pub reclaim_share_pct: u32,
    /// Engineers kept for salvage on top of the build quota.
    pub extra_engineers: u32,
    /// Salvagers per Hauler the land factories keep up with.
    pub salvagers_per_hauler: u32,
    /// Most Haulers kept.
    pub max_haulers: u32,
}

/// Phase 127 AI table: adjacency filling (see [`FactionDef::adjacency_fill`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjacencyFill {
    /// Upper-case blueprint id of the giver structure the AI places.
    pub giver: String,
    /// Receiver role (`Extractor`, `Generator` or `Factory` = any factory).
    pub receiver: Role,
    /// Lowest receiver tech tier.
    pub min_tier: u8,
    /// Givers kept touching one receiver.
    pub max_per_receiver: u32,
    /// Mass income (per second) the army needs first.
    pub min_income: i64,
}

/// Phase 127 AI table: profile knobs a content faction's AI plays with once an observation holds
/// (see [`FactionDef::ai_react`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReact {
    /// Strongest enemy mobile artillery seen (DPS per unit) at least this (0 = always).
    pub min_enemy_arty_dps: i32,
    /// ... and at most this (`i32::MAX` = no upper bound).
    pub max_enemy_arty_dps: i32,
    /// Enemy faction mechanic that must have been seen (bit of [`AiReact::FIELD`] /
    /// [`AiReact::BIOMASS`] / [`AiReact::SALVAGE`]; 0 = none needed).
    pub enemy_mechanic: u8,
    /// AI profile knobs (`data/ai/*.profile` keys) and their values.
    pub knobs: Vec<(String, i64)>,
    /// Counter-composition: land units (upper-case ids) the factories add with this weight
    /// while the rule holds (the weight replaces the unit's regular one).
    pub build: Vec<(String, u32)>,
}

impl AiReact {
    /// Enemy units that need or project a control field (The Lattice).
    pub const FIELD: u8 = 1;
    /// Enemy units that spread biomass or root reach (Verdant Bloom).
    pub const BIOMASS: u8 = 2;
    /// Enemy units with a salvage hold (Rustborn).
    pub const SALVAGE: u8 = 4;

    /// Whether the rule holds for the strongest enemy artillery seen and the mechanics seen.
    pub fn holds(&self, arty_dps: i32, mechanics_seen: u8) -> bool {
        arty_dps >= self.min_enemy_arty_dps
            && arty_dps <= self.max_enemy_arty_dps
            && (arty_dps > 0 || self.min_enemy_arty_dps <= 0)
            && mechanics_seen & self.enemy_mechanic == self.enemy_mechanic
    }
}

/// Phase 127 AI table for control-field factions (see [`FactionDef::field_ai`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldAi {
    /// Mass income (per second) before engineers push static nodes over the extractors.
    pub eco_node_min_income: i64,
    /// Static nodes kept per extractor (percent; the Phase 126 rule is one per two + 2).
    pub eco_nodes_per_mex_pct: i64,
}

impl Default for FieldAi {
    fn default() -> Self {
        Self { eco_node_min_income: 0, eco_nodes_per_mex_pct: 50 }
    }
}

/// Phase 124 biomass rule (Verdant Bloom): ground layer spread by blueprint
/// `FactionLayers.BiomassRadius` sources. Own units on it regenerate, enemies are slowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BiomassRule {
    /// Regeneration per second in basis points (1/10000) of max health, by tier T1..T3, T4.
    pub regen_bp: [i64; 4],
    /// Multiplier (percent) when the unit took no damage for `idle_ticks`.
    pub idle_mult_pct: i64,
    pub idle_ticks: u64,
    /// Speed reduction (percent) of enemy land / hover units standing on it.
    pub enemy_slow_pct: i64,
    pub hover_slow_pct: i64,
    /// Radius growth / shrink speed (milli-units per second).
    pub grow_milli_per_sec: i64,
    pub shrink_milli_per_sec: i64,
}

/// Phase 125 salvage economy rule (Rustborn Salvage Fleets): fast reclaim into unit holds,
/// delivery to drop-offs (refineries, crawlers, ACU), full wreck retention on kills,
/// unanchored crawler build rate, wreck-proximity rebuild discount, and on-the-spot scrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SalvageRule {
    /// Reclaim rate multiplier (percent of FA rate, e.g. 200 = 2x).
    pub reclaim_rate_pct: i64,
    /// Wreck mass retained on kills by this faction (percent of victim mass cost, e.g. 100 vs FA 81).
    pub wreck_retention_pct: i64,
    /// Delivery radius around drop-off units (milli, default 15 m).
    pub delivery_radius: i64,
    /// Hold-transfer radius between haulers and hold-carriers (milli, default 12 m).
    pub transfer_radius: i64,
    /// Build-rate percentage for unanchored mobile factories (default 50).
    pub mobile_build_pct: i64,
    /// Mass-cost discount (percent) when starting construction near a wreck (default 15).
    pub wreck_discount_pct: i64,
    /// Radius checked for nearby wrecks for the build discount (milli, default 10 m).
    pub wreck_discount_radius: i64,
    /// Mass fraction (percent) returned as a wreck when scrapping own units (default 60).
    pub scrap_return_pct: i64,
}

/// Phase 126 control-field rule (The Lattice): nodes project control fields; overlapping
/// fields form networks; drones only act inside an own field (outside they stop and decay);
/// over-capacity networks slow drone fire rate; phase gates teleport within a network;
/// lattice wells convert energy to mass inside the primary network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlFieldRule {
    /// Periodic field grid rebuild cadence in ticks (also rebuilt on node state changes).
    pub update_ticks: u64,
    /// Decay outside a field, in permille (1/1000) of max HP per second (default 10 = 1 %/s).
    pub decay_permille: i64,
    /// Speed percentage when an unpowered drone moves back into a field (default 50).
    pub outside_speed_pct: i64,
    /// Fire rate percentage when a drone's network is over supply capacity (default 50).
    pub overcap_rof_pct: i64,
    /// Residual failover field duration in ticks after a node dies (default 50 = 5 s).
    pub residual_ticks: u32,
    /// Phase Gate charge duration in ticks (default 20 = 2 s).
    pub gate_charge_ticks: u32,
    /// Phase Gate energy price as percent of the transiting unit's energy cost (default 50).
    pub gate_energy_pct: i64,
    /// Phase Gate cooldown ticks after transit by unit tier [T1, T2, T3] (default [30, 80, 200]).
    pub gate_cooldown_ticks: [u32; 3],
    /// Whether live control fields reveal enemy stealthed / cloaked units inside them.
    pub field_detect: bool,
    /// Extra adjacency energy bonus (%) for power generators adjacent to field nodes (default 20).
    pub node_adj_energy_pct: i64,
}

impl Default for ControlFieldRule {
    fn default() -> Self {
        Self {
            update_ticks: 5,
            decay_permille: 10,
            outside_speed_pct: 50,
            overcap_rof_pct: 50,
            residual_ticks: 50,
            gate_charge_ticks: 20,
            gate_energy_pct: 50,
            gate_cooldown_ticks: [30, 80, 200],
            field_detect: true,
            node_adj_energy_pct: 20,
        }
    }
}

/// Movement rule hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MovementRule {
    /// FA movement.
    #[default]
    Standard,
    /// Speed of the faction's surface (non-air) mobile units scaled (percent).
    Scaled { speed_pct: u32 },
}

impl ConstructionRule {
    /// Sim hook for `Command::Build`: whether the faction may start a structure at a site.
    /// Every current variant allows FA's legal sites (site rules such as the Bloom root
    /// network arrive as new variants together with a `RULES_VERSION` bump).
    pub fn allows_site(self) -> bool {
        match self {
            ConstructionRule::Standard | ConstructionRule::Scaled { .. } => true,
            // Phase 124: root reach is checked by the sim's layer state (`Skirmish::root_site_ok`).
            ConstructionRule::RootNetwork { .. } => true,
        }
    }

    /// Phase 124: the faction grows structures from a root network.
    pub fn is_root_network(self) -> bool {
        matches!(self, ConstructionRule::RootNetwork { .. })
    }
}

/// The faction mechanic hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mechanics {
    pub economy: EconomyRule,
    pub construction: ConstructionRule,
    pub movement: MovementRule,
    /// Phase 124: biomass layer (`None` = the faction's units ignore biomass).
    pub biomass: Option<BiomassRule>,
    /// Phase 126: control-field layer (`None` = no control-field network).
    pub control_field: Option<ControlFieldRule>,
    /// Phase 125: salvage economy (`None` = standard FA direct reclaim).
    pub salvage: Option<SalvageRule>,
}

impl Mechanics {
    /// Phase 124 / 126: the faction uses a sim layer (root network, biomass, or control fields).
    pub fn has_layers(&self) -> bool {
        self.construction.is_root_network() || self.biomass.is_some() || self.control_field.is_some()
    }

    /// Phase 125: the faction uses salvage holds / haulers / mobile crawlers.
    pub fn has_salvage(&self) -> bool {
        self.salvage.is_some()
    }
}

impl Mechanics {
    pub fn is_standard(&self) -> bool {
        *self == Mechanics::default()
    }
}

/// HUD / menu theme colours (RGBA, linear 0..1).
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub primary: [f32; 4],
    pub border: [f32; 4],
    pub accent: [f32; 4],
    pub panel_bg: [f32; 4],
}

impl PartialEq for Theme {
    fn eq(&self, o: &Self) -> bool {
        let bits = |t: &Theme| -> [u32; 16] {
            let mut out = [0u32; 16];
            for (i, v) in t.primary.iter().chain(&t.border).chain(&t.accent).chain(&t.panel_bg).enumerate() {
                out[i] = v.to_bits();
            }
            out
        };
        bits(self) == bits(o)
    }
}
impl Eq for Theme {}

/// Named roster slots (blueprint ids; empty = the faction has none).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RosterSlots {
    pub commander: String,
    pub factory: String,
    pub extractor: String,
    pub generator: String,
    pub point_defense: String,
    pub radar: String,
    pub engineer: String,
    pub land_units: Vec<String>,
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
    pub t2_air_factory: String,
    pub t3_air_factory: String,
    pub t2_naval_factory: String,
    pub t3_naval_factory: String,
    pub t2_mex: String,
    pub t3_mex: String,
    pub t2_pgen: String,
    pub t3_pgen: String,
    pub t3_shield: String,
    pub t2_anti_air: String,
    pub t2_engineer: String,
    pub t3_engineer: String,
    /// Phase 124: network-starting structure (Bloom Root Node / Lattice Node Pylon) the AI plants.
    pub root_node: String,
    /// Phase 126: optional control-field network slots (Lattice nodes, gates, wells).
    pub t2_node: String,
    pub t3_node: String,
    pub mobile_node: String,
    pub t2_mobile_node: String,
    pub t3_mobile_node: String,
    pub phase_gate: String,
    pub lattice_well: String,
    pub t3_lattice_well: String,
    /// Phase 125: salvage hauler, mobile refinery, hardpoint field depot and prop-converting junk yard.
    pub hauler: String,
    pub refinery: String,
    pub field_depot: String,
    pub junk_yard: String,
    pub t2_land_units: Vec<String>,
    pub t3_land_units: Vec<String>,
    pub air_units: Vec<String>,
    pub naval_units: Vec<String>,
    /// Phase 18 extras: factory-producible ids outside the slots (transports, ...).
    pub extra_producible: Vec<String>,
    /// Phase 18 extras: engineer-buildable ids outside the slots (stealth fields).
    pub extra_buildable: Vec<String>,
}

/// How the catalog loads one slot id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadKind {
    /// Missing blueprint is an error (the ten core T1 slots).
    Required,
    /// Missing blueprint is skipped.
    Optional,
    /// Phase 18 extra producible (kept only when loaded).
    ExtraProducible,
    /// Phase 18 extra buildable (kept only when loaded).
    ExtraBuildable,
}

macro_rules! single_slots {
    ($m:ident) => {
        $m!(
            ("Commander", commander, Commander, Required),
            ("Factory", factory, Factory, Required),
            ("Extractor", extractor, Extractor, Required),
            ("Generator", generator, Generator, Required),
            ("PointDefense", point_defense, PointDefense, Required),
            ("Radar", radar, Radar, Required),
            ("Engineer", engineer, Engineer, Required),
            ("AirFactory", air_factory, AirFactory, Optional),
            ("NavalFactory", naval_factory, NavalFactory, Optional),
            ("Hydro", hydro, Hydro, Optional),
            ("MassStorage", mass_storage, MassStorage, Optional),
            ("EnergyStorage", energy_storage, EnergyStorage, Optional),
            ("Shield", shield, Shield, Optional),
            ("AntiAir", anti_air, AntiAir, Optional),
            ("TacticalMissile", tac_missile, MissileSilo, Optional),
            ("StrategicMissile", strat_missile, MissileSilo, Optional),
            ("TacticalDefense", tac_defense, MissileDefense, Optional),
            ("StrategicDefense", strat_defense, MissileDefense, Optional),
            ("Experimental", experimental, Experimental, Optional),
            ("T2LandFactory", t2_land_factory, Factory, Optional),
            ("T3LandFactory", t3_land_factory, Factory, Optional),
            ("T2AirFactory", t2_air_factory, AirFactory, Optional),
            ("T3AirFactory", t3_air_factory, AirFactory, Optional),
            ("T2NavalFactory", t2_naval_factory, NavalFactory, Optional),
            ("T3NavalFactory", t3_naval_factory, NavalFactory, Optional),
            ("T2Extractor", t2_mex, Extractor, Optional),
            ("T3Extractor", t3_mex, Extractor, Optional),
            ("T2Generator", t2_pgen, Generator, Optional),
            ("T3Generator", t3_pgen, Generator, Optional),
            ("T3Shield", t3_shield, Shield, Optional),
            ("T2AntiAir", t2_anti_air, AntiAir, Optional),
            ("T2Engineer", t2_engineer, Engineer, Optional),
            ("T3Engineer", t3_engineer, Engineer, Optional),
            ("RootNode", root_node, NetworkNode, Optional),
            ("T2Node", t2_node, NetworkNode, Optional),
            ("T3Node", t3_node, NetworkNode, Optional),
            ("MobileNode", mobile_node, Mobile, Optional),
            ("T2MobileNode", t2_mobile_node, Mobile, Optional),
            ("T3MobileNode", t3_mobile_node, Mobile, Optional),
            ("PhaseGate", phase_gate, NetworkNode, Optional),
            ("LatticeWell", lattice_well, Generator, Optional),
            ("T3LatticeWell", t3_lattice_well, Generator, Optional),
            ("Hauler", hauler, Mobile, Optional),
            ("Refinery", refinery, MassStorage, Optional),
            ("FieldDepot", field_depot, EngStation, Optional),
            ("JunkYard", junk_yard, MassStorage, Optional)
        )
    };
}

macro_rules! list_slots {
    ($m:ident) => {
        $m!(
            ("LandUnits", land_units),
            ("T2LandUnits", t2_land_units),
            ("T3LandUnits", t3_land_units),
            ("AirUnits", air_units),
            ("NavalUnits", naval_units),
            ("ExtraProducible", extra_producible),
            ("ExtraBuildable", extra_buildable)
        )
    };
}

impl RosterSlots {
    /// The ids the catalog loads, with role and load kind, in the pre-Phase-122 order:
    /// core T1 (commander .. engineer, then `LandUnits`, required), the extended slots,
    /// the unit lists, then the Phase 18 extras.
    pub fn load_plan(&self) -> Vec<(&str, Role, LoadKind)> {
        let mut out: Vec<(&str, Role, LoadKind)> = Vec::new();
        let core = [
            (&self.commander, Role::Commander),
            (&self.factory, Role::Factory),
            (&self.extractor, Role::Extractor),
            (&self.generator, Role::Generator),
            (&self.point_defense, Role::PointDefense),
            (&self.radar, Role::Radar),
            (&self.engineer, Role::Engineer),
        ];
        for (id, role) in core {
            out.push((id.as_str(), role, LoadKind::Required));
        }
        for id in &self.land_units {
            out.push((id.as_str(), Role::Mobile, LoadKind::Required));
        }
        macro_rules! ext {
            ($(($name:literal, $field:ident, $role:ident, $kind:ident)),*) => {
                $(
                    if LoadKind::$kind == LoadKind::Optional {
                        out.push((self.$field.as_str(), Role::$role, LoadKind::Optional));
                    }
                )*
            };
        }
        single_slots!(ext);
        for id in self.t2_land_units.iter().chain(&self.t3_land_units).chain(&self.air_units).chain(&self.naval_units) {
            out.push((id.as_str(), Role::Mobile, LoadKind::Optional));
        }
        for id in &self.extra_producible {
            out.push((id.as_str(), Role::Mobile, LoadKind::ExtraProducible));
        }
        for id in &self.extra_buildable {
            out.push((id.as_str(), Role::Radar, LoadKind::ExtraBuildable));
        }
        out.retain(|(id, _, _)| !id.is_empty());
        out
    }

    fn parse(v: &Value, into: &mut RosterSlots) -> Result<(), String> {
        let Value::Table { entries, .. } = v else {
            return Err("Roster must be a table".into());
        };
        for e in entries {
            let Some(k) = e.key.as_deref() else {
                continue;
            };
            let mut known = false;
            macro_rules! single {
                ($(($name:literal, $field:ident, $role:ident, $kind:ident)),*) => {
                    $(
                        if k == $name {
                            known = true;
                            into.$field = match &e.value {
                                Value::Str(s) => s.to_ascii_uppercase(),
                                _ => return Err(format!("Roster.{k} must be a blueprint id string")),
                            };
                        }
                    )*
                };
            }
            single_slots!(single);
            macro_rules! list {
                ($(($name:literal, $field:ident)),*) => {
                    $(
                        if k == $name {
                            known = true;
                            into.$field = e.value.string_list().iter().map(|s| s.to_ascii_uppercase()).collect();
                        }
                    )*
                };
            }
            list_slots!(list);
            if !known {
                return Err(format!("unknown Roster slot '{k}'"));
            }
        }
        Ok(())
    }

    /// Every slot id rewritten through `map` (ids `map` does not know stay).
    fn mapped(&self, map: &BTreeMap<String, String>) -> RosterSlots {
        let m = |s: &String| map.get(s).cloned().unwrap_or_else(|| s.clone());
        let ml = |v: &Vec<String>| v.iter().map(m).collect::<Vec<_>>();
        let mut out = self.clone();
        macro_rules! single {
            ($(($name:literal, $field:ident, $role:ident, $kind:ident)),*) => {
                $( out.$field = m(&self.$field); )*
            };
        }
        single_slots!(single);
        macro_rules! list {
            ($(($name:literal, $field:ident)),*) => {
                $( out.$field = ml(&self.$field); )*
            };
        }
        list_slots!(list);
        out
    }
}

/// `Reskin` rule: clone every blueprint of category `source` whose id starts with one of
/// `prefixes[i].0` under the id with that prefix replaced by `prefixes[i].1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReskinRule {
    pub source: String,
    pub prefixes: Vec<(String, String)>,
    pub exclude: BTreeSet<String>,
}

/// `Units` pick: clone blueprint `from` (any faction) as `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPick {
    pub id: String,
    pub from: String,
    pub name: Option<String>,
    /// ACU / SACU enhancement whitelist (`None` = keep the source's full set).
    pub enhancements: Option<Vec<String>>,
}

/// One faction, as data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionDef {
    pub key: String,
    pub name: String,
    pub description: String,
    /// Phase 128: short subtitle shown under the faction name on the Faction Select screen.
    pub tagline: String,
    /// Phase 128: multi-sentence lore blurb shown on the Faction Select screen.
    pub lore: String,
    /// Phase 128: concise playstyle / signature-mechanic bullets for the Faction Select screen.
    pub playstyle: Vec<String>,
    pub category: String,
    /// Index into the catalog's faction list (replay / handshake faction id).
    pub wire_id: u32,
    pub lobby_order: i32,
    pub source: FactionSource,
    /// FA faction key the definition inherits unset presentation / AI tables from.
    pub base: String,
    pub roster: RosterSlots,
    pub reskin: Vec<ReskinRule>,
    pub units: Vec<UnitPick>,
    /// Display-name overrides by (new) blueprint id.
    pub names: BTreeMap<String, String>,
    pub mechanics: Mechanics,
    pub theme: Option<Theme>,
    /// Announcer / unit voice set (an FA faction key: the FA banks are per faction).
    pub voice: String,
    /// Weapon-effect style (an FA faction key).
    pub effects: String,
    pub opening_acu: Vec<Step>,
    pub opening_factory: Vec<FactoryStep>,
    /// Phase 124: `Ai.CounterBattery = { MinDps, FullDps, Weight, Units = { .. } }` — once the
    /// AI has seen enemy mobile artillery (`INDIRECTFIRE`) dealing at least `MinDps` damage per
    /// second per unit, its land factories also build `Units` (counter-battery artillery that
    /// is not in the regular land lists) with `Weight × min(dps, FullDps) / FullDps`. `None`
    /// (FA factions) = Phase 52 weights only.
    pub counter_battery: Option<CounterBattery>,
    /// Phase 155: `Ai.ReactArty = { ArtyMinDps, ArtyFullDps, ArtyWeight }` (named apart
    /// from Phase 127's `Ai.React` rule list, which landed on the roadmap first) — how strongly the
    /// AI's land production answers observed enemy mobile artillery with its own regular
    /// artillery. `None` plays [`ReactAi::DEFAULT`]. Units named by `Ai.CounterBattery`
    /// keep that table's curve instead.
    pub react_ai: Option<ReactAi>,
    /// Phase 125: `Ai.Salvage = { ReclaimSharePct, ExtraEngineers, SalvagersPerHauler,
    /// MaxHaulers }` — how the AI plays a salvage economy (`Mechanics.Salvage`); `None` with a
    /// salvage rule uses the defaults (60 %, 3, 3, 8), and the table is ignored without one.
    pub salvage_ai: Option<SalvageAi>,
    /// Phase 127: the faction's own structure adjacency buff sets, `Adjacency = { <SetName> =
    /// { { Receivers = 'STRUCTURE ..', Check = 'MassProduction', Affects = { MassProduction =
    /// 0.1 } }, .. } }` (FA `AdjacencyBuffs.lua` semantics: every buff stacks, `Add` per touching
    /// giver). Its structures give them through the blueprint's top-level `Adjacency = '<SetName>'`
    /// like FA structures; the sets join the catalog's adjacency table next to the FA sets (a name
    /// clash with an FA set is an error). Empty for the FA factions.
    pub adjacency: Vec<(String, Vec<crate::skirmish::adjacency::AdjBuffDef>)>,
    /// Phase 127: `Ai.AdjacencyFill = { { Giver, Receiver, MinTier, MaxPerReceiver, MinIncome },
    /// .. }` — the AI's engineers place `Giver` structures flush against own receivers of the
    /// role (highest tier first) until each has `MaxPerReceiver` of them, once the army earns
    /// `MinIncome` mass per second and is not stalling on mass. Empty for the FA factions.
    pub adjacency_fill: Vec<AdjacencyFill>,
    /// Phase 127: `Ai.Profile = { <knob> = value, .. }` — AI profile knobs (the keys of
    /// `data/ai/*.profile`, e.g. `attack_ratio`, `fac_t2_income`) this faction's AI plays with
    /// instead of the difficulty's values, and `Ai.React = { { EnemyArtilleryDps = { MIN, MAX },
    /// Profile = { .. } }, .. }` — knobs that apply on top while the strongest enemy mobile
    /// artillery seen lies in `[MIN, MAX]` DPS per unit and (optionally) an enemy mechanic was seen
    /// (`EnemyMechanic = 'Field' | 'Biomass' | 'Salvage'`); `Build = { Units = { .. }, Weight }`
    /// adds counter-composition land units while it holds (the AI adapting to what it saw, never
    /// to the enemy's faction key; later rules win). Empty for the FA factions.
    pub ai_profile: Vec<(String, i64)>,
    pub ai_react: Vec<AiReact>,
    /// Phase 127: `Ai.Fields = { EcoNodeMinIncome, EcoNodesPerMexPct }` — when a control-field
    /// faction's engineers start pushing static nodes over its extractors, and how many (defaults
    /// 0 / 50: the Phase 126 behaviour).
    pub field_ai: FieldAi,
    /// FNV-1a of the definition's source (and its mod's content hash).
    pub content_hash: u64,
}

impl FactionDef {
    pub fn is_builtin(&self) -> bool {
        self.source == FactionSource::BuiltIn
    }

    /// Phase 128: true when the faction ships its own original voice & music set rather than
    /// referencing one of the four FA voice banks.
    pub fn has_original_voice(&self) -> bool {
        !matches!(self.voice.as_str(), "uef" | "cybran" | "aeon" | "seraphim")
    }

    /// Phase 128: best lore text available for the Faction Select screen.
    pub fn lore_text(&self) -> &str {
        if !self.lore.is_empty() { &self.lore } else { &self.description }
    }
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
}

fn parse_step(s: &str) -> Result<Step, String> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "mex" | "extractor" => Step::Mex,
        "pgen" | "generator" => Step::Pgen,
        "hydro" => Step::Hydro,
        "landfactory" => Step::LandFactory,
        "airfactory" => Step::AirFactory,
        "navalfactory" => Step::NavalFactory,
        "energystorage" => Step::EnergyStorage,
        "radar" => Step::Radar,
        "pointdefense" => Step::PointDefense,
        "rootnode" => Step::RootNode,
        _ => return Err(format!("unknown AI opening step '{s}'")),
    })
}

fn parse_factory_step(s: &str) -> Result<FactoryStep, String> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "engineer" => FactoryStep::Engineer,
        "scout" => FactoryStep::Scout,
        "line" => FactoryStep::Line,
        _ => return Err(format!("unknown AI factory step '{s}'")),
    })
}

fn parse_color(v: Option<&Value>, what: &str) -> Result<[f32; 4], String> {
    let Some(v) = v else {
        return Err(format!("Theme.{what} missing"));
    };
    let nums: Vec<f32> = match v {
        Value::Table { entries, .. } => entries
            .iter()
            .filter(|e| e.key.is_none())
            .filter_map(|e| if let Value::Number(n) = e.value { Some(n as f32) } else { None })
            .collect(),
        Value::Str(s) => {
            let h = s.trim_start_matches('#');
            if h.len() != 6 && h.len() != 8 {
                return Err(format!("Theme.{what}: bad colour '{s}'"));
            }
            (0..h.len() / 2)
                .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).map(|b| f32::from(b) / 255.0))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| format!("Theme.{what}: bad colour '{s}'"))?
        }
        _ => return Err(format!("Theme.{what} must be {{r, g, b, a}} or '#RRGGBB'")),
    };
    match nums.as_slice() {
        [r, g, b] => Ok([*r, *g, *b, 1.0]),
        [r, g, b, a] => Ok([*r, *g, *b, *a]),
        _ => Err(format!("Theme.{what} needs 3 or 4 components")),
    }
}

fn pct(v: &Value, key: &str) -> Result<u32, String> {
    match v.get_f64(key) {
        Some(p) if (10.0..=1000.0).contains(&p) => Ok(p.round() as u32),
        Some(p) => Err(format!("Mechanics {key} = {p} outside 10..1000")),
        None => Ok(100),
    }
}

fn parse_mechanics(v: &Value) -> Result<Mechanics, String> {
    // Each rule is a name (`'Standard'`) or a table `{ Kind = 'Scaled', ... }`.
    let kind = |k: &str| -> (String, Option<&Value>) {
        match v.get(k) {
            Some(Value::Str(s)) => (s.to_ascii_lowercase(), None),
            Some(t @ Value::Table { .. }) => (t.get_str("Kind").unwrap_or("standard").to_ascii_lowercase(), Some(t)),
            _ => ("standard".into(), None),
        }
    };
    let economy = match kind("Economy") {
        (k, _) if k == "standard" => EconomyRule::Standard,
        (k, Some(t)) if k == "scaled" => {
            EconomyRule::Scaled { mass_pct: pct(t, "MassPct")?, energy_pct: pct(t, "EnergyPct")? }
        }
        (k, _) => {
            return Err(format!("unknown Economy rule '{k}' (Standard, {{ Kind = 'Scaled', MassPct, EnergyPct }})"));
        }
    };
    let construction = match kind("Construction") {
        (k, _) if k == "standard" => ConstructionRule::Standard,
        (k, Some(t)) if k == "scaled" => ConstructionRule::Scaled { build_rate_pct: pct(t, "BuildRatePct")? },
        (k, Some(t)) if k == "rootnetwork" => {
            let f = |key: &str, d: f64| t.get_f64(key).unwrap_or(d);
            let growth = f("GrowthPerSecond", 2.0);
            let delay = f("SeveredDelaySeconds", 10.0);
            let build = f("SeveredBuildPct", 50.0);
            if !(0.1..=100.0).contains(&growth) || !(0.0..=600.0).contains(&delay) || !(1.0..=100.0).contains(&build) {
                return Err(
                    "RootNetwork: GrowthPerSecond 0.1..100, SeveredDelaySeconds 0..600, SeveredBuildPct 1..100".into(),
                );
            }
            ConstructionRule::RootNetwork {
                growth_milli_per_sec: (growth * 1000.0).round() as i64,
                severed_delay_ticks: (delay * crate::sim::TICK_HZ as f64).round() as u32,
                severed_build_pct: build.round() as u32,
            }
        }
        (k, _) => {
            return Err(format!(
                "unknown Construction rule '{k}' (Standard, {{ Kind = 'Scaled', BuildRatePct }}, {{ Kind = 'RootNetwork', .. }})"
            ));
        }
    };
    let movement = match kind("Movement") {
        (k, _) if k == "standard" => MovementRule::Standard,
        (k, Some(t)) if k == "scaled" => MovementRule::Scaled { speed_pct: pct(t, "SpeedPct")? },
        (k, _) => return Err(format!("unknown Movement rule '{k}' (Standard, {{ Kind = 'Scaled', SpeedPct }})")),
    };
    let biomass = match v.get("Biomass") {
        None => None,
        Some(Value::Str(s)) if s.eq_ignore_ascii_case("none") => None,
        Some(t @ Value::Table { .. }) => Some(parse_biomass(t)?),
        Some(_) => return Err("Biomass must be a table or 'None'".into()),
    };
    let control_field = match v.get("ControlField") {
        None => None,
        Some(Value::Str(s)) if s.eq_ignore_ascii_case("none") => None,
        Some(t @ Value::Table { .. }) => Some(parse_control_field(t)?),
        Some(_) => return Err("ControlField must be a table or 'None'".into()),
    };
    let salvage = match v.get("Salvage") {
        None => None,
        Some(Value::Str(s)) if s.eq_ignore_ascii_case("none") => None,
        Some(t @ Value::Table { .. }) => Some(parse_salvage(t)?),
        Some(_) => return Err("Salvage must be a table or 'None'".into()),
    };
    Ok(Mechanics { economy, construction, movement, biomass, control_field, salvage })
}

/// Phase 125: `Salvage = { ReclaimRatePct, WreckRetentionPct, DeliveryRadius, TransferRadius,
/// MobileBuildPct, WreckDiscountPct, WreckDiscountRadius, ScrapReturnPct }`.
fn parse_salvage(t: &Value) -> Result<SalvageRule, String> {
    let f = |key: &str, d: f64| t.get_f64(key).unwrap_or(d);
    let reclaim = f("ReclaimRatePct", 200.0);
    let wreck = f("WreckRetentionPct", 100.0);
    let delivery = f("DeliveryRadius", 15.0);
    let transfer = f("TransferRadius", 12.0);
    let mob_bld = f("MobileBuildPct", 50.0);
    let disc = f("WreckDiscountPct", 15.0);
    let disc_r = f("WreckDiscountRadius", 10.0);
    let scrap = f("ScrapReturnPct", 60.0);
    if !(10.0..=1000.0).contains(&reclaim)
        || !(0.0..=200.0).contains(&wreck)
        || !(1.0..=100.0).contains(&delivery)
        || !(1.0..=100.0).contains(&transfer)
        || !(10.0..=100.0).contains(&mob_bld)
        || !(0.0..=80.0).contains(&disc)
        || !(0.0..=100.0).contains(&disc_r)
        || !(0.0..=100.0).contains(&scrap)
    {
        return Err("Salvage rule parameters out of range".into());
    }
    Ok(SalvageRule {
        reclaim_rate_pct: reclaim.round() as i64,
        wreck_retention_pct: wreck.round() as i64,
        delivery_radius: (delivery * crate::sim::SCALE as f64).round() as i64,
        transfer_radius: (transfer * crate::sim::SCALE as f64).round() as i64,
        mobile_build_pct: mob_bld.round() as i64,
        wreck_discount_pct: disc.round() as i64,
        wreck_discount_radius: (disc_r * crate::sim::SCALE as f64).round() as i64,
        scrap_return_pct: scrap.round() as i64,
    })
}

/// Phase 126: `ControlField = { UpdateTicks, DecayPermille, OutsideSpeedPct, OvercapRofPct,
/// ResidualSeconds, GateChargeSeconds, GateEnergyPct, GateCooldownSeconds = { t1, t2, t3 },
/// FieldDetect, NodeAdjEnergyPct }`.
fn parse_control_field(t: &Value) -> Result<ControlFieldRule, String> {
    let d = ControlFieldRule::default();
    let f = |key: &str, def: f64| t.get_f64(key).unwrap_or(def);
    let update = f("UpdateTicks", d.update_ticks as f64);
    let decay = f("DecayPermille", d.decay_permille as f64);
    let out_spd = f("OutsideSpeedPct", d.outside_speed_pct as f64);
    let overcap = f("OvercapRofPct", d.overcap_rof_pct as f64);
    let residual = f("ResidualSeconds", d.residual_ticks as f64 / crate::sim::TICK_HZ as f64);
    let gcharge = f("GateChargeSeconds", d.gate_charge_ticks as f64 / crate::sim::TICK_HZ as f64);
    let genergy = f("GateEnergyPct", d.gate_energy_pct as f64);
    let adj = f("NodeAdjEnergyPct", d.node_adj_energy_pct as f64);
    if !(1.0..=100.0).contains(&update)
        || !(0.0..=500.0).contains(&decay)
        || !(0.0..=100.0).contains(&out_spd)
        || !(10.0..=100.0).contains(&overcap)
        || !(0.0..=120.0).contains(&residual)
        || !(0.1..=60.0).contains(&gcharge)
        || !(0.0..=500.0).contains(&genergy)
        || !(0.0..=100.0).contains(&adj)
    {
        return Err("ControlField parameter out of valid range".into());
    }
    let cds: Vec<f64> = match t.get("GateCooldownSeconds") {
        Some(Value::Table { entries, .. }) => entries
            .iter()
            .filter(|e| e.key.is_none())
            .filter_map(|e| if let Value::Number(n) = e.value { Some(n) } else { None })
            .collect(),
        _ => vec![3.0, 8.0, 20.0],
    };
    if cds.len() != 3 || cds.iter().any(|c| !(0.0..=300.0).contains(c)) {
        return Err("ControlField.GateCooldownSeconds needs 3 values 0..300 (T1, T2, T3)".into());
    }
    let hz = crate::sim::TICK_HZ as f64;
    Ok(ControlFieldRule {
        update_ticks: update.round() as u64,
        decay_permille: decay.round() as i64,
        outside_speed_pct: out_spd.round() as i64,
        overcap_rof_pct: overcap.round() as i64,
        residual_ticks: (residual * hz).round() as u32,
        gate_charge_ticks: (gcharge * hz).round().max(1.0) as u32,
        gate_energy_pct: genergy.round() as i64,
        gate_cooldown_ticks: [(cds[0] * hz).round() as u32, (cds[1] * hz).round() as u32, (cds[2] * hz).round() as u32],
        field_detect: t.get_bool("FieldDetect").unwrap_or(d.field_detect),
        node_adj_energy_pct: adj.round() as i64,
    })
}

/// Phase 124: `Biomass = { RegenPermille = { t1, t2, t3, exp }, IdleMultPct, IdleSeconds,
/// EnemySlowPct, HoverSlowPct, GrowSeconds (per metre), ShrinkSeconds (per metre) }`.
fn parse_biomass(t: &Value) -> Result<BiomassRule, String> {
    let f = |key: &str, d: f64| t.get_f64(key).unwrap_or(d);
    let regen: Vec<f64> = match t.get("RegenPermille") {
        Some(Value::Table { entries, .. }) => entries
            .iter()
            .filter(|e| e.key.is_none())
            .filter_map(|e| if let Value::Number(n) = e.value { Some(n) } else { None })
            .collect(),
        _ => vec![10.0, 7.0, 5.0, 2.5],
    };
    if regen.len() != 4 || regen.iter().any(|r| !(0.0..=100.0).contains(r)) {
        return Err("Biomass.RegenPermille needs 4 values 0..100 (T1, T2, T3, experimental)".into());
    }
    let slow = f("EnemySlowPct", 15.0);
    let hover = f("HoverSlowPct", 5.0);
    let grow = f("GrowSeconds", 3.0);
    let shrink = f("ShrinkSeconds", 2.0);
    if !(0.0..=90.0).contains(&slow) || !(0.0..=90.0).contains(&hover) || grow <= 0.0 || shrink <= 0.0 {
        return Err("Biomass: EnemySlowPct / HoverSlowPct 0..90, GrowSeconds / ShrinkSeconds > 0".into());
    }
    Ok(BiomassRule {
        regen_bp: [
            (regen[0] * 10.0).round() as i64,
            (regen[1] * 10.0).round() as i64,
            (regen[2] * 10.0).round() as i64,
            (regen[3] * 10.0).round() as i64,
        ],
        idle_mult_pct: f("IdleMultPct", 200.0).clamp(100.0, 1000.0).round() as i64,
        idle_ticks: (f("IdleSeconds", 5.0).max(0.0) * crate::sim::TICK_HZ as f64).round() as u64,
        enemy_slow_pct: slow.round() as i64,
        hover_slow_pct: hover.round() as i64,
        grow_milli_per_sec: (1000.0 / grow).round() as i64,
        shrink_milli_per_sec: (1000.0 / shrink).round() as i64,
    })
}

fn up(s: &str) -> String {
    s.trim().to_ascii_uppercase()
}

/// Parses one `FactionBlueprint` file. `builtin` supplies the FA definitions a `Base`
/// refers to (empty while the built-ins themselves are parsed).
pub fn parse_def(path: &str, text: &str, source: FactionSource, builtin: &[FactionDef]) -> Result<FactionDef, String> {
    let (ctor, root) = blueprint::parse_any_blueprint(text).map_err(|e| format!("{path}: {e}"))?;
    if ctor.as_deref() != Some("FactionBlueprint") {
        return Err(format!("{path}: root constructor must be FactionBlueprint"));
    }
    let err = |e: String| format!("{path}: {e}");
    let key = root
        .get_str("Key")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .ok_or_else(|| err("Key missing or not [a-z0-9_-]".into()))?;
    let base_key = root.get_str("Base").map(|s| s.trim().to_ascii_lowercase());
    let base = match &base_key {
        Some(b) => Some(
            builtin
                .iter()
                .find(|d| d.key == *b)
                .ok_or_else(|| err(format!("Base '{b}' is not an FA faction (uef, cybran, aeon, seraphim)")))?,
        ),
        None => None,
    };
    let category = root
        .get_str("Category")
        .map(up)
        .filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
        .ok_or_else(|| err("Category missing (a single blueprint category)".into()))?;
    let name = root.get_str("Name").map(str::to_string).unwrap_or_else(|| key.clone());

    // Reskin rules and unit picks (mod factions).
    let mut reskin = Vec::new();
    for r in root.get("Reskin").map(Value::table_list).unwrap_or_default() {
        let source = r.get_str("Source").map(up).ok_or_else(|| err("Reskin rule without Source".into()))?;
        let mut prefixes = Vec::new();
        for p in r.get("Prefixes").map(Value::table_list).unwrap_or_default() {
            let l = p.string_list();
            if l.len() != 2 || l[0].is_empty() || l[1].is_empty() {
                return Err(err("Reskin Prefixes entries are {'FROM', 'TO'}".into()));
            }
            prefixes.push((up(&l[0]), up(&l[1])));
        }
        if prefixes.is_empty() {
            return Err(err(format!("Reskin of {source} lists no Prefixes")));
        }
        let exclude = r.get("Exclude").map(Value::string_list).unwrap_or_default().iter().map(|s| up(s)).collect();
        reskin.push(ReskinRule { source, prefixes, exclude });
    }
    let mut units = Vec::new();
    for u in root.get("Units").map(Value::table_list).unwrap_or_default() {
        let id = u.get_str("Id").map(up).ok_or_else(|| err("Units entry without Id".into()))?;
        let from = u.get_str("From").map(up).ok_or_else(|| err(format!("Units entry {id} without From")))?;
        units.push(UnitPick {
            id,
            from,
            name: u.get_str("Name").map(str::to_string),
            enhancements: u.get("Enhancements").map(Value::string_list),
        });
    }
    let names: BTreeMap<String, String> = match root.get("Names") {
        Some(Value::Table { entries, .. }) => entries
            .iter()
            .filter_map(|e| match (&e.key, &e.value) {
                (Some(k), Value::Str(v)) => Some((up(k), v.clone())),
                _ => None,
            })
            .collect(),
        _ => BTreeMap::new(),
    };

    // Roster: the base faction's slots mapped through the reskin, then explicit slots.
    let mut roster = RosterSlots::default();
    if let Some(b) = base {
        roster = b.roster.mapped(&reskin_id_map_static(&reskin, &units, &b.roster));
    }
    if let Some(r) = root.get("Roster") {
        RosterSlots::parse(r, &mut roster).map_err(err)?;
    }
    for (slot, id) in [
        ("Commander", &roster.commander),
        ("Factory", &roster.factory),
        ("Extractor", &roster.extractor),
        ("Generator", &roster.generator),
        ("PointDefense", &roster.point_defense),
        ("Radar", &roster.radar),
        ("Engineer", &roster.engineer),
    ] {
        if id.is_empty() {
            return Err(err(format!("Roster.{slot} missing (no Base to inherit it from)")));
        }
    }
    if roster.land_units.is_empty() {
        return Err(err("Roster.LandUnits missing (no Base to inherit it from)".into()));
    }

    let mechanics = match root.get("Mechanics") {
        Some(m) => parse_mechanics(m).map_err(err)?,
        None => base.map(|b| b.mechanics).unwrap_or_default(),
    };
    let theme = match root.get("Theme") {
        Some(t) => Some(Theme {
            primary: parse_color(t.get("Primary"), "Primary").map_err(err)?,
            border: parse_color(t.get("Border"), "Border").map_err(err)?,
            accent: parse_color(t.get("Accent"), "Accent").map_err(err)?,
            panel_bg: parse_color(t.get("PanelBg"), "PanelBg").map_err(err)?,
        }),
        None => base.and_then(|b| b.theme),
    };
    let fa_key = |k: Option<&str>, what: &str| -> Result<Option<String>, String> {
        match k.map(|s| s.trim().to_ascii_lowercase()) {
            Some(k) if ["uef", "cybran", "aeon", "seraphim"].contains(&k.as_str()) => Ok(Some(k)),
            Some(k) => Err(err(format!("{what} '{k}' is not an FA set (uef, cybran, aeon, seraphim)"))),
            None => Ok(None),
        }
    };
    let voice_key = |k: Option<&str>| -> Result<Option<String>, String> {
        match k.map(|s| s.trim().to_ascii_lowercase()) {
            Some(k) if ["uef", "cybran", "aeon", "seraphim"].contains(&k.as_str()) || k == key => Ok(Some(k)),
            Some(k) => Err(err(format!(
                "Voice '{k}' is not an FA set (uef, cybran, aeon, seraphim) or this faction's key '{key}'"
            ))),
            None => Ok(None),
        }
    };
    let presentation_base = base_key.clone().unwrap_or_else(|| key.clone());
    let voice = voice_key(root.get_str("Voice"))?.unwrap_or_else(|| presentation_base.clone());
    let effects = fa_key(root.get_str("Effects"), "Effects")?.unwrap_or_else(|| presentation_base.clone());
    let ai = root.get("Ai");
    let opening_acu = match ai.and_then(|a| a.get("OpeningAcu")) {
        Some(l) => l.string_list().iter().map(|s| parse_step(s)).collect::<Result<Vec<_>, _>>().map_err(err)?,
        None => base.map(|b| b.opening_acu.clone()).unwrap_or_default(),
    };
    let counter_battery = match ai.and_then(|a| a.get("CounterBattery")) {
        Some(c) => {
            let min_dps = c.get_f64("MinDps").unwrap_or(25.0);
            let weight = c.get_f64("Weight").unwrap_or(40.0);
            if !(0.0..=10_000.0).contains(&min_dps) || !(0.0..=1000.0).contains(&weight) {
                return Err(err("Ai.CounterBattery: MinDps 0..10000, Weight 0..1000".into()));
            }
            let units: Vec<String> =
                c.get("Units").map(Value::string_list).unwrap_or_default().iter().map(|s| up(s)).collect();
            let full_dps = c.get_f64("FullDps").unwrap_or(min_dps).max(min_dps).max(1.0);
            Some(CounterBattery {
                min_dps: min_dps.round() as i32,
                full_dps: full_dps.round() as i32,
                weight: weight.round() as u32,
                units,
                ramp_from_min: c.get_bool("RampFromMin").unwrap_or(false),
                curve: {
                    let mut pts = Vec::new();
                    for p in c.get("Curve").map(Value::table_list).unwrap_or_default() {
                        let v: Vec<f64> = match p {
                            Value::Table { entries, .. } => entries
                                .iter()
                                .filter_map(|e| if let Value::Number(n) = e.value { Some(n) } else { None })
                                .collect(),
                            _ => Vec::new(),
                        };
                        if v.len() != 2 || v[0] < 0.0 || !(0.0..=1000.0).contains(&v[1]) {
                            return Err(err("Ai.CounterBattery.Curve: { Dps, Weight } pairs, Weight 0..1000".into()));
                        }
                        pts.push((v[0].round() as i32, v[1].round() as u32));
                    }
                    if pts.windows(2).any(|w| w[1].0 <= w[0].0) {
                        return Err(err("Ai.CounterBattery.Curve: DPS must ascend".into()));
                    }
                    pts
                },
            })
        }
        None => base.and_then(|b| b.counter_battery.clone()),
    };
    let react_ai = match ai.and_then(|a| a.get("ReactArty")) {
        Some(c) => {
            let min_dps = c.get_f64("ArtyMinDps").unwrap_or(25.0);
            let weight = c.get_f64("ArtyWeight").unwrap_or(90.0);
            if !(0.0..=10_000.0).contains(&min_dps) || !(0.0..=1000.0).contains(&weight) {
                return Err(err("Ai.ReactArty: ArtyMinDps 0..10000, ArtyWeight 0..1000".into()));
            }
            let full_dps = c.get_f64("ArtyFullDps").unwrap_or(min_dps).max(min_dps).max(1.0);
            Some(ReactAi {
                arty_min_dps: min_dps.round() as i32,
                arty_full_dps: full_dps.round() as i32,
                arty_weight: weight.round() as u32,
            })
        }
        None => base.and_then(|b| b.react_ai),
    };
    let salvage_ai = match ai.and_then(|a| a.get("Salvage")) {
        Some(c) => {
            let g = |k: &str, d: f64, hi: f64| -> Result<u32, String> {
                let v = c.get_f64(k).unwrap_or(d);
                if !(0.0..=hi).contains(&v) {
                    return Err(err(format!("Ai.Salvage.{k} must be 0..{hi}")));
                }
                Ok(v.round() as u32)
            };
            Some(SalvageAi {
                reclaim_share_pct: g("ReclaimSharePct", 60.0, 100.0)?,
                extra_engineers: g("ExtraEngineers", 3.0, 40.0)?,
                salvagers_per_hauler: g("SalvagersPerHauler", 3.0, 20.0)?.max(1),
                max_haulers: g("MaxHaulers", 8.0, 40.0)?,
            })
        }
        None => base.and_then(|b| b.salvage_ai),
    };
    let adjacency = match root.get("Adjacency") {
        Some(t) => parse_adjacency_sets(t).map_err(err)?,
        None => Vec::new(),
    };
    let adjacency_fill = match ai.and_then(|a| a.get("AdjacencyFill")) {
        Some(l) => l
            .table_list()
            .into_iter()
            .map(|r| {
                let receiver = match r.get_str("Receiver").unwrap_or("").to_ascii_lowercase().as_str() {
                    "extractor" | "mex" => Role::Extractor,
                    "generator" | "pgen" => Role::Generator,
                    "factory" => Role::Factory,
                    o => {
                        return Err(err(format!(
                            "Ai.AdjacencyFill: unknown Receiver '{o}' (Extractor, Generator, Factory)"
                        )));
                    }
                };
                let giver = up(r.get_str("Giver").unwrap_or(""));
                if giver.is_empty() {
                    return Err(err("Ai.AdjacencyFill: Giver missing".into()));
                }
                Ok(AdjacencyFill {
                    giver,
                    receiver,
                    min_tier: r.get_f64("MinTier").unwrap_or(1.0).clamp(1.0, 4.0) as u8,
                    max_per_receiver: r.get_f64("MaxPerReceiver").unwrap_or(4.0).clamp(0.0, 16.0) as u32,
                    min_income: r.get_f64("MinIncome").unwrap_or(0.0).clamp(0.0, 100_000.0) as i64,
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };
    let knobs = |t: &Value, what: &str| -> Result<Vec<(String, i64)>, String> {
        let Value::Table { entries, .. } = t else {
            return Err(err(format!("{what} must be a table")));
        };
        let probe = crate::skirmish_ai::Profile::of(crate::skirmish_ai::Difficulty::Normal);
        let mut out = Vec::new();
        for e in entries {
            let k = e.key.as_deref().unwrap_or("");
            if probe.knob(k).is_none() {
                return Err(err(format!("{what}: unknown AI profile key '{k}'")));
            }
            let v = match &e.value {
                Value::Bool(b) => i64::from(*b),
                Value::Number(n) => n.round() as i64,
                _ => return Err(err(format!("{what}.{k}: number or boolean"))),
            };
            out.push((k.to_string(), v));
        }
        Ok(out)
    };
    let ai_profile = match ai.and_then(|a| a.get("Profile")) {
        Some(t) => knobs(t, "Ai.Profile")?,
        None => Vec::new(),
    };
    let ai_react = match ai.and_then(|a| a.get("React")) {
        Some(l) => l
            .table_list()
            .into_iter()
            .map(|r| {
                let (lo, hi) = match r.get("EnemyArtilleryDps") {
                    Some(Value::Number(n)) => (*n, f64::from(i32::MAX)),
                    Some(t @ Value::Table { .. }) => {
                        let v: Vec<f64> = match t {
                            Value::Table { entries, .. } => entries
                                .iter()
                                .filter_map(|e| if let Value::Number(n) = e.value { Some(n) } else { None })
                                .collect(),
                            _ => Vec::new(),
                        };
                        (v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(f64::from(i32::MAX)))
                    }
                    _ => (0.0, f64::from(i32::MAX)),
                };
                let enemy_mechanic = match r.get_str("EnemyMechanic").map(str::to_ascii_lowercase).as_deref() {
                    None | Some("") => 0,
                    Some("field") | Some("controlfield") => AiReact::FIELD,
                    Some("biomass") | Some("rootnetwork") => AiReact::BIOMASS,
                    Some("salvage") => AiReact::SALVAGE,
                    Some(o) => {
                        return Err(err(format!("Ai.React: unknown EnemyMechanic '{o}' (Field, Biomass, Salvage)")));
                    }
                };
                let build = match r.get("Build") {
                    Some(b) => {
                        let w = b.get_f64("Weight").unwrap_or(40.0);
                        if !(0.0..=1000.0).contains(&w) {
                            return Err(err("Ai.React.Build.Weight must be 0..1000".into()));
                        }
                        b.get("Units")
                            .map(Value::string_list)
                            .unwrap_or_default()
                            .iter()
                            .map(|u| (up(u), w.round() as u32))
                            .collect()
                    }
                    None => Vec::new(),
                };
                let knobs = match r.get("Profile") {
                    Some(p) => knobs(p, "Ai.React.Profile")?,
                    None => Vec::new(),
                };
                if knobs.is_empty() && build.is_empty() {
                    return Err(err("Ai.React: rule without Profile or Build".into()));
                }
                Ok(AiReact {
                    min_enemy_arty_dps: lo.round() as i32,
                    max_enemy_arty_dps: hi.min(f64::from(i32::MAX)).round() as i32,
                    enemy_mechanic,
                    knobs,
                    build,
                })
            })
            .collect::<Result<Vec<_>, String>>()?,
        None => Vec::new(),
    };
    let field_ai = match ai.and_then(|a| a.get("Fields")) {
        Some(t) => {
            let d = FieldAi::default();
            FieldAi {
                eco_node_min_income: t
                    .get_f64("EcoNodeMinIncome")
                    .map(|v| v.clamp(0.0, 10_000.0) as i64)
                    .unwrap_or(d.eco_node_min_income),
                eco_nodes_per_mex_pct: t
                    .get_f64("EcoNodesPerMexPct")
                    .map(|v| v.clamp(0.0, 400.0) as i64)
                    .unwrap_or(d.eco_nodes_per_mex_pct),
            }
        }
        None => FieldAi::default(),
    };
    let opening_factory = match ai.and_then(|a| a.get("OpeningFactory")) {
        Some(l) => l.string_list().iter().map(|s| parse_factory_step(s)).collect::<Result<Vec<_>, _>>().map_err(err)?,
        None => base.map(|b| b.opening_factory.clone()).unwrap_or_default(),
    };

    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    fnv(&mut h, b"faction\0");
    if let FactionSource::Mod { uid, .. } = &source {
        fnv(&mut h, uid.as_bytes());
        fnv(&mut h, b"\0");
    }
    fnv(&mut h, path.as_bytes());
    fnv(&mut h, b"\0");
    fnv(&mut h, text.as_bytes());
    if let Some(b) = base {
        fnv(&mut h, &b.content_hash.to_le_bytes());
    }

    Ok(FactionDef {
        key,
        name,
        description: root.get_str("Description").unwrap_or_default().to_string(),
        tagline: root.get_str("Tagline").unwrap_or_default().to_string(),
        lore: root.get_str("Lore").unwrap_or_default().to_string(),
        playstyle: root.get("Playstyle").map(Value::string_list).unwrap_or_default(),
        category,
        wire_id: root.get_f64("WireId").map(|v| v as u32).unwrap_or(u32::MAX),
        lobby_order: root.get_f64("LobbyOrder").map(|v| v as i32).unwrap_or(1000),
        source,
        base: base_key.unwrap_or_default(),
        roster,
        reskin,
        units,
        names,
        mechanics,
        theme,
        voice,
        effects,
        opening_acu,
        opening_factory,
        counter_battery,
        react_ai,
        salvage_ai,
        adjacency,
        adjacency_fill,
        ai_profile,
        ai_react,
        field_ai,
        content_hash: h,
    })
}

/// Phase 127: `Adjacency = { <SetName> = { { Receivers, Check, Affects = { <Affect> = Add |
/// { Add, Mult } } }, .. } }` of a faction file (see [`FactionDef::adjacency`]).
fn parse_adjacency_sets(t: &Value) -> Result<Vec<(String, Vec<crate::skirmish::adjacency::AdjBuffDef>)>, String> {
    use crate::skirmish::adjacency::{ADJ_PPM, AdjAffect, AdjBuffDef, AdjCheck, AdjMod, parse_category_expr};
    let mut out = Vec::new();
    for (set, list) in t.keyed_tables() {
        if set.is_empty() || !set.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("Adjacency: set name '{set}' must be alphanumeric"));
        }
        let mut buffs = Vec::new();
        for (i, b) in list.table_list().into_iter().enumerate() {
            let name = format!("{set}.{}", i + 1);
            let check_raw = b.get_str("Check").unwrap_or("");
            let check = if check_raw.is_empty() {
                AdjCheck::None
            } else {
                let full = if check_raw.ends_with("BuffCheck") {
                    check_raw.to_string()
                } else {
                    format!("{check_raw}BuffCheck")
                };
                match AdjCheck::parse(&full) {
                    AdjCheck::None => return Err(format!("Adjacency.{set}[{}]: unknown Check '{check_raw}'", i + 1)),
                    c => c,
                }
            };
            let mut mods = Vec::new();
            let affects = b.get("Affects").ok_or_else(|| format!("Adjacency.{set}[{}]: no Affects", i + 1))?;
            let Value::Table { entries, .. } = affects else {
                return Err(format!("Adjacency.{set}[{}]: Affects must be a table", i + 1));
            };
            for e in entries {
                let key = e.key.as_deref().unwrap_or("");
                let affect = AdjAffect::parse(key)
                    .ok_or_else(|| format!("Adjacency.{set}[{}]: unknown affect '{key}'", i + 1))?;
                let (add, mult) = match &e.value {
                    Value::Number(n) => (*n, 1.0),
                    v @ Value::Table { .. } => (v.get_f64("Add").unwrap_or(0.0), v.get_f64("Mult").unwrap_or(1.0)),
                    _ => return Err(format!("Adjacency.{set}[{}].{key}: number or {{ Add, Mult }}", i + 1)),
                };
                if !(-1.0..=1.0).contains(&add) || !(0.0..=4.0).contains(&mult) {
                    return Err(format!("Adjacency.{set}[{}].{key}: Add -1..1, Mult 0..4", i + 1));
                }
                mods.push(AdjMod {
                    affect,
                    add_ppm: (add * ADJ_PPM as f64).round() as i64,
                    mult_ppm: (mult * ADJ_PPM as f64).round() as i64,
                    ceil_ppm: None,
                    floor_ppm: None,
                });
            }
            buffs.push(AdjBuffDef {
                name: name.clone(),
                buff_type: name,
                stacks: crate::skirmish::BuffStacks::Stack,
                categories: parse_category_expr(b.get_str("Receivers").unwrap_or("STRUCTURE")),
                check,
                mods,
            });
        }
        out.push((set.to_string(), buffs));
    }
    Ok(out)
}

/// The id map of reskin `rules` over the ids the base roster knows (used before any
/// blueprint is available, to map a `Base` roster onto the new ids): prefix-renamed slot
/// ids plus the `units` picks. A slot whose renamed id a pick produces from another unit
/// (e.g. the base ACU when the pick brings another faction's ACU under that id) therefore
/// points at the pick.
fn reskin_id_map_static(rules: &[ReskinRule], units: &[UnitPick], roster: &RosterSlots) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (id, _, _) in roster.load_plan() {
        for r in rules {
            if r.exclude.contains(id) {
                continue;
            }
            if let Some((from, to)) = r.prefixes.iter().find(|(f, _)| id.starts_with(f.as_str())) {
                map.insert(id.to_string(), format!("{to}{}", &id[from.len()..]));
                break;
            }
        }
    }
    for p in units {
        map.insert(p.from.clone(), p.id.clone());
    }
    map
}

/// The four FA faction definitions (wire ids 0..4), parsed once.
pub fn builtin() -> &'static [FactionDef] {
    static DEFS: OnceLock<Vec<FactionDef>> = OnceLock::new();
    DEFS.get_or_init(|| {
        BUILTIN_FILES
            .iter()
            .enumerate()
            .map(|(i, (path, text))| {
                let d = parse_def(path, text, FactionSource::BuiltIn, &[])
                    .unwrap_or_else(|e| panic!("built-in faction data {path}: {e}"));
                assert_eq!(d.wire_id as usize, i, "{path}: WireId");
                d
            })
            .collect()
    })
}

/// The built-in definition of an FA faction key.
pub fn builtin_def(key: &str) -> Option<&'static FactionDef> {
    builtin().iter().find(|d| d.key.eq_ignore_ascii_case(key.trim()))
}

/// Whether a mod file is a faction definition.
pub fn is_faction_file(text: &str) -> bool {
    text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("--") && !l.starts_with('#'))
        .is_some_and(|l| l.starts_with("FactionBlueprint"))
}

/// Faction definitions declared by `mods` (in mod order, then file order), wire ids unset.
pub fn mod_factions(mods: &[Mod]) -> Result<Vec<FactionDef>, String> {
    let mut out = Vec::new();
    for m in mods {
        for (path, text) in m.files.iter().filter(|(_, t)| is_faction_file(t)) {
            let src = FactionSource::Mod { name: m.name.clone(), uid: m.uid.clone() };
            let mut d = parse_def(path, text, src, builtin()).map_err(|e| format!("mod '{}': {e}", m.name))?;
            fnv(&mut d.content_hash, &m.hash.to_le_bytes());
            out.push(d);
        }
    }
    Ok(out)
}

/// The faction registry for `mods`: the four FA factions (wire ids 0..4) followed by the
/// mods' factions (wire ids 4..). Keys must be unique.
pub fn registry(mods: &[Mod]) -> Result<Vec<FactionDef>, String> {
    let mut out: Vec<FactionDef> = builtin().to_vec();
    for mut d in mod_factions(mods)? {
        if let Some(prev) = out.iter().find(|p| p.key == d.key) {
            return Err(format!(
                "faction key '{}' declared twice ({} and {})",
                d.key,
                source_label(&prev.source),
                source_label(&d.source)
            ));
        }
        d.wire_id = out.len() as u32;
        out.push(d);
    }
    if out.len() > 255 {
        return Err(format!("{} factions (max 255)", out.len()));
    }
    Ok(out)
}

fn source_label(s: &FactionSource) -> String {
    match s {
        FactionSource::BuiltIn => "built-in".into(),
        FactionSource::Mod { name, .. } => format!("mod '{name}'"),
    }
}

/// Registry of the process-wide enabled mods (FA only when they cannot be loaded).
pub fn active_registry() -> Vec<FactionDef> {
    crate::mods::active().ok().and_then(|m| registry(&m).ok()).unwrap_or_else(|| builtin().to_vec())
}

/// Phase 128: default path to the bundled `farust-content` original-factions package, if present
/// (the first of [`content_dir_candidates`] that holds a `mod_info.lua`).
pub fn default_content_dir() -> Option<std::path::PathBuf> {
    content_dir_candidates().into_iter().find(|d| d.join("mod_info.lua").is_file())
}

/// Phase 177: where the bundled content package is looked for, in order:
/// 1. `FARUST_CONTENT_DIR` (explicit override);
/// 2. next to the executable: `<exe dir>/content/farust-content` (portable zip / tar.gz,
///    the Windows MSI's install folder);
/// 3. the share folder of a Unix-style prefix: `<exe dir>/../share/farust/content/...`
///    (AppImage `usr/bin` → `usr/share`, Flatpak `/app/bin` → `/app/share`, distro packages);
/// 4. a macOS app bundle's `Contents/MacOS` → `Contents/Resources/content/...`;
/// 5. the working directory's `content/farust-content` and the build checkout (development).
pub fn content_dir_candidates() -> Vec<std::path::PathBuf> {
    use std::path::{Path, PathBuf};
    let rel = Path::new("content").join("farust-content");
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("FARUST_CONTENT_DIR").filter(|d| !d.is_empty()) {
        out.push(PathBuf::from(d));
    }
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        out.extend(content_dirs_near_exe(&exe_dir));
    }
    out.push(rel.clone());
    out.push(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel));
    out
}

/// The executable-relative candidates of [`content_dir_candidates`] for an exe in `exe_dir`.
pub fn content_dirs_near_exe(exe_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let rel = std::path::Path::new("content").join("farust-content");
    let mut out = vec![exe_dir.join(&rel)];
    if let Some(prefix) = exe_dir.parent() {
        out.push(prefix.join("share").join("farust").join(&rel));
        if cfg!(target_os = "macos") {
            out.push(prefix.join("Resources").join(&rel));
        }
    }
    out
}

/// Phase 128: active mods plus the bundled `farust-content` package if not already enabled.
pub fn mods_with_content(extra_content: Option<&std::path::Path>) -> Vec<Mod> {
    let mut mods = crate::mods::active().unwrap_or_default();
    let dir = extra_content.map(std::path::Path::to_path_buf).or_else(default_content_dir);
    if let Some(d) = dir
        && let Ok(content) = Mod::load_dir(&d)
        && !mods.iter().any(|m| m.uid == content.uid)
    {
        mods.push(content);
    }
    mods
}

/// Phase 128: faction registry for presentation screens (Faction Select, audits): includes
/// the four FA factions, any active mod factions, and the bundled `farust-content` factions.
pub fn presentation_registry() -> Vec<FactionDef> {
    let mods = mods_with_content(None);
    registry(&mods).unwrap_or_else(|_| active_registry())
}

/// `(key, display name)` of every selectable faction for lobbies: the FA factions in lobby
/// order (UEF, Aeon, Cybran, Seraphim), then mod factions in registry order.
pub fn lobby_entries(defs: &[FactionDef]) -> Vec<(String, String)> {
    let mut v: Vec<&FactionDef> = defs.iter().collect();
    v.sort_by_key(|d| (d.lobby_order, d.wire_id));
    v.into_iter().map(|d| (d.key.clone(), d.name.clone())).collect()
}

/// [`lobby_entries`] of the active mods.
pub fn active_lobby_entries() -> Vec<(String, String)> {
    lobby_entries(&active_registry())
}

/// [`active_lobby_entries`] for per-frame UI labels: recomputed at most every two seconds
/// (the mod list only changes through the mod manager).
pub fn cached_lobby_entries() -> Vec<(String, String)> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    type Entries = Vec<(String, String)>;
    static CACHE: Mutex<Option<(Instant, Entries)>> = Mutex::new(None);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, v)) = g.as_ref()
        && t.elapsed() < Duration::from_secs(2)
    {
        return v.clone();
    }
    let v = active_lobby_entries();
    *g = Some((Instant::now(), v.clone()));
    v
}

/// `farust factions [GAME_DIR]`: the faction registry of the enabled mods (`--mod` adds
/// one), and with game data each faction's catalog roster size and ACU.
pub fn cmd_factions(args: &[String]) -> Result<(), String> {
    let mods = crate::mods::active()?;
    let defs = registry(&mods)?;
    let game_dir = args
        .iter()
        .skip(2)
        .scan(false, |skip, a| {
            let out = if *skip || a.starts_with("--") { None } else { Some(a.clone()) };
            *skip = a.starts_with("--") && a != "--json";
            Some(out)
        })
        .flatten()
        .next()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let catalog = crate::skirmish::Catalog::load_with_mods(&game_dir, &mods).ok();
    println!("{} factions ({} from mods):", defs.len(), defs.len() - FA_FACTION_COUNT);
    for d in &defs {
        let src = match &d.source {
            FactionSource::BuiltIn => "built-in".to_string(),
            FactionSource::Mod { name, .. } => format!("mod '{name}'"),
        };
        let roster = catalog
            .as_ref()
            .map(|c| {
                format!(" | {} playable units, ACU {}", c.faction_roster(d.wire_id as usize).len(), d.roster.commander)
            })
            .unwrap_or_default();
        println!(
            "  {:>2} {:<10} {:<18} category {:<10} {src} #{:016x}{}{roster}",
            d.wire_id,
            d.key,
            d.name,
            d.category,
            d.content_hash,
            if d.mechanics.is_standard() { String::new() } else { format!(" | mechanics {:?}", d.mechanics) },
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Re-skinning FA units as data
// ---------------------------------------------------------------------------

/// The FA (and every registry) faction category a blueprint carries.
fn blueprint_faction_cat(root: &Value, cats: &[String]) -> Option<String> {
    let have: BTreeSet<String> =
        root.get("Categories").map(Value::string_list).unwrap_or_default().iter().map(|c| up(c)).collect();
    cats.iter().find(|c| have.contains(*c)).cloned()
}

fn rewrite_strings(v: &mut Value, tokens: &BTreeMap<String, String>) {
    match v {
        Value::Str(s) => {
            if !s.split_whitespace().any(|t| tokens.contains_key(&t.to_ascii_uppercase())) {
                return;
            }
            let lower = s.chars().any(|c| c.is_ascii_lowercase()) && !s.chars().any(|c| c.is_ascii_uppercase());
            *s = s
                .split_whitespace()
                .map(|t| match tokens.get(&t.to_ascii_uppercase()) {
                    Some(n) if lower => n.to_ascii_lowercase(),
                    Some(n) => n.clone(),
                    None => t.to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ");
        }
        Value::Table { entries, .. } => {
            for e in entries {
                rewrite_strings(&mut e.value, tokens);
            }
        }
        _ => {}
    }
}

fn set_key(v: &mut Value, key: &str, value: Value) {
    if let Value::Table { entries, .. } = v {
        match entries.iter_mut().find(|e| e.key.as_deref() == Some(key)) {
            Some(e) => e.value = value,
            None => entries.push(Entry { key: Some(key.to_string()), value }),
        }
    }
}

/// Clones the FA blueprints `defs`' reskin rules and unit picks ask for into `roots` (keyed
/// by upper-case id): every clone gets the new id, the faction's `Category` in place of its
/// source faction category (also inside `BuildableCategory` expressions), ids of other
/// clones of the same faction in place of the source ids (upgrade chains, build lists),
/// optional display names and an enhancement whitelist. Returns `new id -> source id` for
/// art lookups (meshes, icons, sounds stay the source unit's).
pub fn apply_reskins(
    roots: &mut BTreeMap<String, Value>,
    defs: &[FactionDef],
) -> Result<BTreeMap<String, String>, String> {
    let cats: Vec<String> = defs.iter().map(|d| d.category.clone()).collect();
    let mut art = BTreeMap::new();
    for d in defs.iter().filter(|d| !d.reskin.is_empty() || !d.units.is_empty()) {
        // old id -> new id.
        let mut map: BTreeMap<String, String> = BTreeMap::new();
        for r in &d.reskin {
            for (id, root) in roots.iter() {
                if r.exclude.contains(id) || blueprint_faction_cat(root, &cats).as_deref() != Some(r.source.as_str()) {
                    continue;
                }
                if let Some((from, to)) = r.prefixes.iter().find(|(f, _)| id.starts_with(f.as_str())) {
                    map.insert(id.clone(), format!("{to}{}", &id[from.len()..]));
                }
            }
        }
        for p in &d.units {
            if !roots.contains_key(&p.from) {
                return Err(format!("faction '{}': Units pick {} from unknown blueprint {}", d.key, p.id, p.from));
            }
            map.retain(|_, v| *v != p.id);
            map.insert(p.from.clone(), p.id.clone());
        }
        let picks: BTreeMap<&str, &UnitPick> = d.units.iter().map(|p| (p.from.as_str(), p)).collect();
        let mut clones = Vec::with_capacity(map.len());
        for (old, new) in &map {
            if roots.contains_key(new) {
                return Err(format!("faction '{}': reskin id {new} (from {old}) already exists", d.key));
            }
            let mut root = roots[old].clone();
            let mut tokens: BTreeMap<String, String> = map.clone();
            if let Some(src_cat) = blueprint_faction_cat(&root, &cats) {
                tokens.insert(src_cat, d.category.clone());
            }
            rewrite_strings(&mut root, &tokens);
            set_key(&mut root, "BlueprintId", Value::Str(new.clone()));
            let name = picks.get(old.as_str()).and_then(|p| p.name.clone()).or_else(|| d.names.get(new).cloned());
            if let Some(n) = name {
                set_key(&mut root, "Description", Value::Str(n.clone()));
                if let Some(g) = match &mut root {
                    Value::Table { entries, .. } => {
                        entries.iter_mut().find(|e| e.key.as_deref() == Some("General")).map(|e| &mut e.value)
                    }
                    _ => None,
                } {
                    set_key(g, "UnitName", Value::Str(n));
                }
            }
            if let Some(allow) = picks.get(old.as_str()).and_then(|p| p.enhancements.as_ref())
                && let Value::Table { entries, .. } = &mut root
                && let Some(enh) = entries.iter_mut().find(|e| e.key.as_deref() == Some("Enhancements"))
                && let Value::Table { entries: list, .. } = &mut enh.value
            {
                list.retain(|e| match e.key.as_deref() {
                    None | Some("Slots") => true,
                    Some(k) => {
                        let base = k.strip_suffix("Remove").unwrap_or(k);
                        allow.iter().any(|a| a == k || a == base)
                    }
                });
            }
            clones.push((new.clone(), root));
            art.insert(new.clone(), old.clone());
        }
        for (id, root) in clones {
            roots.insert(id, root);
        }
    }
    // Chains: a clone of a clone resolves to the original art.
    let resolved: BTreeMap<String, String> = art
        .keys()
        .map(|k| {
            let mut cur = k.clone();
            for _ in 0..8 {
                match art.get(&cur) {
                    Some(n) => cur = n.clone(),
                    None => break,
                }
            }
            (k.clone(), cur)
        })
        .collect();
    Ok(resolved)
}

// ---------------------------------------------------------------------------
// Wire identity (handshake)
// ---------------------------------------------------------------------------

/// A non-FA faction an army plays, as carried in the lockstep handshake: wire id, stable
/// string key and content hash. Peers refuse a match whose local registry differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionWire {
    pub wire_id: u32,
    pub key: String,
    pub hash: u64,
}

/// Wire entries for every non-FA faction index in `faction_ids`, from `defs`.
pub fn wire_entries(defs: &[FactionDef], faction_ids: impl IntoIterator<Item = usize>) -> Vec<FactionWire> {
    let ids: BTreeSet<usize> = faction_ids.into_iter().filter(|&f| f >= FA_FACTION_COUNT).collect();
    ids.into_iter()
        .filter_map(|i| defs.get(i))
        .map(|d| FactionWire { wire_id: d.wire_id, key: d.key.clone(), hash: d.content_hash })
        .collect()
}

/// Wire entries for every non-FA faction index in `faction_ids`, from a built catalog.
pub fn catalog_wire_entries(
    catalog: &crate::skirmish::Catalog,
    faction_ids: impl IntoIterator<Item = usize>,
) -> Vec<FactionWire> {
    let ids: BTreeSet<usize> = faction_ids.into_iter().filter(|&f| f >= FA_FACTION_COUNT).collect();
    ids.into_iter()
        .filter_map(|i| catalog.factions.get(i).map(|f| (i, f)))
        .map(|(i, f)| FactionWire { wire_id: i as u32, key: f.key.clone(), hash: f.content_hash() })
        .collect()
}

/// Errors unless every entry names the same faction (key + content hash) in `catalog`.
pub fn verify_wire(catalog: &crate::skirmish::Catalog, wire: &[FactionWire]) -> Result<(), String> {
    for w in wire {
        let local = catalog.factions.get(w.wire_id as usize);
        match local {
            Some(f) if f.key == w.key && f.content_hash() == w.hash => {}
            Some(f) => {
                return Err(format!(
                    "faction mismatch: host plays '{}' #{:016x} as faction {}, this game has '{}' #{:016x} there (enable the same faction mod)",
                    w.key,
                    w.hash,
                    w.wire_id,
                    f.key,
                    f.content_hash()
                ));
            }
            None => {
                return Err(format!(
                    "faction mismatch: host plays '{}' #{:016x} as faction {}, which this game does not have (enable the same faction mod)",
                    w.key, w.hash, w.wire_id
                ));
            }
        }
    }
    Ok(())
}

pub fn encode_wire(out: &mut Vec<u8>, wire: &[FactionWire]) {
    out.push(wire.len().min(255) as u8);
    for w in wire.iter().take(255) {
        out.extend_from_slice(&w.wire_id.to_le_bytes());
        let k = w.key.as_bytes();
        out.push(k.len().min(64) as u8);
        out.extend_from_slice(&k[..k.len().min(64)]);
        out.extend_from_slice(&w.hash.to_le_bytes());
    }
}

pub fn decode_wire(data: &[u8], pos: &mut usize) -> Result<Vec<FactionWire>, String> {
    let take = |pos: &mut usize, n: usize| -> Result<&[u8], String> {
        let s = data.get(*pos..*pos + n).ok_or("truncated faction table")?;
        *pos += n;
        Ok(s)
    };
    let n = take(pos, 1)?[0] as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let wire_id = u32::from_le_bytes(take(pos, 4)?.try_into().unwrap());
        if (wire_id as usize) < FA_FACTION_COUNT || wire_id > 255 {
            return Err(format!("faction table lists invalid faction id {wire_id}"));
        }
        let len = take(pos, 1)?[0] as usize;
        if len == 0 || len > 64 {
            return Err(format!("faction table key length {len}"));
        }
        let key = String::from_utf8(take(pos, len)?.to_vec()).map_err(|_| "faction key is not UTF-8")?;
        let hash = u64::from_le_bytes(take(pos, 8)?.try_into().unwrap());
        out.push(FactionWire { wire_id, key, hash });
    }
    Ok(out)
}

/// Minimal synthetic FA blueprints (the ten required slots per built-in FA faction), so
/// original content packages (`content/farust-content`) and tests can build a full `Catalog`
/// without a Forged Alliance install.
pub(crate) fn synthetic_fa_roots() -> BTreeMap<String, Value> {
    let mut roots = BTreeMap::new();
    for d in builtin() {
        synthetic_faction_roots(d, &mut roots);
    }
    roots
}

fn synthetic_weapon(damage: u32, range: u32, rof: f32, indirect: bool) -> String {
    let cat = if indirect { "Artillery" } else { "Direct Fire" };
    let extra = if indirect {
        ", DamageRadius = 2, MuzzleVelocity = 14, BallisticArc = 'RULEUBA_HighArc'"
    } else {
        ", MuzzleVelocity = 30"
    };
    format!(
        "Weapon = {{ {{ Label = 'Gun', Damage = {damage}, MaxRadius = {range}, RateOfFire = {rof}, WeaponCategory = '{cat}', \
         FireTargetLayerCapsTable = {{ Land = 'Land|Water|Seabed' }}{extra} }} }}"
    )
}

fn synthetic_faction_roots(d: &FactionDef, out: &mut BTreeMap<String, Value>) {
    let c = &d.category;
    let r = &d.roster;
    let mut add = |id: &str, body: String| {
        let root = blueprint::parse_blueprint(&format!("UnitBlueprint {{ {body} }}")).unwrap();
        out.insert(id.to_string(), root);
    };
    let land = "Physics = { MaxSpeed = 2.6, MaxAcceleration = 2.6, TurnRate = 90, MotionType = 'RULEUMT_Land' }";
    let st = |sx: u32| {
        format!(
            "Physics = {{ MotionType = 'RULEUMT_None', SkirtSizeX = {sx}, SkirtSizeZ = {sx} }}, Footprint = {{ SizeX = {sx}, SizeZ = {sx} }}"
        )
    };
    add(
        &r.commander,
        format!(
            "Description = 'Synthetic ACU', Categories = {{'{c}','MOBILE','LAND','COMMAND','ENGINEER','CONSTRUCTION','TECH1'}}, \
             Defense = {{ MaxHealth = 11000 }}, Intel = {{ VisionRadius = 26 }}, \
             Economy = {{ BuildRate = 10, BuildableCategory = {{'BUILTBYCOMMANDER {c}'}}, ProductionPerSecondMass = 1, \
               ProductionPerSecondEnergy = 20, StorageMass = 650, StorageEnergy = 4000, BuildCostMass = 18000, BuildCostEnergy = 5000000, BuildTime = 6000000 }}, \
             Physics = {{ MaxSpeed = 1.7, MaxAcceleration = 1.7, TurnRate = 90, MotionType = 'RULEUMT_Land' }}, {}",
            synthetic_weapon(100, 22, 1.0, false)
        ),
    );
    add(
        &r.factory,
        format!(
            "Description = 'Land Factory', Categories = {{'{c}','STRUCTURE','LAND','FACTORY','TECH1','CONSTRUCTION','BUILTBYCOMMANDER','BUILTBYTIER1ENGINEER'}}, \
             Defense = {{ MaxHealth = 4500 }}, Economy = {{ BuildCostMass = 240, BuildCostEnergy = 2100, BuildTime = 300, BuildRate = 20, \
               BuildableCategory = {{'BUILTBYTIER1FACTORY {c} MOBILE LAND'}} }}, {}",
            st(6)
        ),
    );
    add(
        &r.extractor,
        format!(
            "Description = 'Mass Extractor', Categories = {{'{c}','STRUCTURE','ECONOMIC','MASSEXTRACTION','TECH1','BUILTBYCOMMANDER','BUILTBYTIER1ENGINEER'}}, \
             Defense = {{ MaxHealth = 600 }}, Economy = {{ BuildCostMass = 36, BuildCostEnergy = 360, BuildTime = 60, ProductionPerSecondMass = 2, \
               MaintenanceConsumptionPerSecondEnergy = 2 }}, {}",
            st(2)
        ),
    );
    add(
        &r.generator,
        format!(
            "Description = 'Power Generator', Categories = {{'{c}','STRUCTURE','ECONOMIC','ENERGYPRODUCTION','TECH1','BUILTBYCOMMANDER','BUILTBYTIER1ENGINEER'}}, \
             Defense = {{ MaxHealth = 600 }}, Economy = {{ BuildCostMass = 75, BuildCostEnergy = 750, BuildTime = 125, ProductionPerSecondEnergy = 20 }}, {}",
            st(2)
        ),
    );
    add(
        &r.point_defense,
        format!(
            "Description = 'Point Defense', Categories = {{'{c}','STRUCTURE','DEFENSE','DIRECTFIRE','TECH1','BUILTBYCOMMANDER','BUILTBYTIER1ENGINEER'}}, \
             Defense = {{ MaxHealth = 1500 }}, Economy = {{ BuildCostMass = 250, BuildCostEnergy = 1500, BuildTime = 250 }}, {}, {}",
            st(2),
            synthetic_weapon(50, 26, 1.0, false)
        ),
    );
    add(
        &r.radar,
        format!(
            "Description = 'Radar', Categories = {{'{c}','STRUCTURE','INTELLIGENCE','RADAR','TECH1','BUILTBYCOMMANDER','BUILTBYTIER1ENGINEER'}}, \
             Defense = {{ MaxHealth = 200 }}, Intel = {{ RadarRadius = 115, VisionRadius = 20 }}, \
             Economy = {{ BuildCostMass = 36, BuildCostEnergy = 360, BuildTime = 60, MaintenanceConsumptionPerSecondEnergy = 20 }}, {}",
            st(2)
        ),
    );
    add(
        &r.engineer,
        format!(
            "Description = 'Engineer', Categories = {{'{c}','MOBILE','LAND','ENGINEER','CONSTRUCTION','TECH1','BUILTBYTIER1FACTORY'}}, \
             Defense = {{ MaxHealth = 150 }}, Intel = {{ VisionRadius = 20 }}, \
             Economy = {{ BuildCostMass = 52, BuildCostEnergy = 260, BuildTime = 260, BuildRate = 5, BuildableCategory = {{'BUILTBYTIER1ENGINEER {c}'}} }}, {land}"
        ),
    );
    for (i, id) in r.land_units.iter().enumerate() {
        let (hp, w, desc) = match i {
            0 => (300, synthetic_weapon(14, 20, 1.0, false), "Tank"),
            1 => (90, synthetic_weapon(6, 18, 2.0, false), "Scout"),
            _ => (200, synthetic_weapon(90, 32, 0.2, true), "Artillery"),
        };
        add(
            id,
            format!(
                "Description = '{desc}', Categories = {{'{c}','MOBILE','LAND','DIRECTFIRE','TECH1','BUILTBYTIER1FACTORY'}}, \
                 Defense = {{ MaxHealth = {hp} }}, Intel = {{ VisionRadius = 22 }}, \
                 Economy = {{ BuildCostMass = 54, BuildCostEnergy = 270, BuildTime = 270 }}, {land}, {w}"
            ),
        );
    }
}

#[cfg(test)]
#[path = "faction_tests.rs"]
pub(crate) mod tests;
