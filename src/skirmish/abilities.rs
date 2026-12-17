//! Phase 89: data-driven unit abilities.
//!
//! Everything a unit can gain from its blueprint or from an ACU/SCU enhancement is described
//! by data here, so mods add abilities with blueprints alone:
//!
//! * **Buffs** — FA `BuffBlueprint { Name, BuffType, Stacks, Duration, Affects = { X = { Add,
//!   Mult, Ceil, Floor } } }` with FA's `BuffCalculate` rule `(base + ΣAdd) × ΠMult`, clamped to
//!   the lowest `Floor` / highest `Ceil`. Modelled affects: [`BuffAffect`]. farust extension: an
//!   affect may carry `Weapons = { 'Label', .. }` to touch only those weapons (FA applies weapon
//!   affects to every weapon).
//! * **Auras** — periodic area buffs (FA Seraphim Restoration Field; any mod aura): radius,
//!   period, category filter, own army or allies, buffs.
//! * **Shields** — every `Shield*` parameter of the blueprint (max health, size, regen,
//!   `ShieldRegenStartTime`, `ShieldRechargeTime`, `ShieldEnergyDrainRechargeTime`, personal
//!   vs. bubble, `PassOverkillDamage`).
//! * **Teleport** — `Economy.Teleport{Energy,Mass,Time}Mod` costs (FA `InitiateTeleportThread`),
//!   granted by `General.CommandCaps.RULEUCC_Teleport` or an enhancement.
//! * **Enhancement weapons / missile launchers** — see `UnitTypeExt::enh_weapons`.
//!
//! FA itself applies most enhancement effects from per-unit Lua (`CreateEnhancement`);
//! [`fa_enhancement_buffs`] is the data translation of those scripts (the FA blueprint keys
//! `NewHealth`, `NewRegenRate`, `NewBuildRate`, `NewMaxRadius`, `NewRateOfFire`, …).

use std::sync::Arc;

use crate::blueprint::Value;
use crate::sim::{SCALE, TICK_HZ};

/// Fixed-point unit of buff multipliers (parts per million).
pub const PPM: i64 = 1_000_000;

/// Quantizes an FA float to milli-units.
fn q(v: f64) -> i64 {
    (v * SCALE as f64).round() as i64
}

/// FA seconds → sim ticks.
fn secs_to_ticks(s: f64) -> u32 {
    (s.max(0.0) * TICK_HZ as f64).round().min(u32::MAX as f64 / 2.0) as u32
}

/// One stat a buff changes (FA `Buff.lua` affect names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BuffAffect {
    MaxHealth,
    /// Health regenerated per second.
    Regen,
    /// Regen per second as a fraction of max health (replaces `Regen` while active).
    RegenPercent,
    BuildRate,
    VisionRadius,
    OmniRadius,
    RadarRadius,
    Damage,
    DamageRadius,
    MaxRadius,
    /// FA rule: new rate of fire = blueprint rate / value (a `Mult` of 0.5 doubles it).
    RateOfFire,
    MoveMult,
    EnergyProduction,
    MassProduction,
}

impl BuffAffect {
    pub const ALL: [BuffAffect; 14] = [
        BuffAffect::MaxHealth,
        BuffAffect::Regen,
        BuffAffect::RegenPercent,
        BuffAffect::BuildRate,
        BuffAffect::VisionRadius,
        BuffAffect::OmniRadius,
        BuffAffect::RadarRadius,
        BuffAffect::Damage,
        BuffAffect::DamageRadius,
        BuffAffect::MaxRadius,
        BuffAffect::RateOfFire,
        BuffAffect::MoveMult,
        BuffAffect::EnergyProduction,
        BuffAffect::MassProduction,
    ];

    /// FA affect key.
    pub fn key(self) -> &'static str {
        match self {
            BuffAffect::MaxHealth => "MaxHealth",
            BuffAffect::Regen => "Regen",
            BuffAffect::RegenPercent => "RegenPercent",
            BuffAffect::BuildRate => "BuildRate",
            BuffAffect::VisionRadius => "VisionRadius",
            BuffAffect::OmniRadius => "OmniRadius",
            BuffAffect::RadarRadius => "RadarRadius",
            BuffAffect::Damage => "Damage",
            BuffAffect::DamageRadius => "DamageRadius",
            BuffAffect::MaxRadius => "MaxRadius",
            BuffAffect::RateOfFire => "RateOfFire",
            BuffAffect::MoveMult => "MoveMult",
            BuffAffect::EnergyProduction => "EnergyProduction",
            BuffAffect::MassProduction => "MassProduction",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key().eq_ignore_ascii_case(s))
    }

    /// Affects that change weapons (and honour the `Weapons` filter).
    pub fn is_weapon(self) -> bool {
        matches!(self, BuffAffect::Damage | BuffAffect::DamageRadius | BuffAffect::MaxRadius | BuffAffect::RateOfFire)
    }
}

/// One `Affects` entry: `Add` (milli FA units), `Mult` (ppm), optional `Ceil` / `Floor` (milli).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuffMod {
    pub affect: BuffAffect,
    pub add: i64,
    pub mult_ppm: i64,
    pub ceil: Option<i64>,
    pub floor: Option<i64>,
    /// farust extension: only these weapon labels (empty = every weapon).
    pub weapons: Vec<String>,
}

impl BuffMod {
    pub fn add(affect: BuffAffect, add: i64) -> Self {
        Self { affect, add, mult_ppm: PPM, ceil: None, floor: None, weapons: Vec::new() }
    }

    pub fn mult(affect: BuffAffect, mult_ppm: i64) -> Self {
        Self { affect, add: 0, mult_ppm, ceil: None, floor: None, weapons: Vec::new() }
    }

    pub fn on_weapons(mut self, labels: &[String]) -> Self {
        self.weapons = labels.to_vec();
        self
    }

    /// Whether this entry applies to weapon `label` (non-weapon affects: always).
    pub fn applies_to(&self, label: &str) -> bool {
        !self.affect.is_weapon()
            || self.weapons.is_empty()
            || self.weapons.iter().any(|w| w.eq_ignore_ascii_case(label))
    }
}

/// FA `Stacks` rule for buffs of the same `BuffType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuffStacks {
    /// A new buff replaces the active one of its type (FA default for most buffs).
    #[default]
    Replace,
    /// A new buff is ignored while one of its type is active.
    Ignore,
    /// Every application adds another instance.
    Stack,
}

/// FA `BuffBlueprint` (the modelled subset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuffDef {
    pub name: String,
    /// `BuffType` (stacking key); defaults to the name.
    pub buff_type: String,
    pub stacks: BuffStacks,
    /// Lifetime in ticks; 0 = permanent (`Duration = -1`).
    pub duration_ticks: u32,
    pub mods: Vec<BuffMod>,
}

impl BuffDef {
    /// Parses a `BuffBlueprint { .. }` table (or an inline buff table without `Name`).
    pub fn from_value(fallback_name: &str, v: &Value) -> Self {
        let name = v.get_str("Name").filter(|s| !s.is_empty()).unwrap_or(fallback_name).to_string();
        let buff_type = v.get_str("BuffType").filter(|s| !s.is_empty()).unwrap_or(&name).to_string();
        let stacks = match v.get_str("Stacks").unwrap_or("REPLACE").to_ascii_uppercase().as_str() {
            "IGNORE" => BuffStacks::Ignore,
            "ALWAYS" | "STACKS" => BuffStacks::Stack,
            _ => BuffStacks::Replace,
        };
        let duration = v.get_f64("Duration").unwrap_or(-1.0);
        let duration_ticks = if duration > 0.0 { secs_to_ticks(duration).max(1) } else { 0 };
        let mut mods = Vec::new();
        if let Some(aff) = v.get("Affects") {
            for (key, a) in aff.keyed_tables() {
                let Some(affect) = BuffAffect::parse(key) else {
                    continue;
                };
                let mut weapons = a.get("Weapons").map(Value::string_list).unwrap_or_default();
                if let Some(w) = a.get_str("Weapons") {
                    weapons.extend(w.split_whitespace().map(str::to_string));
                }
                mods.push(BuffMod {
                    affect,
                    add: a.get_f64("Add").map(q).unwrap_or(0),
                    mult_ppm: a.get_f64("Mult").map(|m| (m * PPM as f64).round() as i64).unwrap_or(PPM),
                    ceil: a.get_f64("Ceil").map(q),
                    floor: a.get_f64("Floor").map(q),
                    weapons,
                });
            }
        }
        mods.sort_by_key(|m| m.affect);
        Self { name, buff_type, stacks, duration_ticks, mods }
    }
}

/// FA `BuffCalculate`: `(base + ΣAdd) × ΠMult`, then the lowest `Floor` and highest `Ceil`.
pub fn buff_calc<'a>(base: i64, mods: impl IntoIterator<Item = &'a BuffMod>) -> i64 {
    let mut adds = 0i64;
    let mut mult: i128 = PPM as i128;
    let mut ceil: Option<i64> = None;
    let mut floor: Option<i64> = None;
    let mut any = false;
    for m in mods {
        any = true;
        adds += m.add;
        mult = mult * m.mult_ppm as i128 / PPM as i128;
        if let Some(c) = m.ceil {
            ceil = Some(ceil.map_or(c, |x| x.max(c)));
        }
        if let Some(f) = m.floor {
            floor = Some(floor.map_or(f, |x| x.min(f)));
        }
    }
    if !any {
        return base;
    }
    let mut v = ((base + adds) as i128 * mult / PPM as i128) as i64;
    if let Some(f) = floor {
        v = v.max(f);
    }
    if let Some(c) = ceil {
        v = v.min(c);
    }
    v
}

/// A buff referenced by an enhancement or aura: a `BuffBlueprint` name (resolved against the
/// catalog's buff table at run time) or an inline definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuffRef {
    Named(String),
    Inline(Arc<BuffDef>),
}

/// Parses a `Buffs = { 'Name', { Affects = {..} }, .. }` list (also a single name string).
pub fn parse_buff_refs(owner: &str, v: Option<&Value>) -> Vec<BuffRef> {
    let Some(v) = v else {
        return Vec::new();
    };
    if let Value::Str(s) = v {
        return vec![BuffRef::Named(s.clone())];
    }
    let mut out: Vec<BuffRef> = v.string_list().into_iter().map(BuffRef::Named).collect();
    for (i, t) in v.table_list().into_iter().enumerate() {
        out.push(BuffRef::Inline(Arc::new(BuffDef::from_value(&format!("{owner}#{i}"), t))));
    }
    out
}

/// Periodic area buff around its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuraSpec {
    /// Milli-units.
    pub radius: i64,
    /// Ticks between two applications.
    pub period_ticks: u32,
    /// Units having any of these categories (upper-case); empty = every unit.
    pub categories: Vec<String>,
    /// Also buff allied armies (default: own army only).
    pub allies: bool,
    /// Also buff the aura's owner.
    pub include_self: bool,
    pub buffs: Vec<BuffRef>,
}

impl AuraSpec {
    /// farust aura table: `{ Radius, Period, Categories = 'A B' | {'A','B'}, Allies,
    /// IncludeSelf, Buffs = {..} }`.
    pub fn from_value(owner: &str, v: &Value) -> Option<Self> {
        let radius = q(v.get_f64("Radius")?.max(0.0));
        let mut categories: Vec<String> = v.get("Categories").map(Value::string_list).unwrap_or_default();
        if let Some(s) = v.get_str("Categories") {
            categories.extend(s.split_whitespace().map(str::to_string));
        }
        for c in &mut categories {
            *c = c.to_ascii_uppercase();
        }
        let buffs = parse_buff_refs(owner, v.get("Buffs"));
        (radius > 0 && !buffs.is_empty()).then(|| Self {
            radius,
            period_ticks: secs_to_ticks(v.get_f64("Period").unwrap_or(5.0)).max(1),
            categories,
            allies: v.get_bool("Allies").unwrap_or(false),
            include_self: v.get_bool("IncludeSelf").unwrap_or(false),
            buffs,
        })
    }

    /// `Auras = { {..}, .. }` and/or a single `Aura = {..}` of a blueprint or enhancement table.
    pub fn list_from(owner: &str, v: &Value) -> Vec<Self> {
        let mut out = Vec::new();
        if let Some(a) = v.get("Aura").and_then(|a| Self::from_value(owner, a)) {
            out.push(a);
        }
        if let Some(list) = v.get("Auras") {
            for (i, a) in list.table_list().into_iter().enumerate() {
                if let Some(a) = Self::from_value(&format!("{owner}#aura{i}"), a) {
                    out.push(a);
                }
            }
        }
        out
    }
}

/// Shield timing rules from the blueprint (FA `shield.lua`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldTiming {
    /// Down time after the shield collapsed from damage; it then comes back at full health
    /// (`ShieldRechargeTime`, FA default 5 s).
    pub recharge_ticks: u32,
    /// Down time after an energy stall; health is kept (`ShieldEnergyDrainRechargeTime`).
    pub drain_recharge_ticks: u32,
    /// Regeneration starts this long after the last hit (`ShieldRegenStartTime`).
    pub regen_start_ticks: u32,
    /// Damage beyond the shield's remaining health hits the unit (`PassOverkillDamage`);
    /// otherwise the shield swallows the whole shot, like FA.
    pub pass_overkill: bool,
}

impl Default for ShieldTiming {
    fn default() -> Self {
        Self { recharge_ticks: 50, drain_recharge_ticks: 50, regen_start_ticks: 0, pass_overkill: false }
    }
}

impl ShieldTiming {
    pub fn from_value(t: &Value) -> Self {
        Self {
            recharge_ticks: secs_to_ticks(t.get_f64("ShieldRechargeTime").unwrap_or(5.0)).max(1),
            drain_recharge_ticks: secs_to_ticks(t.get_f64("ShieldEnergyDrainRechargeTime").unwrap_or(5.0)).max(1),
            regen_start_ticks: secs_to_ticks(t.get_f64("ShieldRegenStartTime").unwrap_or(0.0)),
            pass_overkill: t.get_bool("PassOverkillDamage").unwrap_or(false),
        }
    }
}

/// A shield an enhancement installs (personal or bubble).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldSpec {
    pub max_hp: i64,
    pub radius: i64,
    pub regen_per_tick: i64,
    pub upkeep_per_tick: i64,
    /// Covers only its owner (`PersonalShield`, or a dome of at most 4 units).
    pub personal: bool,
    pub timing: ShieldTiming,
}

impl ShieldSpec {
    /// Enhancement shield keys (`ShieldMaxHealth`, `ShieldSize`, `ShieldRegenRate`,
    /// `MaintenanceConsumptionPerSecondEnergy`, `PersonalShield`, timing keys).
    pub fn from_enhancement(e: &Value) -> Option<Self> {
        let max_hp = q(e.get_f64("ShieldMaxHealth").unwrap_or(0.0).max(0.0));
        if max_hp <= 0 {
            return None;
        }
        let size = e.get_f64("ShieldSize");
        let per_tick = |v: f64| q(v) / TICK_HZ as i64;
        Some(Self {
            max_hp,
            radius: q((size.unwrap_or(3.0) * 0.5).max(1.5)),
            regen_per_tick: per_tick(e.get_f64("ShieldRegenRate").unwrap_or(40.0)).max(1),
            upkeep_per_tick: per_tick(e.get_f64("MaintenanceConsumptionPerSecondEnergy").unwrap_or(0.0).max(0.0)),
            personal: e.get_bool("PersonalShield").unwrap_or(false) || size.is_none_or(|s| s <= 4.0),
            timing: ShieldTiming::from_value(e),
        })
    }
}

/// FA personal teleporter (`Unit:InitiateTeleportThread`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TeleportSpec {
    /// Energy (milli) drained over the charge: `BuildCostMass × TeleportMassMod +
    /// BuildCostEnergy × TeleportEnergyMod` (mods default to 0.01).
    pub energy: i64,
    /// Charge time: `energy × TeleportTimeMod` seconds (default 0.01).
    pub ticks: u32,
    /// farust `Economy.TeleportMaxRange` (milli); 0 = anywhere on the map (FA).
    pub max_range: i64,
}

impl TeleportSpec {
    pub fn from_economy(econ: Option<&Value>) -> Self {
        let f = |k: &str| econ.and_then(|e| e.get_f64(k));
        let mass = f("BuildCostMass").unwrap_or(0.0).max(0.0);
        let energy = f("BuildCostEnergy").unwrap_or(0.0).max(0.0);
        let cost = mass * f("TeleportMassMod").unwrap_or(0.01) + energy * f("TeleportEnergyMod").unwrap_or(0.01);
        let cost = if cost > 0.0 { cost } else { 100.0 };
        let secs = cost * f("TeleportTimeMod").unwrap_or(0.01);
        Self {
            energy: q(cost),
            ticks: secs_to_ticks(if secs > 0.0 { secs } else { 5.0 }).max(1),
            max_range: q(f("TeleportMaxRange").unwrap_or(0.0).max(0.0)),
        }
    }
}

/// A manual-fire missile launcher (silo-style weapon with stored, built missiles).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissileSpec {
    pub label: String,
    pub damage: i64,
    pub splash: i64,
    pub range: i64,
    /// `MaxProjectileStorage`.
    pub storage: u32,
    /// Nuclear warhead (`NukeInnerRingDamage`): flies slower and is stopped by strategic defense.
    pub nuke: bool,
    /// Missile build cost (projectile `Economy`), milli.
    pub cost_mass: i64,
    pub cost_energy: i64,
    /// Build work: `BuildTime × TICK_HZ`, progressed at the unit's build rate.
    pub work: i64,
}

impl MissileSpec {
    /// From a weapon table; `economy` is the projectile's `Economy` table (or the farust
    /// `ProjectileEconomy` override on the weapon). FA defaults: a tactical missile's 180 mass,
    /// 3600 energy, 300 build time.
    pub fn from_weapon(label: &str, w: &Value, economy: Option<&Value>) -> Option<Self> {
        let nuke_dmg = w.get_f64("NukeInnerRingDamage").unwrap_or(0.0);
        let damage = w.get_f64("Damage").unwrap_or(0.0).max(nuke_dmg);
        let range = w.get_f64("MaxRadius").unwrap_or(0.0);
        if damage <= 0.0 || range <= 0.0 {
            return None;
        }
        let splash = w.get_f64("NukeInnerRingRadius").or_else(|| w.get_f64("DamageRadius")).unwrap_or(0.0);
        let mut m = Self {
            label: label.to_string(),
            damage: q(damage),
            splash: q(splash.max(1.0)),
            range: q(range),
            storage: w.get_f64("MaxProjectileStorage").unwrap_or(1.0).clamp(1.0, 20.0) as u32,
            nuke: nuke_dmg > 0.0,
            cost_mass: 0,
            cost_energy: 0,
            work: 0,
        };
        let empty = Value::Table { constructor: None, entries: Vec::new() };
        m.set_economy(w.get("ProjectileEconomy").or(economy).unwrap_or(&empty));
        Some(m)
    }

    /// Missile cost from a projectile `Economy` table (FA tactical-missile defaults).
    pub fn set_economy(&mut self, econ: &Value) {
        let e = |k: &str, d: f64| econ.get_f64(k).unwrap_or(d).max(0.0);
        self.cost_mass = q(e("BuildCostMass", 180.0));
        self.cost_energy = q(e("BuildCostEnergy", 3600.0));
        self.work = (e("BuildTime", 300.0).max(0.1) * TICK_HZ as f64).round().max(1.0) as i64;
    }
}

/// What the FA enhancement translation needs to know about the unit.
pub struct EnhCtx<'a> {
    pub unit_id: &'a str,
    /// Blueprint `Economy.BuildRate` (FA units).
    pub build_rate: f64,
    /// Effective blueprint vision / omni radius (milli).
    pub vision: i64,
    pub omni: i64,
    /// SEB-46: blueprint `Defense.RegenRate` (milli-hp/s), the `Regen` base.
    pub regen: i64,
    /// `(label, MaxRadius, RateOfFire)` of the primary weapon (blueprint `Weapon[1]`).
    pub primary: Option<(String, f64, f64)>,
    /// `MaxRadius` of every weapon by label (for range upgrades that also re-range others).
    pub radii: Vec<(String, f64)>,
}

/// FA unit scripts that re-range more than the primary weapon on a `NewMaxRadius`
/// enhancement: `(unit, enhancement, extra weapon)` (Cybran `CoolingUpgrade` also re-ranges
/// the Microwave Laser).
const FA_EXTRA_RANGE_TARGETS: &[(&str, &str, &str)] = &[("URL0001", "CoolingUpgrade", "MLG")];

/// FA Seraphim ACU Restoration Field targets (`RegenBuffThread` category filter).
const FA_REGEN_AURA_CATEGORIES: &[&str] = &["BUILTBYTIER3FACTORY", "BUILTBYQUANTUMGATE", "NEEDMOBILEBUILD"];

/// SEB-46: FA enhancements whose unit script calls `SetRegenRate` (an absolute rate)
/// instead of a `Regen = { Add }` buff: `(unit, enhancement)`. Every other
/// `NewRegenRate` is a buff Add on top of the base.
pub(crate) const FA_SET_REGEN: &[(&str, &str)] = &[
    ("UEL0001", "DamageStablization"),         // Nano-Repair System → 200 hp/s (not 210)
    ("UAL0301", "SystemIntegrityCompensator"), // → 300 hp/s
    ("URL0301", "SelfRepairSystem"),           // → 400 hp/s
];

/// SEB-46: FA weapon stun buffs the unit script starts disabled and an enhancement
/// re-enables (`DisableBuff` / `ReEnableBuff`): `(unit, weapon label, enhancement)`.
/// Only the Cybran SCU does this (EMP Burst unlocks the disintegrator stun).
pub(crate) const FA_STUN_GATED: &[(&str, &str, &str)] = &[("URL0301", "RightDisintegrator", "EMPCharge")];

/// SEB-9: FA shoulder-pod drones — `(unit, enhancement, drone unit)`: the UEF ACU's
/// C-D1s and the UEF SCU's C-D2 spawn as free units on install. (Kennel pods are
/// Phase 31 `Ext::pods`.) Pod enhancements coexist with everything in their slot.
pub(crate) const FA_POD_SPAWN: &[(&str, &str, &str)] =
    &[("UEL0001", "LeftPod", "UEA0001"), ("UEL0001", "RightPod", "UEA0001"), ("UEL0301", "Pod", "UEA0003")];

/// SEB-9: drone unit spawned by enhancement `enh` on `unit`, if it is a pod enh.
pub(crate) fn pod_spawn_for(unit: &str, enh: &str) -> Option<&'static str> {
    FA_POD_SPAWN.iter().find(|(u, e, _)| *u == unit && *e == enh).map(|(_, _, p)| *p)
}

/// SEB-9: whether `enh` on `unit` is a shoulder-pod enhancement.
pub(crate) fn is_pod_enh(unit: &str, enh: &str) -> bool {
    pod_spawn_for(unit, enh).is_some()
}

/// Translates the FA enhancement keys FA's unit scripts read into a permanent buff, plus
/// FA's regen-aura keys into an aura. Returns `(buff mods, auras)`.
pub fn fa_enhancement_buffs(name: &str, e: &Value, ctx: &EnhCtx) -> (Vec<BuffMod>, Vec<AuraSpec>) {
    let f = |k: &str| e.get_f64(k);
    let mut mods = Vec::new();
    if let Some(v) = f("NewBuildRate").filter(|v| *v > 0.0) {
        mods.push(BuffMod::add(BuffAffect::BuildRate, q(v - ctx.build_rate)));
    }
    if let Some(v) = f("NewHealth").filter(|v| *v > 0.0) {
        mods.push(BuffMod::add(BuffAffect::MaxHealth, q(v)));
    }
    // Rules 35 (Phase 198): a negative `NewRegenRate` is a drawback (Rustborn Overclock costs
    // regeneration) and applies too; the unit's total regen stays clamped at 0.
    // SEB-46: `SetRegenRate` enhancements land exactly on their value (the Add is
    // relative to the base, so other regen buffs still stack on top, as in FA).
    if let Some(v) = f("NewRegenRate").filter(|v| *v != 0.0) {
        let add = if FA_SET_REGEN.contains(&(ctx.unit_id, name)) { q(v) - ctx.regen } else { q(v) };
        mods.push(BuffMod::add(BuffAffect::Regen, add));
    }
    if let Some(v) = f("NewVisionRadius").filter(|v| *v > 0.0) {
        mods.push(BuffMod::add(BuffAffect::VisionRadius, (q(v) - ctx.vision).max(0)));
    }
    if let Some(v) = f("NewOmniRadius").filter(|v| *v > 0.0) {
        mods.push(BuffMod::add(BuffAffect::OmniRadius, (q(v) - ctx.omni).max(0)));
    }
    if let Some(v) = f("ProductionPerSecondMass").filter(|v| *v > 0.0) {
        mods.push(BuffMod::add(BuffAffect::MassProduction, q(v)));
    }
    if let Some(v) = f("ProductionPerSecondEnergy").filter(|v| *v > 0.0) {
        mods.push(BuffMod::add(BuffAffect::EnergyProduction, q(v)));
    }
    if let Some((label, radius, rof)) = &ctx.primary {
        let only = std::slice::from_ref(label);
        if let Some(v) = f("NewMaxRadius").filter(|v| *v > 0.0) {
            // FA `ChangeMaxRadius(NewMaxRadius)` sets the range: an Add relative to each
            // weapon's own blueprint range.
            mods.push(BuffMod::add(BuffAffect::MaxRadius, q(v - radius)).on_weapons(only));
            for &(_, _, extra) in
                FA_EXTRA_RANGE_TARGETS.iter().filter(|(u, n, _)| u.eq_ignore_ascii_case(ctx.unit_id) && *n == name)
            {
                if let Some((l, r)) = ctx.radii.iter().find(|(l, _)| l == extra) {
                    mods.push(BuffMod::add(BuffAffect::MaxRadius, q(v - r)).on_weapons(std::slice::from_ref(l)));
                }
            }
        }
        if let Some(v) = f("NewRateOfFire").filter(|v| *v > 0.0) {
            // `ChangeRateOfFire(NewRateOfFire)`: FA's RateOfFire buff divides the blueprint
            // rate by the value, so the multiplier is blueprint / new.
            let m = ((rof.max(0.001) / v) * PPM as f64).round() as i64;
            mods.push(BuffMod::mult(BuffAffect::RateOfFire, m.max(1)).on_weapons(only));
        }
        let dmg = f("ZephyrDamageMod").unwrap_or(0.0)
            + f("NewDamageMod").unwrap_or(0.0)
            + f("AdditionalDamage").unwrap_or(0.0);
        if dmg != 0.0 {
            mods.push(BuffMod::add(BuffAffect::Damage, q(dmg)).on_weapons(only));
        }
        // Rules 35 (Phase 198): FA's `NewDamageRadiusMod` (Aeon SCU Stability Suppressant,
        // `AddDamageRadiusMod`) widens the primary weapon's blast like `NewDamageRadius`.
        let radius = f("NewDamageRadius").unwrap_or(0.0).max(0.0) + f("NewDamageRadiusMod").unwrap_or(0.0).max(0.0);
        if radius > 0.0 {
            mods.push(BuffMod::add(BuffAffect::DamageRadius, q(radius)).on_weapons(only));
        }
    }
    let mut auras = Vec::new();
    if let (Some(radius), Some(per_sec)) = (f("Radius"), f("RegenPerSecond")) {
        let mut regen = BuffMod::mult(BuffAffect::RegenPercent, (per_sec * PPM as f64).round() as i64);
        regen.ceil = f("RegenCeiling").map(q);
        regen.floor = f("RegenFloor").map(q);
        let mut buff_mods = vec![regen];
        if let Some(mh) = f("MaxHealthFactor").filter(|m| (*m - 1.0).abs() > 1e-9) {
            buff_mods.push(BuffMod::mult(BuffAffect::MaxHealth, (mh * PPM as f64).round() as i64));
        }
        buff_mods.sort_by_key(|m| m.affect);
        let def = BuffDef {
            name: format!("{}{name}", ctx.unit_id),
            buff_type: "COMMANDERAURA".into(),
            stacks: BuffStacks::Replace,
            duration_ticks: 5 * TICK_HZ as u32,
            mods: buff_mods,
        };
        auras.push(AuraSpec {
            radius: q(radius.max(0.0)),
            period_ticks: 5 * TICK_HZ as u32,
            categories: FA_REGEN_AURA_CATEGORIES.iter().map(|s| (*s).to_string()).collect(),
            allies: false,
            include_self: false,
            buffs: vec![BuffRef::Inline(Arc::new(def))],
        });
    }
    (mods, auras)
}

/// A timed buff on a unit (aura buffs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveBuff {
    pub def: Arc<BuffDef>,
    /// Tick the buff wears off.
    pub expires: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint;

    fn bp(s: &str) -> Value {
        blueprint::parse_blueprint(&format!("UnitBlueprint {{ {s} }}")).unwrap()
    }

    #[test]
    fn buff_calc_follows_fa_add_then_mult_then_clamp() {
        let a = BuffMod::add(BuffAffect::MaxHealth, 1000);
        let b = BuffMod::mult(BuffAffect::MaxHealth, 1_500_000);
        assert_eq!(buff_calc(2000, [&a, &b]), 4500);
        let mut c = BuffMod::mult(BuffAffect::RegenPercent, PPM / 100);
        c.ceil = Some(75_000);
        assert_eq!(buff_calc(12_000_000, [&c]), 75_000, "1 % of 12000 hp/s is capped at the ceiling");
        assert_eq!(buff_calc(7, std::iter::empty()), 7);
    }

    #[test]
    fn buff_blueprint_parses_affects_weapons_and_duration() {
        let v = blueprint::parse_any_blueprint(
            "BuffBlueprint { Name = 'Overclock', BuffType = 'OC', Stacks = 'IGNORE', Duration = 2.5, \
             Affects = { Damage = { Add = 5, Mult = 2.0, Weapons = { 'Gun' } }, Bogus = { Add = 1 } } }",
        )
        .unwrap()
        .1;
        let d = BuffDef::from_value("x", &v);
        assert_eq!(
            (d.name.as_str(), d.buff_type.as_str(), d.stacks, d.duration_ticks),
            ("Overclock", "OC", BuffStacks::Ignore, 25)
        );
        assert_eq!(d.mods.len(), 1);
        assert_eq!((d.mods[0].add, d.mods[0].mult_ppm), (5_000, 2 * PPM));
        assert!(d.mods[0].applies_to("gun") && !d.mods[0].applies_to("Cannon"));
    }

    #[test]
    fn teleport_costs_follow_fa_formula() {
        // UEF ACU: 5,000,000 E × 0.03 = 150,000 E over 150,000 × 0.0001 = 15 s.
        let e = bp("Economy = { BuildCostEnergy = 5000000, BuildCostMass = 18000, TeleportEnergyMod = 0.03, \
                    TeleportMassMod = 0, TeleportTimeMod = 0.0001 }");
        let t = TeleportSpec::from_economy(e.get("Economy"));
        assert_eq!((t.energy, t.ticks, t.max_range), (150_000 * SCALE, 150, 0));
    }

    #[test]
    fn fa_regen_aura_keys_become_an_aura() {
        let e = bp("Radius = 15, RegenCeiling = 75, RegenFloor = 0, RegenPerSecond = 0.0055555555");
        let ctx =
            EnhCtx { unit_id: "XSL0001", build_rate: 10.0, vision: 0, omni: 0, regen: 0, primary: None, radii: vec![] };
        let (mods, auras) = fa_enhancement_buffs("RegenAura", &e, &ctx);
        assert!(mods.is_empty());
        assert_eq!(auras.len(), 1);
        assert_eq!((auras[0].radius, auras[0].period_ticks), (15 * SCALE, 50));
        let BuffRef::Inline(d) = &auras[0].buffs[0] else { panic!() };
        assert_eq!(d.mods[0].affect, BuffAffect::RegenPercent);
        assert_eq!(d.mods[0].ceil, Some(75_000));
    }
}
