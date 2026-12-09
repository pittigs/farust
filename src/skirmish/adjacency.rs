//! Forged Alliance structure adjacency bonuses, data-driven from the install.
//!
//! ## Forged Alliance rules (verified against the installed `lua.scd` / `mohodata.scd`)
//!
//! 1. **Giver buff sets** (`*_unit.bp` top-level `Adjacency = '<SetName>'`, 44 FA structures
//!    across 11 buff sets in `lua/sim/AdjacencyBuffs.lua`):
//!    - `T1PowerGeneratorAdjacencyBuffs` (L14), `HydrocarbonAdjacencyBuffs` (L417, shares T2
//!      power buffs), `T2PowerGeneratorAdjacencyBuffs` (L441), `T3PowerGeneratorAdjacencyBuffs` (L845)
//!    - `T1MassExtractorAdjacencyBuffs` (L1248), `T2MassExtractorAdjacencyBuffs` (L1358),
//!      `T3MassExtractorAdjacencyBuffs` (L1468)
//!    - `T1MassFabricatorAdjacencyBuffs` (L1578), `T3MassFabricatorAdjacencyBuffs` (L1687)
//!    - `T1EnergyStorageAdjacencyBuffs` (L1796), `T1MassStorageAdjacencyBuffs` (L1905)
//! 2. **Contact & lifecycle** (`lua/defaultunits.lua` `StructureUnit:OnAdjacentTo` L357–369,
//!    `OnNotAdjacentTo` L372–385):
//!    - Applies only between completed, alive, same-army structures whose skirt rectangles
//!      share an edge of strictly positive length (diagonal-only corners give nothing).
//!      The Lua has no army test; the engine only calls `OnAdjacentTo` for neighbours of
//!      the same army (Phase 152 check: FAF `lua/sim/units/StructureUnit.lua` "Called by
//!      the engine when a structure in the same army is finished building for each
//!      adjacent unit"; FAF issue #5981), so allied and enemy neighbours give nothing.
//!    - Paused / unpowered givers keep granting adjacency (`OnProductionPaused` /
//!      `OnConsumptionInActive` never call `OnNotAdjacentTo`).
//!    - Removed when either structure dies, is reclaimed, or changes army.
//! 3. **Size scaling & check predicates** (`lua/sim/AdjacencyBuffFunctions.lua` L24–165):
//!    - Each `BuffBlueprint` carries `EntityCategory = 'STRUCTURE SIZE4|8|12|16|20 [ARTILLERY]'`
//!      (so FA encodes receiver skirt perimeter scaling directly in the per-size `Add` values)
//!      and a `BuffCheckFunction`:
//!      - `EnergyBuildBuffCheck` / `MassBuildBuffCheck` (L24, L47): non-empty
//!        `Economy.BuildableCategory` OR (`STRUCTURE` and `SILO`).
//!      - `EnergyMaintenanceBuffCheck` (L70): `Economy.MaintenanceConsumptionPerSecondEnergy`.
//!      - `EnergyWeaponBuffCheck` (L90; `mohodata.scd:lua/sim/weapon.lua` L387): any weapon
//!        with `EnergyRequired > 0`.
//!      - `RateOfFireBuffCheck` (L112): at least one weapon (combined with `STRUCTURE SIZE4 ARTILLERY`).
//!      - `EnergyProductionBuffCheck` (L131): `Economy.ProductionPerSecondEnergy > 0`.
//!      - `MassProductionBuffCheck` (L151): `Economy.ProductionPerSecondMass > 0`.
//! 4. **Stacking & application** (`lua/sim/Buff.lua` L364–499, `lua/sim/Unit.lua` L690–760,
//!    `mohodata.scd:lua/sim/defaultweapons.lua` L132–164):
//!    - Every adjacency buff has `Stacks = 'ALWAYS'`, `Duration = -1`, `Mult = 1.0`, and an
//!      additive fraction `Add` (up to 6 decimal places, exact in parts-per-million [`ADJ_PPM`]).
//!    - `BuffCalculate(unit, buffName, affectType, 1)` computes `(1 + ΣAdd) × ΠMult`, clamped
//!      by lowest `Floor` / highest `Ceil`.
//!    - `EnergyActive` / `MassActive` multiply construction/upgrade/silo energy & mass cost
//!      (floored at 1 whole unit in `Unit.lua` L717, L721), never build rate.
//!    - `EnergyMaintenance` / `MassMaintenance` multiply maintenance upkeep (floored at 0,
//!      `Unit.lua` L734–743).
//!    - `EnergyProduction` / `MassProduction` multiply resource production (`Unit.lua` L758–759).
//!    - `EnergyWeapon` multiplies weapon `EnergyRequired` (floored at 0, `defaultweapons.lua`
//!      L153–156) while keeping `EnergyDrainPerSecond` unchanged.
//!    - `RateOfFire` scales weapon fire delay `delay * val` (`Buff.lua` L419–421: `< 1` fires faster).
//!    - Note stock FA data quirk: `T2PowerEnergyBuildBonusSize20` (`lua/sim/AdjacencyBuffs.lua`
//!      L537) has `Add = -0.0125` instead of `-0.125`; loading from `lua.scd` preserves whatever
//!      the user's install defines verbatim.

use std::collections::BTreeMap;
use std::path::Path;

use crate::scd;

use super::{ArmyId, BuffStacks, RectBox, Role, Skirmish, UnitId, UnitType};

/// Fixed-point denominator for adjacency multipliers (parts per million = 1.0).
/// Every FA adjacency `Add` value (up to 6 decimal places, e.g. `-0.015625`, `-0.020833`,
/// `+0.041667`) is represented exactly with zero rounding error.
pub const ADJ_PPM: i64 = 1_000_000;

/// Minimum effective rate-of-fire delay multiplier (5% of base delay) preventing divide-by-zero
/// even if a pathological layout or mod stacks negative `RateOfFire` adds past `-1.0`.
pub const MIN_ROF_PPM: i64 = 50_000;

/// One FA adjacency affect kind (`lua/sim/Buff.lua` lines 364–423).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AdjAffect {
    EnergyActive,
    MassActive,
    EnergyMaintenance,
    MassMaintenance,
    EnergyProduction,
    MassProduction,
    EnergyWeapon,
    RateOfFire,
}

impl AdjAffect {
    pub const ALL: [AdjAffect; 8] = [
        AdjAffect::EnergyActive,
        AdjAffect::MassActive,
        AdjAffect::EnergyMaintenance,
        AdjAffect::MassMaintenance,
        AdjAffect::EnergyProduction,
        AdjAffect::MassProduction,
        AdjAffect::EnergyWeapon,
        AdjAffect::RateOfFire,
    ];

    pub fn key(self) -> &'static str {
        match self {
            AdjAffect::EnergyActive => "EnergyActive",
            AdjAffect::MassActive => "MassActive",
            AdjAffect::EnergyMaintenance => "EnergyMaintenance",
            AdjAffect::MassMaintenance => "MassMaintenance",
            AdjAffect::EnergyProduction => "EnergyProduction",
            AdjAffect::MassProduction => "MassProduction",
            AdjAffect::EnergyWeapon => "EnergyWeapon",
            AdjAffect::RateOfFire => "RateOfFire",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key().eq_ignore_ascii_case(s))
    }
}

/// FA `BuffCheckFunction` predicate (`lua/sim/AdjacencyBuffFunctions.lua`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum AdjCheck {
    #[default]
    None,
    EnergyBuild,
    MassBuild,
    EnergyMaintenance,
    MassMaintenance,
    EnergyProduction,
    MassProduction,
    EnergyWeapon,
    RateOfFire,
}

impl AdjCheck {
    pub fn parse(raw: &str) -> Self {
        let name = raw.rsplit('.').next().unwrap_or(raw).trim();
        match name {
            "EnergyBuildBuffCheck" => Self::EnergyBuild,
            "MassBuildBuffCheck" => Self::MassBuild,
            "EnergyMaintenanceBuffCheck" => Self::EnergyMaintenance,
            "MassMaintenanceBuffCheck" => Self::MassMaintenance,
            "EnergyProductionBuffCheck" => Self::EnergyProduction,
            "MassProductionBuffCheck" => Self::MassProduction,
            "EnergyWeaponBuffCheck" => Self::EnergyWeapon,
            "RateOfFireBuffCheck" => Self::RateOfFire,
            _ => Self::None,
        }
    }

    pub fn matches(self, receiver: &UnitType) -> bool {
        let has_cat = |c: &str| receiver.ext.categories.iter().any(|x| x.eq_ignore_ascii_case(c));
        match self {
            Self::None => true,
            // AdjacencyBuffFunctions.lua:24-33, 47-56
            Self::EnergyBuild | Self::MassBuild => {
                receiver.ext.has_buildable_category || (has_cat("SILO") && has_cat("STRUCTURE"))
            }
            // AdjacencyBuffFunctions.lua:70-76
            Self::EnergyMaintenance => {
                receiver.ext.maint_energy_per_tick > 0
                    || receiver.shield_energy_upkeep > 0
                    || receiver.energy_per_tick < 0
            }
            Self::MassMaintenance => receiver.ext.maint_mass_per_tick > 0 || receiver.mass_per_tick < 0,
            // AdjacencyBuffFunctions.lua:131-137
            Self::EnergyProduction => receiver.energy_per_tick > 0,
            // AdjacencyBuffFunctions.lua:151-157
            Self::MassProduction => receiver.mass_per_tick > 0,
            // AdjacencyBuffFunctions.lua:90-98 + mohodata.scd:lua/sim/weapon.lua:387-393
            Self::EnergyWeapon => receiver.weapons.iter().any(|w| w.energy_required > 0),
            // AdjacencyBuffFunctions.lua:112-117
            Self::RateOfFire => !receiver.weapons.is_empty(),
        }
    }
}

/// One `Affects` entry inside an adjacency `BuffBlueprint`, quantized to PPM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdjMod {
    pub affect: AdjAffect,
    pub add_ppm: i64,
    pub mult_ppm: i64,
    pub ceil_ppm: Option<i64>,
    pub floor_ppm: Option<i64>,
}

/// One adjacency `BuffBlueprint` parsed from `lua/sim/AdjacencyBuffs.lua`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjBuffDef {
    pub name: String,
    pub buff_type: String,
    pub stacks: BuffStacks,
    /// OR-of-AND category clauses parsed from `EntityCategory` (e.g. `'STRUCTURE SIZE4 ARTILLERY'`
    /// = `[["STRUCTURE", "SIZE4", "ARTILLERY"]]`; comma separates OR alternatives).
    pub categories: Vec<Vec<String>>,
    pub check: AdjCheck,
    pub mods: Vec<AdjMod>,
}

impl AdjBuffDef {
    pub fn matches_categories(&self, receiver: &UnitType) -> bool {
        if self.categories.is_empty() {
            return true;
        }
        self.categories.iter().any(|clause| {
            !clause.is_empty()
                && clause.iter().all(|req| receiver.ext.categories.iter().any(|c| c.eq_ignore_ascii_case(req)))
        })
    }

    pub fn matches_receiver(&self, receiver: &UnitType) -> bool {
        self.matches_categories(receiver) && self.check.matches(receiver)
    }
}

/// Complete adjacency buff database (loaded from `lua.scd` or the documented fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjacencyTable {
    /// `<SetName>` (from blueprint `Adjacency`) → buff names in declaration order.
    pub sets: BTreeMap<String, Vec<String>>,
    /// `<BuffName>` → parsed `BuffBlueprint`.
    pub buffs: BTreeMap<String, AdjBuffDef>,
    /// True when loaded from the installed FA `lua.scd`, false when using [`Self::fa_fallback`].
    pub loaded_from_fa: bool,
}

impl Default for AdjacencyTable {
    fn default() -> Self {
        Self::fa_fallback()
    }
}

/// One concrete effect that a giver grants to a receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdjPairEffect {
    pub affect: AdjAffect,
    /// Signed delta in PPM (e.g. `-62_500` = `-6.25%`, `+125_000` = `+12.5%`).
    pub delta_ppm: i64,
}

/// Active or previewed adjacency link between a subject structure and one touching neighbour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjLink {
    pub neighbour_id: UnitId,
    pub neighbour_type: String,
    /// True when `neighbour` gives these bonuses to the subject; false when the subject gives them.
    pub incoming: bool,
    pub effects: Vec<AdjPairEffect>,
}

/// Per-unit effective adjacency multipliers (in PPM, `ADJ_PPM = 1_000_000` = neutral 1.0×).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdjState {
    /// `EnergyActive` (`EnergyBuildAdjMod`): factory / upgrade / silo energy cost multiplier.
    pub energy_build_ppm: i64,
    /// `MassActive` (`MassBuildAdjMod`): factory / upgrade / silo mass cost multiplier.
    pub mass_build_ppm: i64,
    /// `EnergyMaintenance` (`EnergyMaintAdjMod`): structure energy upkeep multiplier.
    pub energy_maint_ppm: i64,
    /// `MassMaintenance` (`MassMaintAdjMod`): structure mass upkeep multiplier.
    pub mass_maint_ppm: i64,
    /// `EnergyProduction` (`EnergyProdAdjMod`): generator / hydro energy output multiplier.
    pub energy_prod_ppm: i64,
    /// `MassProduction` (`MassProdAdjMod`): extractor / fabricator mass output multiplier.
    pub mass_prod_ppm: i64,
    /// `EnergyWeapon` (`AdjEnergyMod`): weapon `EnergyRequired` cost multiplier.
    pub energy_weapon_ppm: i64,
    /// `RateOfFire`: weapon fire-cycle delay multiplier (`< ADJ_PPM` = faster firing).
    pub rof_ppm: i64,
}

impl Default for AdjState {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

impl AdjState {
    pub const NEUTRAL: Self = Self {
        energy_build_ppm: ADJ_PPM,
        mass_build_ppm: ADJ_PPM,
        energy_maint_ppm: ADJ_PPM,
        mass_maint_ppm: ADJ_PPM,
        energy_prod_ppm: ADJ_PPM,
        mass_prod_ppm: ADJ_PPM,
        energy_weapon_ppm: ADJ_PPM,
        rof_ppm: ADJ_PPM,
    };

    pub const fn is_neutral(&self) -> bool {
        self.energy_build_ppm == ADJ_PPM
            && self.mass_build_ppm == ADJ_PPM
            && self.energy_maint_ppm == ADJ_PPM
            && self.mass_maint_ppm == ADJ_PPM
            && self.energy_prod_ppm == ADJ_PPM
            && self.mass_prod_ppm == ADJ_PPM
            && self.energy_weapon_ppm == ADJ_PPM
            && self.rof_ppm == ADJ_PPM
    }

    pub const fn get(&self, affect: AdjAffect) -> i64 {
        match affect {
            AdjAffect::EnergyActive => self.energy_build_ppm,
            AdjAffect::MassActive => self.mass_build_ppm,
            AdjAffect::EnergyMaintenance => self.energy_maint_ppm,
            AdjAffect::MassMaintenance => self.mass_maint_ppm,
            AdjAffect::EnergyProduction => self.energy_prod_ppm,
            AdjAffect::MassProduction => self.mass_prod_ppm,
            AdjAffect::EnergyWeapon => self.energy_weapon_ppm,
            AdjAffect::RateOfFire => self.rof_ppm,
        }
    }

    fn set(&mut self, affect: AdjAffect, val: i64) {
        match affect {
            AdjAffect::EnergyActive => self.energy_build_ppm = val,
            AdjAffect::MassActive => self.mass_build_ppm = val,
            AdjAffect::EnergyMaintenance => self.energy_maint_ppm = val,
            AdjAffect::MassMaintenance => self.mass_maint_ppm = val,
            AdjAffect::EnergyProduction => self.energy_prod_ppm = val,
            AdjAffect::MassProduction => self.mass_prod_ppm = val,
            AdjAffect::EnergyWeapon => self.energy_weapon_ppm = val,
            AdjAffect::RateOfFire => self.rof_ppm = val,
        }
    }

    /// Scales a positive production rate (milli/tick) by `ppm`, rounding half up.
    pub const fn scale_prod(base: i64, ppm: i64) -> i64 {
        if base <= 0 {
            return base;
        }
        let p = if ppm < 0 { 0 } else { ppm };
        ((base as i128 * p as i128 + (ADJ_PPM as i128) / 2) / ADJ_PPM as i128) as i64
    }

    /// Scales a positive per-tick build/silo step cost (milli/tick) by `ppm` (floored at 1 milli
    /// when `base > 0` so builds can never become completely free on huge discounts).
    pub const fn scale_build_step(base: i64, ppm: i64) -> i64 {
        if base <= 0 {
            return 0;
        }
        let p = if ppm < 0 { 0 } else { ppm };
        let scaled = ((base as i128 * p as i128 + (ADJ_PPM as i128) / 2) / ADJ_PPM as i128) as i64;
        if scaled < 1 { 1 } else { scaled }
    }

    /// Scales a positive maintenance upkeep (milli/tick) by `ppm` (floored at 0, `Unit.lua:742-743`).
    pub const fn scale_maint(base: i64, ppm: i64) -> i64 {
        if base <= 0 {
            return 0;
        }
        let p = if ppm < 0 { 0 } else { ppm };
        ((base as i128 * p as i128 + (ADJ_PPM as i128) / 2) / ADJ_PPM as i128) as i64
    }

    /// Scales weapon `EnergyRequired` (milli) by `ppm` (floored at 0, `defaultweapons.lua:154`).
    pub const fn scale_weapon_energy(base: i64, ppm: i64) -> i64 {
        if base <= 0 {
            return 0;
        }
        let p = if ppm < 0 { 0 } else { ppm };
        ((base as i128 * p as i128 + (ADJ_PPM as i128) / 2) / ADJ_PPM as i128) as i64
    }

    /// Effective rate-of-fire delay multiplier, safely clamped above zero.
    pub const fn effective_rof_ppm(&self) -> i64 {
        if self.rof_ppm < MIN_ROF_PPM { MIN_ROF_PPM } else { self.rof_ppm }
    }

    /// Mix non-neutral adjacency state into the FNV-1a64 sim state hash.
    pub fn mix_hash(&self, mix: &mut impl FnMut(&[u8])) {
        if self.is_neutral() {
            return;
        }
        mix(b"ADJ1");
        for v in [
            self.energy_build_ppm,
            self.mass_build_ppm,
            self.energy_maint_ppm,
            self.mass_maint_ppm,
            self.energy_prod_ppm,
            self.mass_prod_ppm,
            self.energy_weapon_ppm,
            self.rof_ppm,
        ] {
            mix(&v.to_le_bytes());
        }
    }
}

impl AdjacencyTable {
    /// Loads FA's `lua/sim/AdjacencyBuffs.lua` from `gamedata/lua.scd` inside `game_dir`.
    /// Falls back to [`Self::fa_fallback`] when the install or archive is absent.
    pub fn load_from_game_dir(game_dir: &Path) -> Self {
        let lua_scd = scd::gamedata_dir(game_dir).join("lua.scd");
        if let Ok((_, bytes)) = scd::read_scd_file_ci(&lua_scd, "lua/sim/AdjacencyBuffs.lua") {
            let text = String::from_utf8_lossy(&bytes);
            if let Ok(mut table) = Self::parse_lua(&text)
                && !table.sets.is_empty()
            {
                table.loaded_from_fa = true;
                return table;
            }
        }
        Self::fa_fallback()
    }

    /// Parses FA's `lua/sim/AdjacencyBuffs.lua` text (buff set tables + `BuffBlueprint { ... }` blocks).
    pub fn parse_lua(text: &str) -> Result<Self, String> {
        let mut p = LuaAdjParser { bytes: text.as_bytes(), pos: 0 };
        p.parse()
    }

    /// Buff definitions active when `giver` touches `receiver`.
    pub fn matching_buffs<'a>(&'a self, giver: &UnitType, receiver: &UnitType) -> Vec<&'a AdjBuffDef> {
        let Some(set_name) = giver.ext.adjacency.as_deref() else {
            return Vec::new();
        };
        let Some(names) = self.sets.get(set_name) else {
            return Vec::new();
        };
        names.iter().filter_map(|n| self.buffs.get(n)).filter(|def| def.matches_receiver(receiver)).collect()
    }

    /// Concrete effects that a single touching `giver` grants to `receiver`.
    pub fn pair_effects(&self, giver: &UnitType, receiver: &UnitType) -> Vec<AdjPairEffect> {
        let mut totals: BTreeMap<AdjAffect, i64> = BTreeMap::new();
        for def in self.matching_buffs(giver, receiver) {
            for m in &def.mods {
                let delta = ((ADJ_PPM + m.add_ppm) as i128 * m.mult_ppm as i128 / ADJ_PPM as i128) as i64 - ADJ_PPM;
                if delta != 0 {
                    *totals.entry(m.affect).or_insert(0) += delta;
                }
            }
        }
        totals
            .into_iter()
            .filter(|&(_, d)| d != 0)
            .map(|(affect, delta_ppm)| AdjPairEffect { affect, delta_ppm })
            .collect()
    }

    /// Computes a receiver's full [`AdjState`] from all touching same-army completed `givers`
    /// (in ascending `UnitId` order), following FA's `Buff.lua` `ApplyBuff` + `BuffCalculate`.
    pub fn compute_state(&self, receiver: &UnitType, givers: &[&UnitType]) -> AdjState {
        // Track applied buffs per BuffType for Replace / Ignore / Stack semantics (`Buff.lua:61-91`).
        let mut by_type: BTreeMap<&str, Vec<&AdjBuffDef>> = BTreeMap::new();
        for &giver in givers {
            for def in self.matching_buffs(giver, receiver) {
                let list = by_type.entry(def.buff_type.as_str()).or_default();
                match def.stacks {
                    BuffStacks::Ignore if !list.is_empty() => {}
                    BuffStacks::Replace => {
                        list.clear();
                        list.push(def);
                    }
                    BuffStacks::Stack | BuffStacks::Ignore => {
                        list.push(def);
                    }
                }
            }
        }
        if by_type.is_empty() {
            return AdjState::NEUTRAL;
        }
        let mut out = AdjState::NEUTRAL;
        for affect in AdjAffect::ALL {
            let mut adds: i64 = 0;
            let mut mult: i128 = ADJ_PPM as i128;
            let mut ceil: Option<i64> = None;
            let mut floor: Option<i64> = None;
            let mut any = false;
            for defs in by_type.values() {
                for def in defs {
                    for m in &def.mods {
                        if m.affect != affect {
                            continue;
                        }
                        any = true;
                        adds += m.add_ppm;
                        if m.mult_ppm != ADJ_PPM {
                            mult = (mult * m.mult_ppm as i128 + (ADJ_PPM as i128) / 2) / ADJ_PPM as i128;
                        }
                        if let Some(c) = m.ceil_ppm {
                            ceil = Some(ceil.map_or(c, |x| x.max(c)));
                        }
                        if let Some(f) = m.floor_ppm {
                            floor = Some(floor.map_or(f, |x| x.min(f)));
                        }
                    }
                }
            }
            if any {
                let mut v = ((ADJ_PPM + adds) as i128 * mult / ADJ_PPM as i128) as i64;
                if let Some(f) = floor {
                    v = v.max(f);
                }
                if let Some(c) = ceil {
                    v = v.min(c);
                }
                out.set(affect, v);
            }
        }
        out
    }

    /// Documented fallback table matching stock FA `lua/sim/AdjacencyBuffs.lua` for tests and
    /// environments without an installed FA `gamedata/lua.scd`.
    pub fn fa_fallback() -> Self {
        let mut sets: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut buffs: BTreeMap<String, AdjBuffDef> = BTreeMap::new();

        let mut add_buff =
            |name: &str, buff_type: &str, cat: &str, check: AdjCheck, affect: AdjAffect, add_ppm: i64| {
                buffs.insert(
                    name.to_string(),
                    AdjBuffDef {
                        name: name.to_string(),
                        buff_type: buff_type.to_string(),
                        stacks: BuffStacks::Stack,
                        categories: parse_category_expr(cat),
                        check,
                        mods: vec![AdjMod { affect, add_ppm, mult_ppm: ADJ_PPM, ceil_ppm: None, floor_ppm: None }],
                    },
                );
            };

        let sizes = ["Size4", "Size8", "Size12", "Size16", "Size20"];
        let cats = ["STRUCTURE SIZE4", "STRUCTURE SIZE8", "STRUCTURE SIZE12", "STRUCTURE SIZE16", "STRUCTURE SIZE20"];

        // T1 Power Generator (lua/sim/AdjacencyBuffs.lua:14-409)
        let t1_build = [-62_500, -31_250, -20_833, -15_625, -12_500];
        let t1_wep = [-25_000, -12_500, -8_333, -6_250, -5_000];
        let mut t1_pgen_set = Vec::new();
        for i in 0..5 {
            let n = format!("T1PowerEnergyBuildBonus{}", sizes[i]);
            add_buff(&n, "ENERGYBUILDBONUS", cats[i], AdjCheck::EnergyBuild, AdjAffect::EnergyActive, t1_build[i]);
            t1_pgen_set.push(n);
        }
        for i in 0..5 {
            let n = format!("T1PowerEnergyWeaponBonus{}", sizes[i]);
            add_buff(&n, "ENERGYWEAPONBONUS", cats[i], AdjCheck::EnergyWeapon, AdjAffect::EnergyWeapon, t1_wep[i]);
            t1_pgen_set.push(n);
        }
        for i in 0..5 {
            let n = format!("T1PowerEnergyMaintenanceBonus{}", sizes[i]);
            add_buff(
                &n,
                "ENERGYMAINTENANCEBONUS",
                cats[i],
                AdjCheck::EnergyMaintenance,
                AdjAffect::EnergyMaintenance,
                t1_build[i],
            );
            t1_pgen_set.push(n);
        }
        add_buff(
            "T1PowerRateOfFireBonusSize4",
            "RATEOFFIREADJACENCY",
            "STRUCTURE SIZE4 ARTILLERY",
            AdjCheck::RateOfFire,
            AdjAffect::RateOfFire,
            -25_000,
        );
        t1_pgen_set.push("T1PowerRateOfFireBonusSize4".into());
        for i in 1..5 {
            let n = format!("T1PowerRateOfFireBonus{}", sizes[i]);
            add_buff(&n, "RATEOFFIREADJACENCY", cats[i], AdjCheck::RateOfFire, AdjAffect::RateOfFire, t1_wep[i]);
        }
        sets.insert("T1PowerGeneratorAdjacencyBuffs".into(), t1_pgen_set);

        // T2 Power Generator & Hydrocarbon (lua/sim/AdjacencyBuffs.lua:417-837)
        // Note: L537 T2PowerEnergyBuildBonusSize20 is literally -0.0125 in stock FA.
        let t2_build = [-125_000, -125_000, -125_000, -125_000, -12_500];
        let t2_maint = [-125_000; 5];
        let t2_wep = [-50_000; 5];
        let mut t2_pgen_set = Vec::new();
        for i in 0..5 {
            let n = format!("T2PowerEnergyBuildBonus{}", sizes[i]);
            add_buff(&n, "ENERGYBUILDBONUS", cats[i], AdjCheck::EnergyBuild, AdjAffect::EnergyActive, t2_build[i]);
            t2_pgen_set.push(n);
        }
        for i in 0..5 {
            let n = format!("T2PowerEnergyWeaponBonus{}", sizes[i]);
            add_buff(&n, "ENERGYWEAPONBONUS", cats[i], AdjCheck::EnergyWeapon, AdjAffect::EnergyWeapon, t2_wep[i]);
            t2_pgen_set.push(n);
        }
        for i in 0..5 {
            let n = format!("T2PowerEnergyMaintenanceBonus{}", sizes[i]);
            add_buff(
                &n,
                "ENERGYMAINTENANCEBONUS",
                cats[i],
                AdjCheck::EnergyMaintenance,
                AdjAffect::EnergyMaintenance,
                t2_maint[i],
            );
            t2_pgen_set.push(n);
        }
        add_buff(
            "T2PowerRateOfFireBonusSize4",
            "RATEOFFIREADJACENCY",
            "STRUCTURE SIZE4 ARTILLERY",
            AdjCheck::RateOfFire,
            AdjAffect::RateOfFire,
            -50_000,
        );
        t2_pgen_set.push("T2PowerRateOfFireBonusSize4".into());
        for i in 1..5 {
            let n = format!("T2PowerRateOfFireBonus{}", sizes[i]);
            add_buff(&n, "RATEOFFIREADJACENCY", cats[i], AdjCheck::RateOfFire, AdjAffect::RateOfFire, -50_000);
        }
        sets.insert("HydrocarbonAdjacencyBuffs".into(), t2_pgen_set.clone());
        sets.insert("T2PowerGeneratorAdjacencyBuffs".into(), t2_pgen_set);

        // T3 Power Generator (lua/sim/AdjacencyBuffs.lua:845-1241)
        let mut t3_pgen_set = Vec::new();
        for i in 0..5 {
            let n = format!("T3PowerEnergyBuildBonus{}", sizes[i]);
            add_buff(&n, "ENERGYBUILDBONUS", cats[i], AdjCheck::EnergyBuild, AdjAffect::EnergyActive, -187_500);
            t3_pgen_set.push(n);
        }
        for i in 0..5 {
            let n = format!("T3PowerEnergyWeaponBonus{}", sizes[i]);
            add_buff(&n, "ENERGYWEAPONBONUS", cats[i], AdjCheck::EnergyWeapon, AdjAffect::EnergyWeapon, -75_000);
            t3_pgen_set.push(n);
        }
        for i in 0..5 {
            let n = format!("T3PowerEnergyMaintenanceBonus{}", sizes[i]);
            add_buff(
                &n,
                "ENERGYMAINTENANCEBONUS",
                cats[i],
                AdjCheck::EnergyMaintenance,
                AdjAffect::EnergyMaintenance,
                -187_500,
            );
            t3_pgen_set.push(n);
        }
        add_buff(
            "T3PowerRateOfFireBonusSize4",
            "RATEOFFIREADJACENCY",
            "STRUCTURE SIZE4 ARTILLERY",
            AdjCheck::RateOfFire,
            AdjAffect::RateOfFire,
            -75_000,
        );
        t3_pgen_set.push("T3PowerRateOfFireBonusSize4".into());
        for i in 1..5 {
            let n = format!("T3PowerRateOfFireBonus{}", sizes[i]);
            add_buff(&n, "RATEOFFIREADJACENCY", cats[i], AdjCheck::RateOfFire, AdjAffect::RateOfFire, -75_000);
        }
        sets.insert("T3PowerGeneratorAdjacencyBuffs".into(), t3_pgen_set);

        // Mass Extractors T1 / T2 / T3 & Mass Fabricators T1 / T3 (L1248-1790)
        for (set_name, prefix, vals) in [
            ("T1MassExtractorAdjacencyBuffs", "T1MEXMassBuildBonus", [-100_000, -50_000, -33_333, -25_000, -20_000]),
            ("T2MassExtractorAdjacencyBuffs", "T2MEXMassBuildBonus", [-150_000, -75_000, -50_000, -37_500, -30_000]),
            ("T3MassExtractorAdjacencyBuffs", "T3MEXMassBuildBonus", [-200_000, -100_000, -66_667, -50_000, -40_000]),
            (
                "T1MassFabricatorAdjacencyBuffs",
                "T1FabricatorMassBuildBonus",
                [-25_000, -12_500, -8_333, -6_250, -5_000],
            ),
            ("T3MassFabricatorAdjacencyBuffs", "T3FabricatorMassBuildBonus", [-75_000; 5]),
        ] {
            let mut list = Vec::new();
            for i in 0..5 {
                let n = format!("{prefix}{}", sizes[i]);
                add_buff(&n, "MASSBUILDBONUS", cats[i], AdjCheck::MassBuild, AdjAffect::MassActive, vals[i]);
                list.push(n);
            }
            sets.insert(set_name.into(), list);
        }

        // Energy Storage & Mass Storage (L1796-2006). Stock FA tags both storage buffs
        // `BuffType = 'MASSBUILDBONUS'` (copy-paste in the original file); kept verbatim — all
        // adjacency buffs stack `ALWAYS`, so the buff type never changes the result.
        let stor_vals = [125_000, 62_500, 41_667, 31_250, 25_000];
        let mut es_set = Vec::new();
        let mut ms_set = Vec::new();
        for i in 0..5 {
            let en = format!("T1EnergyStorageEnergyProductionBonus{}", sizes[i]);
            add_buff(
                &en,
                "MASSBUILDBONUS",
                cats[i],
                AdjCheck::EnergyProduction,
                AdjAffect::EnergyProduction,
                stor_vals[i],
            );
            es_set.push(en);
            let mn = format!("T1MassStorageMassProductionBonus{}", sizes[i]);
            add_buff(&mn, "MASSBUILDBONUS", cats[i], AdjCheck::MassProduction, AdjAffect::MassProduction, stor_vals[i]);
            ms_set.push(mn);
        }
        sets.insert("T1EnergyStorageAdjacencyBuffs".into(), es_set);
        sets.insert("T1MassStorageAdjacencyBuffs".into(), ms_set);

        Self { sets, buffs, loaded_from_fa: false }
    }
}

/// Parses an FA `EntityCategory` expression (space = AND, comma = OR) into clauses.
pub fn parse_category_expr(expr: &str) -> Vec<Vec<String>> {
    expr.split(',')
        .map(|clause| {
            clause
                .split_whitespace()
                .map(|tok| tok.trim().to_ascii_uppercase())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|c| !c.is_empty())
        .collect()
}

// ---------------------------------------------------------------------------
// Parser for FA `lua/sim/AdjacencyBuffs.lua`
// ---------------------------------------------------------------------------

struct LuaAdjParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> LuaAdjParser<'a> {
    fn err(&self, msg: &str) -> String {
        format!("AdjacencyBuffs.lua: {msg} at byte {}", self.pos)
    }

    fn skip_ws(&mut self) {
        loop {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.bytes[self.pos..].starts_with(b"--[[") {
                self.pos += 4;
                while self.pos + 1 < self.bytes.len()
                    && !(self.bytes[self.pos] == b']' && self.bytes[self.pos + 1] == b']')
                {
                    self.pos += 1;
                }
                self.pos = (self.pos + 2).min(self.bytes.len());
            } else if self.bytes[self.pos..].starts_with(b"--") || self.bytes.get(self.pos) == Some(&b'#') {
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_ident(&mut self) -> Result<String, String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_alphanumeric() || self.bytes[self.pos] == b'_')
        {
            self.pos += 1;
        }
        if start == self.pos {
            return Err(self.err("expected identifier"));
        }
        Ok(String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned())
    }

    fn parse_dotted_ident(&mut self) -> Result<String, String> {
        let mut s = self.parse_ident()?;
        while self.peek() == Some(b'.') {
            self.pos += 1;
            s.push('.');
            s.push_str(&self.parse_ident()?);
        }
        Ok(s)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        let quote = self.peek().ok_or_else(|| self.err("unterminated string"))?;
        self.pos += 1;
        let mut out = Vec::new();
        while self.pos < self.bytes.len() {
            let c = self.bytes[self.pos];
            self.pos += 1;
            if c == quote {
                return Ok(String::from_utf8_lossy(&out).into_owned());
            }
            if c == b'\\' && self.pos < self.bytes.len() {
                let e = self.bytes[self.pos];
                self.pos += 1;
                out.push(e);
            } else {
                out.push(c);
            }
        }
        Err(self.err("unterminated string"))
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        self.skip_ws();
        let start = self.pos;
        if matches!(self.bytes.get(self.pos), Some(b'-' | b'+')) {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_digit()
                || self.bytes[self.pos] == b'.'
                || self.bytes[self.pos] == b'e'
                || self.bytes[self.pos] == b'E'
                || (matches!(self.bytes[self.pos], b'-' | b'+')
                    && matches!(self.bytes.get(self.pos.wrapping_sub(1)), Some(b'e' | b'E'))))
        {
            self.pos += 1;
        }
        let text = String::from_utf8_lossy(&self.bytes[start..self.pos]);
        text.parse::<f64>().map_err(|_| self.err(&format!("bad number '{text}'")))
    }

    fn skip_line(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
            self.pos += 1;
        }
    }

    fn skip_balanced_braces(&mut self) -> Result<(), String> {
        if self.peek() != Some(b'{') {
            return Err(self.err("expected '{'"));
        }
        self.pos += 1;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() && depth > 0 {
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b'{') => {
                    depth += 1;
                    self.pos += 1;
                }
                Some(b'}') => {
                    depth -= 1;
                    self.pos += 1;
                }
                Some(b'\'') | Some(b'"') => {
                    let _ = self.parse_string()?;
                }
                Some(_) => {
                    self.pos += 1;
                }
                None => return Err(self.err("unterminated '{'")),
            }
        }
        Ok(())
    }

    fn parse_string_list_table(&mut self) -> Result<Vec<String>, String> {
        if self.peek() != Some(b'{') {
            return Err(self.err("expected '{' for buff list"));
        }
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(items);
                }
                Some(b'\'') | Some(b'"') => {
                    items.push(self.parse_string()?);
                    if matches!(self.peek(), Some(b',' | b';')) {
                        self.pos += 1;
                    }
                }
                None => return Err(self.err("unterminated buff list")),
                other => return Err(self.err(&format!("unexpected {:?} in buff list", other.map(|b| b as char)))),
            }
        }
    }

    fn parse_affects_table(&mut self) -> Result<Vec<AdjMod>, String> {
        if self.peek() != Some(b'{') {
            return Err(self.err("expected '{' for Affects"));
        }
        self.pos += 1;
        let mut mods: Vec<AdjMod> = Vec::new();
        loop {
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    mods.sort_by_key(|m| m.affect);
                    return Ok(mods);
                }
                None => return Err(self.err("unterminated Affects")),
                _ => {}
            }
            let key = self.parse_ident()?;
            if self.peek() != Some(b'=') {
                return Err(self.err("expected '=' after affect key"));
            }
            self.pos += 1;
            if self.peek() != Some(b'{') {
                return Err(self.err("expected '{' for affect body"));
            }
            self.pos += 1;
            let mut add_ppm = 0i64;
            let mut mult_ppm = ADJ_PPM;
            let mut ceil_ppm = None;
            let mut floor_ppm = None;
            loop {
                match self.peek() {
                    Some(b'}') => {
                        self.pos += 1;
                        break;
                    }
                    None => return Err(self.err("unterminated affect entry")),
                    _ => {}
                }
                let field = self.parse_ident()?;
                if self.peek() != Some(b'=') {
                    return Err(self.err("expected '=' in affect entry"));
                }
                self.pos += 1;
                let ppm = |n: f64| (n * ADJ_PPM as f64).round() as i64;
                match field.as_str() {
                    "Add" => add_ppm = ppm(self.parse_number()?),
                    "Mult" => mult_ppm = ppm(self.parse_number()?),
                    "Ceil" => ceil_ppm = Some(ppm(self.parse_number()?)),
                    "Floor" => floor_ppm = Some(ppm(self.parse_number()?)),
                    _ => {
                        self.skip_value()?;
                    }
                }
                if matches!(self.peek(), Some(b',' | b';')) {
                    self.pos += 1;
                }
            }
            if let Some(affect) = AdjAffect::parse(&key) {
                mods.push(AdjMod { affect, add_ppm, mult_ppm, ceil_ppm, floor_ppm });
            }
            if matches!(self.peek(), Some(b',' | b';')) {
                self.pos += 1;
            }
        }
    }

    fn skip_value(&mut self) -> Result<(), String> {
        match self.peek() {
            Some(b'{') => self.skip_balanced_braces(),
            Some(b'\'') | Some(b'"') => self.parse_string().map(|_| ()),
            Some(b'-' | b'+') => self.parse_number().map(|_| ()),
            Some(c) if c.is_ascii_digit() || c == b'.' => self.parse_number().map(|_| ()),
            Some(c) if c.is_ascii_alphabetic() || c == b'_' => {
                let _ = self.parse_dotted_ident()?;
                if self.peek() == Some(b'{') {
                    self.skip_balanced_braces()?;
                }
                Ok(())
            }
            other => Err(self.err(&format!("unexpected token {:?}", other.map(|b| b as char)))),
        }
    }

    fn parse_buff_blueprint(&mut self) -> Result<AdjBuffDef, String> {
        if self.peek() != Some(b'{') {
            return Err(self.err("expected '{' after BuffBlueprint"));
        }
        self.pos += 1;
        let mut name = String::new();
        let mut buff_type = String::new();
        let mut stacks = BuffStacks::Replace;
        let mut categories = Vec::new();
        let mut check = AdjCheck::None;
        let mut mods: Vec<AdjMod> = Vec::new();
        loop {
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                None => return Err(self.err("unterminated BuffBlueprint")),
                _ => {}
            }
            let key = self.parse_ident()?;
            if self.peek() != Some(b'=') {
                return Err(self.err(&format!("expected '=' after '{key}'")));
            }
            self.pos += 1;
            match key.as_str() {
                "Name" => name = self.parse_string()?,
                "BuffType" => buff_type = self.parse_string()?,
                "Stacks" => {
                    let s = self.parse_string()?;
                    stacks = match s.to_ascii_uppercase().as_str() {
                        "ALWAYS" | "STACKS" => BuffStacks::Stack,
                        "IGNORE" => BuffStacks::Ignore,
                        _ => BuffStacks::Replace,
                    };
                }
                "EntityCategory" => categories = parse_category_expr(&self.parse_string()?),
                "BuffCheckFunction" => {
                    let sym = self.parse_dotted_ident()?;
                    check = AdjCheck::parse(&sym);
                }
                "Affects" => mods = self.parse_affects_table()?,
                _ => self.skip_value()?,
            }
            if matches!(self.peek(), Some(b',' | b';')) {
                self.pos += 1;
            }
        }
        if name.is_empty() {
            return Err(self.err("BuffBlueprint missing Name"));
        }
        if buff_type.is_empty() {
            buff_type = name.clone();
        }
        Ok(AdjBuffDef { name, buff_type, stacks, categories, check, mods })
    }

    fn parse(&mut self) -> Result<AdjacencyTable, String> {
        let mut sets = BTreeMap::new();
        let mut buffs = BTreeMap::new();
        while let Some(c) = self.peek() {
            if !(c.is_ascii_alphabetic() || c == b'_') {
                self.skip_line();
                continue;
            }
            let ident = self.parse_ident()?;
            if ident == "local" {
                self.skip_line();
            } else if ident == "BuffBlueprint" {
                let def = self.parse_buff_blueprint()?;
                buffs.insert(def.name.clone(), def);
            } else if self.peek() == Some(b'=') {
                self.pos += 1;
                if self.peek() == Some(b'{') {
                    let items = self.parse_string_list_table()?;
                    sets.insert(ident, items);
                } else {
                    self.skip_line();
                }
            } else {
                self.skip_line();
            }
        }
        Ok(AdjacencyTable { sets, buffs, loaded_from_fa: false })
    }
}

// ---------------------------------------------------------------------------
// Ring-anchor pairing & UI / preview queries
// ---------------------------------------------------------------------------

/// Whether hovering `anchor` while placing `build` activates snappy flush ring adjacency slots.
///
/// Driven by `table` (`AdjacencyTable`) so every FA-rewarded ring pair works (storages around
/// mex / fabricator / pgen / hydro, pgens around mex / fabricator / shield / radar / stealth /
/// artillery / silo, fabricators around pgen / hydro / silo). Factories are deliberately never
/// click-ring anchors so a stray click on a factory never queues a ring of generators.
pub fn is_adjacency_pair_in(table: &AdjacencyTable, anchor: &UnitType, build: &UnitType) -> bool {
    if !anchor.role.is_structure() || !build.role.is_structure() {
        return false;
    }
    if anchor.role.is_factory() {
        return false;
    }
    if !table.pair_effects(build, anchor).is_empty() {
        return true;
    }
    // Keep Phase 60's fabricators-around-pgen/hydro ring gesture (anchor buffs build's upkeep).
    let anchor_pgen = (anchor.role == Role::Generator && !anchor.is_fabricator()) || anchor.role == Role::Hydro;
    anchor_pgen && build.is_fabricator() && !table.pair_effects(anchor, build).is_empty()
}

/// Every live same-army structure touching `id` that exchanges at least one adjacency bonus with it
/// (both incoming bonuses received by `id` and outgoing bonuses granted by `id`), in ascending
/// neighbour `UnitId` order.
pub fn unit_adjacency_links(world: &Skirmish, id: UnitId) -> Vec<AdjLink> {
    let Some(me) = world.unit(id) else {
        return Vec::new();
    };
    if !me.alive || !me.role.is_structure() || me.carried_by.is_some() {
        return Vec::new();
    }
    let Some(my_t) = world.catalog().get(&me.type_id) else {
        return Vec::new();
    };
    let my_box = me.footprint_box();
    let table = &world.catalog().adjacency;
    let mut out = Vec::new();
    for other in world.units() {
        if other.id == id
            || !other.alive
            || other.army != me.army
            || !other.role.is_structure()
            || other.carried_by.is_some()
        {
            continue;
        }
        if !my_box.touches_edge(&other.footprint_box()) {
            continue;
        }
        let Some(ot) = world.catalog().get(&other.type_id) else {
            continue;
        };
        let mut inc = table.pair_effects(ot, my_t);
        let mut outg = table.pair_effects(my_t, ot);
        // Phase 126: Lattice Core (Generator) <-> live NetworkNode extra energy production link.
        if world.fields().is_some()
            && let Some(rule) = world.field_rule(me.army)
            && rule.node_adj_energy_pct > 0
        {
            let delta = rule.node_adj_energy_pct * 10_000;
            if me.role == Role::Generator
                && me.eco[1] > 0
                && other.role == Role::NetworkNode
                && super::fields::field_radius_of(ot, other) > 0
            {
                inc.push(AdjPairEffect { affect: AdjAffect::EnergyProduction, delta_ppm: delta });
            }
            if other.role == Role::Generator
                && other.eco[1] > 0
                && me.role == Role::NetworkNode
                && super::fields::field_radius_of(my_t, me) > 0
            {
                outg.push(AdjPairEffect { affect: AdjAffect::EnergyProduction, delta_ppm: delta });
            }
        }
        if !inc.is_empty() {
            out.push(AdjLink {
                neighbour_id: other.id,
                neighbour_type: other.type_id.clone(),
                incoming: true,
                effects: inc,
            });
        }
        if !outg.is_empty() {
            out.push(AdjLink {
                neighbour_id: other.id,
                neighbour_type: other.type_id.clone(),
                incoming: false,
                effects: outg,
            });
        }
    }
    out
}

/// Adjacency links a candidate structure of `btype` placed by `army` at `pos` would establish
/// with existing completed same-army structures (both bonuses received and bonuses granted).
pub fn preview_adjacency_links(world: &Skirmish, army: ArmyId, btype: &str, pos: (i64, i64)) -> Vec<AdjLink> {
    let Some(bt) = world.catalog().get(btype) else {
        return Vec::new();
    };
    if !bt.role.is_structure() {
        return Vec::new();
    }
    let cand_box = RectBox::from_center(pos.0, pos.1, bt.box_half());
    let table = &world.catalog().adjacency;
    let mut out = Vec::new();
    for other in world.units() {
        if !other.alive || other.army != army || !other.role.is_structure() || other.carried_by.is_some() {
            continue;
        }
        if !cand_box.touches_edge(&other.footprint_box()) {
            continue;
        }
        let Some(ot) = world.catalog().get(&other.type_id) else {
            continue;
        };
        let mut inc = table.pair_effects(ot, bt);
        let mut outg = table.pair_effects(bt, ot);
        if world.fields().is_some()
            && let Some(rule) = world.field_rule(army)
            && rule.node_adj_energy_pct > 0
        {
            let delta = rule.node_adj_energy_pct * 10_000;
            if bt.role == Role::Generator
                && bt.energy_per_tick > 0
                && other.role == Role::NetworkNode
                && super::fields::field_radius_of(ot, other) > 0
            {
                inc.push(AdjPairEffect { affect: AdjAffect::EnergyProduction, delta_ppm: delta });
            }
            if other.role == Role::Generator
                && other.eco[1] > 0
                && bt.role == Role::NetworkNode
                && bt.ext.layer.field.field_radius > 0
            {
                outg.push(AdjPairEffect { affect: AdjAffect::EnergyProduction, delta_ppm: delta });
            }
        }
        if !inc.is_empty() {
            out.push(AdjLink {
                neighbour_id: other.id,
                neighbour_type: other.type_id.clone(),
                incoming: true,
                effects: inc,
            });
        }
        if !outg.is_empty() {
            out.push(AdjLink {
                neighbour_id: other.id,
                neighbour_type: other.type_id.clone(),
                incoming: false,
                effects: outg,
            });
        }
    }
    out
}

/// Phase 145: one touching same-army structure pair where `giver` grants `effects` to
/// `receiver` (render / UI only; the sim keeps its own sweep in `recompute_adjacency`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdjPair {
    pub giver: UnitId,
    pub receiver: UnitId,
    pub effects: Vec<AdjPairEffect>,
}

/// Phase 145: every live giver → receiver adjacency pair in the world (FA table only, both
/// directions reported separately), sorted by `(receiver, giver)`. Uses the same contact rule
/// as the sim (`RectBox::touches_edge` on the structure boxes, same army) with a sweep-line
/// over box left edges, so it stays cheap with hundreds of structures.
pub fn adjacency_pairs(world: &Skirmish) -> Vec<AdjPair> {
    let mut entries: Vec<(RectBox, UnitId, ArmyId, &UnitType)> = world
        .units()
        .filter(|u| u.alive && u.role.is_structure() && u.carried_by.is_none())
        .filter_map(|u| world.catalog().get(&u.type_id).map(|t| (u.footprint_box(), u.id, u.army, t)))
        .collect();
    entries.sort_unstable_by_key(|&(r, id, _, _)| (r.x0, id));
    let table = &world.catalog().adjacency;
    let mut out = Vec::new();
    for i in 0..entries.len() {
        let (ra, ia, aa, ta) = entries[i];
        for &(rb, ib, ab, tb) in &entries[i + 1..] {
            if rb.x0 > ra.x1 {
                break;
            }
            if aa != ab || !ra.touches_edge(&rb) {
                continue;
            }
            for (giver, gt, receiver, rt) in [(ia, ta, ib, tb), (ib, tb, ia, ta)] {
                let effects = table.pair_effects(gt, rt);
                if !effects.is_empty() {
                    out.push(AdjPair { giver, receiver, effects });
                }
            }
        }
    }
    out.sort_unstable_by_key(|p| (p.receiver, p.giver));
    out
}

/// Phase 145: true when a structure of type `a` and one of type `b` would exchange at least
/// one FA adjacency bonus in either direction (factories included — unlike
/// [`is_adjacency_pair_in`], which only picks click-ring anchors).
pub fn exchanges_adjacency(table: &AdjacencyTable, a: &UnitType, b: &UnitType) -> bool {
    a.role.is_structure()
        && b.role.is_structure()
        && (!table.pair_effects(a, b).is_empty() || !table.pair_effects(b, a).is_empty())
}
