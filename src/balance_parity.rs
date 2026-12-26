//! Phase 97: balance parity harness (`farust balance-parity`).
//!
//! Compares what the simulation actually does with values derived straight from the
//! original FA blueprints, per unit: weapon DPS against land / naval / air targets,
//! time-to-kill (TTK) against a same-tier reference victim, weapon range, top speed,
//! acceleration and factory build time, plus a table of representative A-vs-B duels.
//!
//! **Reference model** ([`RefUnit::from_blueprint`]) reads the raw blueprint `Value`
//! tables itself (it never looks at the sim's [`crate::skirmish::UnitType`]), so parse
//! bugs in the sim show up as divergences. Weapon DPS follows the FAF in-game unit view
//! (`lua/ui/game/unitviewDetail.lua`), which simulates the engine fire cycle on 0.1 s
//! ticks:
//!
//! - damage per projectile = `Damage × DoTPulses + InitialDamage`; beams
//!   (`BeamLifetime > 0`) deal `Damage × (1 + ⌊round(10·BeamLifetime) /
//!   (round(10·BeamCollisionDelay) + 1)⌋)` per shot;
//! - tick-rounded delays (each non-zero value at least one tick):
//!   `FC = max(1, round(10 / RateOfFire))`, `CT = round(10·RackSalvoChargeTime)`,
//!   `MD = round(10·MuzzleSalvoDelay) + round(10·MuzzleChargeDelay)`,
//!   `RT = round(10·RackSalvoReloadTime)`;
//! - projectiles per rack = `#MuzzleBones` when `MuzzleSalvoDelay == 0`, else
//!   `MuzzleSalvoSize`; `sub` accumulates `projectiles × MD`;
//! - racks that do not `RackFireTogether` each take `FC` (or `sub + CT + 1` when that is
//!   longer) before the next rack; the cycle ends with `FC` (or `sub + CT + RT + 1` when
//!   `FC ≤ sub + CT + RT`);
//! - DPS = damage per projectile × projectiles per cycle / cycle time.
//!
//! `ManualFire`, `Kamikaze`, `Defense` (anti-missile / anti-torpedo), `Death` and
//! enhancement-gated weapons have no DPS (as in the FAF unit view). Energy-charged weapons
//! (`EnergyRequired`) are assumed fully powered and `DamageToShields` is ignored (both as in
//! the FAF view). A weapon counts against land / naval / air targets from its
//! `FireTargetLayerCapsTable` (`Land` / `Water` / `Air`) and `TargetRestrictOnlyAllow` /
//! `TargetRestrictDisallow`.
//!
//! Reference TTK replays that tick schedule (all weapons start their cycle together at the
//! first hit) against the victim's `MaxHealth` + personal shield, with `RegenRate` per tick,
//! and reports the time from the first hit to the killing hit. Speed is `Physics.MaxSpeed`
//! (`Air.MaxAirspeed` for aircraft); build time is `BuildTime / BuildRate` of the cheapest
//! factory that produces the unit.
//!
//! **Engine measurement** runs deterministic micro-scenarios on a flat open 512×512 map with
//! no commanders: the shooter and a target are held in place with [`Skirmish::bench_hold`];
//! DPS is the damage dealt in a window of whole reference cycles (≥ 60 cycles) starting at
//! the first hit against a dummy whose health is refilled every tick; TTK is first hit to
//! death of a real (held, hold-fire) victim; interception is off in both (it has its own
//! sim tests); speed is the best 1 s displacement on a straight
//! 380-unit move; build time is order-to-rollout with unlimited resources.
//!
//! A metric is *within tolerance* at ≤ 5 % deviation (TTK also within one 0.1 s tick);
//! larger deviations are *engine approximations* when a documented cause applies (see
//! [`Cause`]) and *suspected bugs* otherwise.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use crate::blueprint::Value;
use crate::pathfinding::PathGrid;
use crate::roster::BuildKind;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    ADJ_PPM, AdjAffect, AdjacencyTable, ArmySetup, Catalog, Command, FireState, GameOptions, Skirmish, UnitId,
    VictoryCondition,
};

/// Relative tolerance of the exit metric.
pub const TOLERANCE: f64 = 0.05;
/// Exit threshold: share of T1–T3 land / air / naval units within tolerance on DPS and TTK.
pub const EXIT_SHARE: f64 = 0.95;

const TICKS_PER_SEC: f64 = TICK_HZ as f64;
/// Bench map edge (units).
const MAP: i64 = 512;

// ---------------------------------------------------------------------------------------
// Reference model
// ---------------------------------------------------------------------------------------

/// Target class a weapon's damage is measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bucket {
    Land,
    Naval,
    Air,
}

impl Bucket {
    pub const ALL: [Bucket; 3] = [Bucket::Land, Bucket::Naval, Bucket::Air];

    pub fn label(self) -> &'static str {
        match self {
            Bucket::Land => "land",
            Bucket::Naval => "naval",
            Bucket::Air => "air",
        }
    }
}

/// Movement class of a unit under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnitClass {
    Land,
    Air,
    Naval,
}

impl UnitClass {
    pub fn label(self) -> &'static str {
        match self {
            UnitClass::Land => "land",
            UnitClass::Air => "air",
            UnitClass::Naval => "naval",
        }
    }
}

/// FA `MATH_IRound` (round half up).
fn iround(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// Seconds to ticks with FA's rounding and the one-tick minimum for non-zero delays.
fn ticks_of(secs: f64) -> u32 {
    if secs > 0.0 { iround(secs * TICKS_PER_SEC).max(1) as u32 } else { 0 }
}

/// One weapon of the reference model.
#[derive(Debug, Clone, PartialEq)]
pub struct RefWeapon {
    pub label: String,
    /// Damage per projectile (DoT pulses and beam pulses folded in).
    pub shot_damage: f64,
    /// `(tick offset within the cycle, projectiles)` events of one fire cycle.
    pub schedule: Vec<(u32, u32)>,
    /// Fire cycle length (ticks).
    pub cycle: u32,
    pub max_range: f64,
    pub min_range: f64,
    pub splash: f64,
    /// `MuzzleVelocity` (units / s; 0 = beam / instant).
    pub muzzle_velocity: f64,
    pub land: bool,
    pub naval: bool,
    pub air: bool,
    /// Modelling notes (beam, DoT, energy-charged, multi-rack, ...).
    pub notes: Vec<&'static str>,
    /// SEB-5: raw FA firing arcs (`SlavedToBody[/ArcRange]`, `HeadingArcCenter/Range`,
    /// turret `TurretYaw[/Range]`, `FiringTolerance`): ranges 0 = unrestricted.
    pub slave: bool,
    pub slave_arc_deg: f64,
    pub heading_center_deg: f64,
    pub heading_range_deg: f64,
    pub turreted: bool,
    pub turret_center_deg: f64,
    pub turret_range_deg: f64,
    pub firing_tol_deg: f64,
}

impl RefWeapon {
    pub fn projectiles(&self) -> u32 {
        self.schedule.iter().map(|e| e.1).sum()
    }

    pub fn dps(&self) -> f64 {
        self.shot_damage * self.projectiles() as f64 * TICKS_PER_SEC / self.cycle.max(1) as f64
    }

    pub fn hits(&self, b: Bucket) -> bool {
        match b {
            Bucket::Land => self.land,
            Bucket::Naval => self.naval,
            Bucket::Air => self.air,
        }
    }

    /// SEB-5: steady-state bearing check at body-relative `rel_deg` (the bench faces the
    /// target, so 0): mirrors the sim's gates (heading + slave + turret-arc reach). The
    /// turret centre reads around the heading centre when present, else forward (the sim
    /// cannot know bone-bind poses; rear turrets without heading data read as forward in
    /// both models — a documented approximation).
    pub fn bears_on(&self, rel_deg: f64) -> bool {
        let wrap = |mut a: f64| {
            a %= 360.0;
            if a > 180.0 {
                a -= 360.0;
            } else if a < -180.0 {
                a += 360.0;
            }
            a
        };
        if self.heading_range_deg > 0.0 && wrap(rel_deg - self.heading_center_deg).abs() > self.heading_range_deg {
            return false;
        }
        if self.slave {
            let tol = if self.slave_arc_deg > 0.0 { self.slave_arc_deg } else { self.firing_tol_deg };
            let center = if self.heading_range_deg > 0.0 { self.heading_center_deg } else { 0.0 };
            if wrap(rel_deg - center).abs() > tol {
                return false;
            }
        }
        if self.turreted && self.turret_range_deg > 0.0 {
            let center = if self.heading_range_deg > 0.0 { self.heading_center_deg } else { self.turret_center_deg };
            if wrap(rel_deg - center).abs() > self.turret_range_deg + self.firing_tol_deg {
                return false;
            }
        }
        true
    }

    /// The reference weapon for one blueprint `Weapon` entry, `None` when FA shows no DPS
    /// for it (manual-fire, kamikaze, defense, death and enhancement weapons, no damage).
    pub fn from_blueprint(w: &Value) -> Option<Self> {
        let cat = w.get_str("WeaponCategory").unwrap_or("");
        let label = w.get_str("Label").unwrap_or("").to_string();
        if w.get_bool("ManualFire").unwrap_or(false)
            || matches!(cat, "Kamikaze" | "Defense" | "Death")
            || w.get_str("RangeCategory") == Some("UWRC_Countermeasure")
            || w.get_str("EnabledByEnhancement").is_some_and(|e| !e.is_empty())
            || label.contains("DeathWeapon")
            || label.contains("OverCharge")
            || w.get("NukeInnerRingDamage").is_some()
        {
            return None;
        }
        let damage = w.get_f64("Damage").unwrap_or(0.0);
        let rof = w.get_f64("RateOfFire").unwrap_or(1.0);
        let max_range = w.get_f64("MaxRadius").unwrap_or(0.0);
        if damage <= 0.0 || rof <= 0.0 || max_range <= 0.0 {
            return None;
        }
        let mut notes = Vec::new();

        // Damage per projectile.
        let beam_life = w.get_f64("BeamLifetime").unwrap_or(0.0);
        let shot_damage = if beam_life > 0.0 {
            notes.push("beam");
            let bcd = w.get_f64("BeamCollisionDelay").unwrap_or(0.0);
            damage * (1 + iround(beam_life * 10.0) / (iround(bcd * 10.0) + 1)) as f64
        } else {
            let pulses = w.get_f64("DoTPulses").unwrap_or(1.0).max(1.0);
            if pulses > 1.0 {
                notes.push("dot");
            }
            damage * pulses + w.get_f64("InitialDamage").unwrap_or(0.0)
        };
        // Phase 193: shells that split into fragments deal the damage once per fragment (FA
        // projectile scripts; FAF's unit view multiplies by `Physics.Fragments` likewise).
        let shot_damage = match w.get_str("ProjectileId").and_then(crate::skirmish::fragmenting_shell) {
            Some((n, _, _)) if beam_life <= 0.0 => {
                notes.push("fragments");
                shot_damage * f64::from(n)
            }
            _ => shot_damage,
        };
        if w.get_f64("EnergyRequired").unwrap_or(0.0) > 0.0 {
            notes.push("energy-charged");
        }
        if w.get_bool("ContinuousBeam").unwrap_or(false) {
            notes.push("continuous-beam");
        }

        // Fire cycle (FAF unit view, in ticks).
        let fc = iround(TICKS_PER_SEC / rof).max(1) as u32;
        let ct = ticks_of(w.get_f64("RackSalvoChargeTime").unwrap_or(0.0));
        let msd_raw = w.get_f64("MuzzleSalvoDelay").unwrap_or(0.0);
        let mut md = ticks_of(msd_raw);
        let mcd = ticks_of(w.get_f64("MuzzleChargeDelay").unwrap_or(0.0));
        if mcd > 0 {
            md += mcd;
            notes.push("muzzle-charge");
        }
        let rt = ticks_of(w.get_f64("RackSalvoReloadTime").unwrap_or(0.0));
        let together = w.get_bool("RackFireTogether").unwrap_or(false);
        let salvo = w.get_f64("MuzzleSalvoSize").unwrap_or(1.0).max(1.0).round() as u32;
        let racks: Vec<u32> = w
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
        let racks = if racks.is_empty() { vec![if msd_raw == 0.0 { 1 } else { salvo }] } else { racks };
        if racks.len() > 1 && !together {
            notes.push("multi-rack");
        }

        let mut cycle = 0u32;
        let mut sub = 0u32;
        let mut schedule: Vec<(u32, u32)> = Vec::new();
        let mut rack_start = 0u32;
        let push = |schedule: &mut Vec<(u32, u32)>, at: u32, n: u32| match schedule.iter_mut().find(|e| e.0 == at) {
            Some(e) => e.1 += n,
            None => schedule.push((at, n)),
        };
        let last = racks.len() - 1;
        for (i, &mc) in racks.iter().enumerate() {
            sub += mc * md;
            for k in 0..mc {
                // Racks firing together fire their k-th muzzles at the same time.
                let at = if together { k * md } else { rack_start + k * md };
                push(&mut schedule, at, 1);
            }
            if !together && i != last {
                let step = if fc <= sub + ct { sub + ct + 1 } else { fc };
                cycle += step;
                rack_start += step;
                sub = 0;
            }
        }
        cycle += if fc <= sub + ct + rt { sub + ct + rt + 1 } else { fc };
        schedule.sort_unstable();

        // Target classes.
        let layers: String = w
            .get("FireTargetLayerCapsTable")
            .map(|t| match t {
                Value::Table { entries, .. } => entries
                    .iter()
                    .filter_map(|e| match &e.value {
                        Value::Str(s) => Some(s.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("|"),
                _ => String::new(),
            })
            .unwrap_or_else(|| "Land|Water".into());
        let only = w.get_str("TargetRestrictOnlyAllow").unwrap_or("").to_ascii_uppercase();
        let disallow = w.get_str("TargetRestrictDisallow").unwrap_or("").to_ascii_uppercase();
        let allowed = |cat: &str| {
            let only_ok = only.is_empty() || only.split([',', ' ']).any(|c| c.trim() == cat);
            only_ok && !disallow.split([',', ' ']).any(|c| c.trim() == cat)
        };
        if !only.is_empty() && !["AIR", "LAND", "NAVAL"].iter().any(|c| allowed(c)) {
            // Only missiles / torpedoes (anti-projectile) — no unit DPS.
            return None;
        }
        let anti_air_only = w.get_str("RangeCategory") == Some("UWRC_AntiAir");
        let land = layers.contains("Land") && allowed("LAND") && !anti_air_only;
        let naval = layers.contains("Water") && allowed("NAVAL") && !anti_air_only;
        let air = layers.contains("Air") && allowed("AIR");
        let min_range = w.get_f64("MinRadius").unwrap_or(0.0).max(0.0);
        if min_range > 0.0 {
            notes.push("min-range");
        }
        // SEB-5: firing arcs (same rule as the sim's parse: half-angles, 0/absent or a
        // full circle = unrestricted; turret arcs only for turreted weapons).
        let arc = |key: &str| w.get_f64(key).filter(|&v| v > 0.0 && v < 180.0).unwrap_or(0.0);
        let turreted = w.get_bool("Turreted").unwrap_or(w.get_str("TurretBoneYaw").is_some())
            && w.get_str("TurretBoneYaw").is_some();
        let slave = w.get_bool("SlavedToBody").unwrap_or(false);
        let heading_range_deg = arc("HeadingArcRange");
        Some(Self {
            label,
            shot_damage,
            schedule,
            cycle,
            max_range,
            min_range,
            splash: w.get_f64("DamageRadius").unwrap_or(0.0).max(0.0),
            muzzle_velocity: if beam_life > 0.0 { 0.0 } else { w.get_f64("MuzzleVelocity").unwrap_or(0.0).max(0.0) },
            land,
            naval,
            air,
            notes,
            slave,
            slave_arc_deg: if slave {
                w.get_f64("SlavedToBodyArcRange").filter(|&v| v > 0.0).unwrap_or(0.0)
            } else {
                0.0
            },
            heading_center_deg: if heading_range_deg > 0.0 {
                w.get_f64("HeadingArcCenter").unwrap_or(0.0)
            } else {
                0.0
            },
            heading_range_deg,
            turreted,
            turret_center_deg: if turreted { w.get_f64("TurretYaw").unwrap_or(0.0) } else { 0.0 },
            turret_range_deg: if turreted { arc("TurretYawRange") } else { 0.0 },
            firing_tol_deg: w.get_f64("FiringTolerance").unwrap_or(2.0).clamp(0.0, 180.0),
        })
    }
}

/// One unit of the reference model (raw blueprint values).
#[derive(Debug, Clone, PartialEq)]
pub struct RefUnit {
    pub id: String,
    pub name: String,
    pub tier: u8,
    pub class: UnitClass,
    pub hp: f64,
    /// Health per second.
    pub regen: f64,
    /// Personal shield health (0 = none).
    pub shield: f64,
    /// Top speed (units / s).
    pub speed: f64,
    /// Acceleration (units / s²).
    pub accel: f64,
    pub build_time: f64,
    pub weapons: Vec<RefWeapon>,
}

impl RefUnit {
    /// The reference unit of a mobile T1–T3 land / air / naval blueprint, `None` for
    /// structures, commanders, experimentals and anything without a tech level.
    pub fn from_blueprint(id: &str, root: &Value) -> Option<Self> {
        let cats: Vec<String> = root.get("Categories").map(Value::string_list).unwrap_or_default();
        let has = |c: &str| cats.iter().any(|x| x.eq_ignore_ascii_case(c));
        if has("STRUCTURE") || has("COMMAND") || has("SUBCOMMANDER") || has("EXPERIMENTAL") || has("POD") {
            return None;
        }
        let tier = if has("TECH1") {
            1
        } else if has("TECH2") {
            2
        } else if has("TECH3") {
            3
        } else {
            return None;
        };
        let class = if has("AIR") {
            UnitClass::Air
        } else if has("NAVAL") {
            UnitClass::Naval
        } else if has("LAND") {
            UnitClass::Land
        } else {
            return None;
        };
        let def = root.get("Defense");
        let phys = root.get("Physics");
        let speed = if class == UnitClass::Air {
            root.get("Air").and_then(|a| a.get_f64("MaxAirspeed"))
        } else {
            phys.and_then(|p| p.get_f64("MaxSpeed"))
        }
        .unwrap_or(0.0);
        let shield = def.and_then(|d| d.get("Shield"));
        let personal = shield.is_some_and(|s| {
            s.get_bool("PersonalShield").unwrap_or(false) || s.get_f64("ShieldSize").unwrap_or(0.0) <= 0.0
        });
        let name = root
            .get("General")
            .and_then(|g| g.get_str("UnitName"))
            .or_else(|| root.get_str("Description"))
            .map(|d| match d.find('>') {
                Some(i) if d.starts_with("<LOC") => d[i + 1..].to_string(),
                _ => d.to_string(),
            })
            .unwrap_or_else(|| id.to_string());
        Some(Self {
            id: id.to_string(),
            name,
            tier,
            class,
            hp: def.and_then(|d| d.get_f64("MaxHealth")).unwrap_or(1.0),
            regen: def.and_then(|d| d.get_f64("RegenRate")).unwrap_or(0.0).max(0.0),
            shield: if personal { shield.and_then(|s| s.get_f64("ShieldMaxHealth")).unwrap_or(0.0) } else { 0.0 },
            speed,
            accel: phys.and_then(|p| p.get_f64("MaxAcceleration")).unwrap_or(0.0),
            build_time: root.get("Economy").and_then(|e| e.get_f64("BuildTime")).unwrap_or(0.0),
            weapons: root
                .get("Weapon")
                .map(Value::table_list)
                .unwrap_or_default()
                .into_iter()
                .filter_map(RefWeapon::from_blueprint)
                .collect(),
        })
    }

    pub fn dps(&self, b: Bucket) -> f64 {
        self.weapons.iter().filter(|w| w.hits(b) && w.bears_on(0.0)).map(RefWeapon::dps).sum()
    }

    /// The bucket this unit deals the most damage to (`None` when unarmed).
    pub fn primary_bucket(&self) -> Option<Bucket> {
        Bucket::ALL
            .into_iter()
            .filter(|&b| self.dps(b) > 0.0)
            .max_by(|&a, &b| self.dps(a).partial_cmp(&self.dps(b)).unwrap_or(std::cmp::Ordering::Equal).then(b.cmp(&a)))
    }

    /// Bench distance for `b`: inside every bucket weapon's band when possible.
    pub fn bench_distance(&self, b: Bucket) -> f64 {
        let ws: Vec<&RefWeapon> = self.weapons.iter().filter(|w| w.hits(b) && w.bears_on(0.0)).collect();
        let max_r = ws.iter().map(|w| w.max_range).fold(f64::INFINITY, f64::min);
        let min_r = ws.iter().map(|w| w.min_range).fold(0.0, f64::max);
        if !max_r.is_finite() {
            return 10.0;
        }
        (max_r * 0.8).max(min_r + 1.0).max(3.0)
    }

    /// DPS against `b` of the weapons that reach distance `d`.
    pub fn dps_at(&self, b: Bucket, d: f64) -> f64 {
        self.weapons
            .iter()
            .filter(|w| w.hits(b) && w.bears_on(0.0) && w.max_range >= d && w.min_range <= d)
            .map(RefWeapon::dps)
            .sum()
    }
}

/// Reference time-to-kill (seconds from the first hit to the killing hit) of `shooter`'s
/// weapons that hit bucket `b` and reach `d`, against `victim`. All weapons fire their
/// first cycle at t = 0 and each hit lands after the flight time `d / MuzzleVelocity`
/// (rounded to ticks; beams are instant). `None` when the victim survives an hour.
pub fn reference_ttk(shooter: &RefUnit, b: Bucket, d: f64, victim: &RefUnit) -> Option<f64> {
    let ws: Vec<&RefWeapon> = shooter
        .weapons
        .iter()
        .filter(|w| w.hits(b) && w.bears_on(0.0) && w.max_range >= d && w.min_range <= d)
        .collect();
    if ws.is_empty() {
        return None;
    }
    let max = victim.hp;
    let mut hp = victim.hp + victim.shield;
    let regen = victim.regen / TICKS_PER_SEC;
    let flight: Vec<u32> = ws
        .iter()
        .map(|w| if w.muzzle_velocity > 0.0 { iround(d / w.muzzle_velocity * TICKS_PER_SEC).max(0) as u32 } else { 0 })
        .collect();
    let first = flight.iter().copied().min().unwrap_or(0);
    for t in first..36_000u32 {
        for (w, &fl) in ws.iter().zip(&flight) {
            if t < fl {
                continue;
            }
            let phase = (t - fl) % w.cycle.max(1);
            for &(at, n) in &w.schedule {
                if at == phase {
                    hp -= w.shot_damage * n as f64;
                }
            }
        }
        if hp <= 1e-9 {
            return Some((t - first) as f64 / TICKS_PER_SEC);
        }
        hp = (hp + regen).min(max + victim.shield);
    }
    None
}

/// Reads every unit blueprint of the install (vanilla, no mods).
pub fn read_roots(game_dir: &Path) -> Result<BTreeMap<String, Value>, String> {
    Catalog::read_blueprints(game_dir)
}

// ---------------------------------------------------------------------------------------
// Engine measurement
// ---------------------------------------------------------------------------------------

/// Same-tier victims (and DPS dummies) per bucket: land, naval, air.
pub const VICTIMS: [(Bucket, [&str; 3]); 3] = [
    (Bucket::Land, ["UEL0201", "UEL0202", "XEL0305"]),
    (Bucket::Naval, ["UES0103", "UES0201", "UES0302"]),
    (Bucket::Air, ["UEA0102", "UEA0203", "UEA0303"]),
];

pub fn victim_of(b: Bucket, tier: u8) -> &'static str {
    let row = VICTIMS.iter().find(|v| v.0 == b).map(|v| v.1).unwrap_or(VICTIMS[0].1);
    row[(tier.clamp(1, 3) - 1) as usize]
}

/// A bench world: flat, open land and water everywhere, no commanders, sandbox rules.
fn bench_world(cat: &Catalog) -> Result<Skirmish, String> {
    bench_world_for(cat, 0, 1.min(cat.factions.len() - 1))
}

/// Phase 127: [`bench_world`] with army A of faction `fa` and army B of faction `fb`.
pub fn bench_world_for(cat: &Catalog, fa: usize, fb: usize) -> Result<Skirmish, String> {
    let cell = 4 * SCALE;
    let n = (MAP * SCALE / cell) as u32;
    let mut w = Skirmish::new(
        cat.clone(),
        PathGrid::new(n, n, cell),
        (MAP * SCALE, MAP * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: fa, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: fb, start: (490 * SCALE, 490 * SCALE), team: 1 },
        ],
        97,
    )?
    .with_options(GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() });
    w.set_domain_grids(PathGrid::new(n, n, cell), PathGrid::new(n, n, cell), Vec::new());
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    // Rules 54 (SEB-139): the bench measures weapons, not scouting, so both sides know
    // where everything is (a duel at 90 % of a 100 m range is far outside any unit's sight).
    w.grant_full_intel_for_harness();
    // Energy for shields and energy weapons: a power plant and storage per army, far from
    // the bench lane (out of every weapon's reach).
    for (army, corner) in [(0u8, 20i64), (1, 490)] {
        let f = &cat.factions[w.armies()[army as usize].faction];
        let (pgen, store) = (f.t3_pgen.clone(), f.energy_storage.clone());
        for (k, id) in [pgen, store].iter().enumerate() {
            if !id.is_empty() {
                w.spawn_unit(army, id, (corner * SCALE, (corner + 12 * k as i64 - 6) * SCALE));
            }
        }
    }
    w.run(30);
    Ok(w)
}

fn milli(v: f64) -> i64 {
    (v * SCALE as f64).round() as i64
}

/// Engine weapon cycle hint (ticks) for sizing measurement windows.
fn engine_cycle(cat: &Catalog, id: &str) -> u32 {
    cat.get(id).map(|t| t.weapons.iter().map(|w| w.reset).max().unwrap_or(10)).unwrap_or(10).min(600)
}

/// Engine DPS of `id` against a held, self-healing dummy of bucket `b` at distance `d`.
/// `None` when the unit never hits within 60 s.
pub fn measure_dps(cat: &Catalog, id: &str, b: Bucket, d: f64, ref_cycle: u32) -> Option<f64> {
    let mut w = bench_world(cat).ok()?;
    // Phase 193: cycle × damage only; artillery accuracy has its own rows.
    w.bench_exact_aim(true);
    // SEB-9: interception has its own sim tests; the rows measure the weapons.
    w.bench_no_intercept(true);
    let s_pos = (150 * SCALE, 256 * SCALE);
    let t_pos = (s_pos.0 + milli(d), s_pos.1);
    let shooter = w.spawn_unit(0, id, s_pos)?;
    let dummy = w.spawn_unit(1, victim_of(b, 2), t_pos)?;
    if let Some(u) = w.bench_unit_mut(dummy) {
        u.fire_state = FireState::HoldFire;
        // Survives any single tick of damage (refilled every tick).
        u.max_hp = 1_000_000_000 * SCALE;
        u.hp = u.max_hp;
    }
    let hold = |w: &mut Skirmish| {
        w.bench_hold(shooter, s_pos, Some(t_pos), true);
        w.bench_hold(dummy, t_pos, Some(s_pos), true);
    };
    hold(&mut w);
    w.rebuild_spatial();
    let dealt = |w: &Skirmish| w.armies()[0].damage_dealt;
    let mut first = None;
    for t in 0..600u32 {
        let before = dealt(&w);
        w.step();
        hold(&mut w);
        if dealt(&w) > before {
            first = Some((t, before));
            break;
        }
    }
    let (_, base) = first?;
    let cyc = ref_cycle.max(engine_cycle(cat, id)).max(1);
    let window = (cyc * 60).clamp(600, 12_000);
    // The first hit's tick is already stepped: run the rest of the window.
    for _ in 1..window {
        w.step();
        hold(&mut w);
    }
    Some((dealt(&w) - base) as f64 / SCALE as f64 * TICKS_PER_SEC / window as f64)
}

/// Engine TTK (seconds from first damage to death) of `id` against a held, hold-fire
/// `victim` at distance `d`; `None` when it never kills within the cap.
pub fn measure_ttk(cat: &Catalog, id: &str, victim: &str, d: f64, cap_secs: f64) -> Option<f64> {
    let mut w = bench_world(cat).ok()?;
    // Phase 193: cycle × damage only; artillery accuracy has its own rows.
    w.bench_exact_aim(true);
    // SEB-9: interception has its own sim tests; the rows measure the weapons.
    w.bench_no_intercept(true);
    let s_pos = (150 * SCALE, 256 * SCALE);
    let t_pos = (s_pos.0 + milli(d), s_pos.1);
    let shooter = w.spawn_unit(0, id, s_pos)?;
    let vid = w.spawn_unit(1, victim, t_pos)?;
    if let Some(u) = w.bench_unit_mut(vid) {
        u.fire_state = FireState::HoldFire;
    }
    let hold = |w: &mut Skirmish| {
        w.bench_hold(shooter, s_pos, Some(t_pos), true);
        w.bench_hold(vid, t_pos, Some(s_pos), false);
    };
    hold(&mut w);
    w.rebuild_spatial();
    let full = |w: &Skirmish| w.unit(vid).map(|u| u.hp + u.shield_hp);
    let start = full(&w)?;
    let mut first: Option<u64> = None;
    let cap = (cap_secs * TICKS_PER_SEC) as u64 + 600;
    for _ in 0..cap {
        w.step();
        let alive = w.unit(vid).is_some_and(|u| u.alive && u.hp > 0);
        if !alive {
            let t = w.tick();
            return first.map(|f| (t - f) as f64 / TICKS_PER_SEC).or(Some(0.0));
        }
        if first.is_none() && full(&w).is_some_and(|h| h < start) {
            first = Some(w.tick());
        }
        hold(&mut w);
    }
    None
}

/// Engine top speed (units / s, best 1 s displacement) and the time to reach 90 % of it.
pub fn measure_speed(cat: &Catalog, id: &str) -> Option<(f64, f64)> {
    let mut w = bench_world(cat).ok()?;
    let start = (60 * SCALE, 256 * SCALE);
    let uid = w.spawn_unit(0, id, start)?;
    w.rebuild_spatial();
    w.apply_command_direct(0, Command::Move { units: vec![uid], x: 470 * SCALE, y: 256 * SCALE, queue: false });
    let mut xs = vec![start.0];
    for _ in 0..1200 {
        w.step();
        let Some(u) = w.unit(uid) else { break };
        xs.push(u.pos.x);
        if u.pos.x > 440 * SCALE {
            break;
        }
    }
    let k = TICK_HZ as usize;
    if xs.len() <= k {
        return None;
    }
    let best = (0..xs.len() - k).map(|i| xs[i + k] - xs[i]).max().unwrap_or(0) as f64 / SCALE as f64;
    let target = 0.9 * best / TICKS_PER_SEC * SCALE as f64;
    let t90 = (1..xs.len()).find(|&i| (xs[i] - xs[i - 1]) as f64 >= target).unwrap_or(0) as f64 / TICKS_PER_SEC;
    Some((best, t90))
}

/// The factory (lowest tier, then id) that produces `id`, from the sim's roster.
pub fn factory_for(cat: &Catalog, id: &str) -> Option<String> {
    let mut best: Option<(u8, String)> = None;
    for (b, opts) in &cat.roster.options {
        let Some(bt) = cat.get(b) else { continue };
        if !bt.role.is_factory() || !opts.iter().any(|o| o.id == id && o.kind == BuildKind::Produce) {
            continue;
        }
        let key = (bt.tier, b.clone());
        if best.as_ref().is_none_or(|x| key < *x) {
            best = Some(key);
        }
    }
    best.map(|b| b.1)
}

/// Engine build time (seconds from the order until the unit rolls out) of `id` from
/// `factory` with unlimited resources.
pub fn measure_build(cat: &Catalog, id: &str, factory: &str) -> Option<f64> {
    let mut cat = cat.clone();
    let t = cat.types.get_mut(factory)?;
    t.storage_mass = 50_000_000 * SCALE;
    t.storage_energy = 500_000_000 * SCALE;
    t.mass_per_tick = 200_000 * SCALE / TICK_HZ as i64;
    t.energy_per_tick = 2_000_000 * SCALE / TICK_HZ as i64;
    let mut w = bench_world(&cat).ok()?;
    let fid = w.spawn_unit(0, factory, (256 * SCALE, 256 * SCALE))?;
    w.rebuild_spatial();
    w.run(20);
    let before: Vec<UnitId> = w.units().map(|u| u.id).collect();
    if !w.apply_command_direct(0, Command::Produce { factory: fid, unit_type: id.to_string(), count: 1 }) {
        return None;
    }
    let t0 = w.tick();
    for _ in 0..36_000 {
        w.step();
        if w.units().any(|u| u.type_id == id && !before.contains(&u.id) && u.alive) {
            return Some((w.tick() - t0) as f64 / TICKS_PER_SEC);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------------------

/// Verdict of one metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Within,
    Approximation,
    SuspectedBug,
    NotMeasured,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Within => "ok",
            Verdict::Approximation => "approx",
            Verdict::SuspectedBug => "BUG?",
            Verdict::NotMeasured => "n/a",
        }
    }
}

/// Documented engine-approximation causes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// Beam pulses / DoT pulses land as one hit per shot (TTK granularity only).
    LumpedPulses,
    /// Weapons with disjoint range bands (min range above another weapon's max range).
    DisjointRanges,
    /// Energy-charged weapon: the sim does not throttle fire by the charge.
    EnergyCharged,
    /// Engine movement: acceleration / flight model (speed and accel metrics).
    FlightModel,
    /// Factory roll-off / production pipeline overhead.
    Rolloff,
    /// Few-hit kills: one cycle of phase offset between weapons dominates the TTK.
    FewHits,
    /// Anti-air without splash is hitscan in the sim (no missile flight time), which shifts
    /// the relative timing of several AA weapons.
    HitscanAa,
}

impl Cause {
    pub fn label(self) -> &'static str {
        match self {
            Cause::LumpedPulses => "beam/DoT pulses lumped per shot",
            Cause::DisjointRanges => "weapons with disjoint range bands",
            Cause::EnergyCharged => "energy charge not simulated",
            Cause::FlightModel => "engine movement / flight model",
            Cause::Rolloff => "factory roll-off overhead",
            Cause::FewHits => "few-hit kill: weapon phase offsets dominate",
            Cause::HitscanAa => "anti-air is hitscan in the sim (no flight time)",
        }
    }
}

/// Reference vs engine for one metric.
#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    pub name: String,
    pub reference: f64,
    pub engine: Option<f64>,
    pub verdict: Verdict,
    pub reason: String,
}

impl Metric {
    /// Relative deviation `(engine - reference) / reference` (`None` when unmeasured).
    pub fn deviation(&self) -> Option<f64> {
        let e = self.engine?;
        if self.reference.abs() < 1e-9 {
            return Some(if e.abs() < 1e-9 { 0.0 } else { 1.0 });
        }
        Some((e - self.reference) / self.reference)
    }

    pub(crate) fn new(name: &str, reference: f64, engine: Option<f64>, slack: f64, causes: &[Cause]) -> Self {
        let mut m = Self { name: name.into(), reference, engine, verdict: Verdict::NotMeasured, reason: String::new() };
        let Some(e) = engine else {
            m.reason = "engine measurement failed".into();
            m.verdict = Verdict::SuspectedBug;
            return m;
        };
        let within = (e - reference).abs() <= TOLERANCE * reference.abs() + slack;
        if within {
            m.verdict = Verdict::Within;
        } else if !causes.is_empty() {
            m.verdict = Verdict::Approximation;
            m.reason = causes.iter().map(|c| c.label()).collect::<Vec<_>>().join("; ");
        } else {
            m.verdict = Verdict::SuspectedBug;
            m.reason = "unexplained deviation".into();
        }
        m
    }
}

/// Everything measured for one unit.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitReport {
    pub id: String,
    pub name: String,
    pub tier: u8,
    pub class: UnitClass,
    pub dps: Vec<(Bucket, Metric)>,
    pub ttk: Option<(String, Metric)>,
    pub range: Option<Metric>,
    pub speed: Option<Metric>,
    pub accel: Option<Metric>,
    pub build: Option<Metric>,
    /// In the exit population (armed T1–T3 land / air / naval unit).
    pub armed: bool,
}

impl UnitReport {
    /// Within tolerance on every DPS bucket and on TTK.
    pub fn dps_ttk_ok(&self) -> bool {
        self.dps.iter().all(|(_, m)| m.verdict == Verdict::Within)
            && self.ttk.as_ref().is_none_or(|(_, m)| m.verdict == Verdict::Within)
    }
}

/// One representative duel.
#[derive(Debug, Clone, PartialEq)]
pub struct Duel {
    pub a: String,
    pub b: String,
    pub distance: f64,
    /// Reference TTK of A on B and B on A (seconds; `None` = cannot kill / out of reach).
    pub ref_ttk: (Option<f64>, Option<f64>),
    /// Engine winner (`"A"`, `"B"`, `"draw"`, `"none"`) and seconds until the fight ended.
    pub engine: (String, f64),
}

impl Duel {
    pub fn ref_winner(&self) -> &'static str {
        match self.ref_ttk {
            (Some(a), Some(b)) if (a - b).abs() < 0.05 => "draw",
            (Some(a), Some(b)) => {
                if a < b {
                    "A"
                } else {
                    "B"
                }
            }
            (Some(_), None) => "A",
            (None, Some(_)) => "B",
            (None, None) => "none",
        }
    }
}

/// Representative pairings per tier / role (A attacks B at 95 % of A's range).
pub const DUELS: &[(&str, &str)] = &[
    // T1 land
    ("UEL0201", "URL0107"),
    ("UAL0201", "XSL0201"),
    ("UEL0103", "UEB2101"),
    // T2 land
    ("UEL0202", "URL0202"),
    ("UAL0202", "XSL0202"),
    ("UEL0111", "UEB2301"),
    // T3 land
    ("XEL0305", "XRL0305"),
    ("UAL0303", "XSL0303"),
    ("UEL0304", "UEB2301"),
    // Air vs AA / air vs air
    ("UEA0102", "URA0102"),
    ("UEL0104", "URA0103"),
    ("UEA0303", "URA0303"),
    ("UAL0205", "UEA0203"),
    // Naval
    ("UES0103", "URS0103"),
    ("UES0201", "URS0201"),
    ("UAS0302", "UES0302"),
    ("URS0203", "UES0201"),
];

/// Engine duel: both units held at `d`, both fire at will.
pub fn measure_duel(cat: &Catalog, a: &str, b: &str, d: f64) -> Option<(String, f64)> {
    let mut w = bench_world(cat).ok()?;
    let pa = (150 * SCALE, 256 * SCALE);
    let pb = (pa.0 + milli(d), pa.1);
    let ia = w.spawn_unit(0, a, pa)?;
    let ib = w.spawn_unit(1, b, pb)?;
    // Phase 259: a held bomber has no speed to throw its bombs with; on the bench its
    // strings fall on the target (cycle × damage, as before rules 44).
    if [a, b].iter().any(|id| cat.get(id).is_some_and(|t| t.weapons.iter().any(|w| w.fire.bomb.is_some()))) {
        w.bench_exact_aim(true);
    }
    w.rebuild_spatial();
    let t0 = w.tick();
    for _ in 0..18_000 {
        w.bench_hold(ia, pa, Some(pb), false);
        w.bench_hold(ib, pb, Some(pa), false);
        w.step();
        let mut la = w.unit(ia).is_some_and(|u| u.alive && u.hp > 0);
        let mut lb = w.unit(ib).is_some_and(|u| u.alive && u.hp > 0);
        // Rules 52: anti-air shots fly. A volley already in the air when its shooter dies still
        // lands (two equal fighters trade within the flight-time difference of their rounds),
        // so let the shells in flight finish before naming a winner.
        let air = [a, b].iter().any(|id| cat.get(id).is_some_and(|t| t.domain == crate::flowfield::NavDomain::Air));
        if air && (!la || !lb) && w.projectiles().next().is_some() {
            for _ in 0..40 {
                w.bench_hold(ia, pa, Some(pb), false);
                w.bench_hold(ib, pb, Some(pa), false);
                w.step();
                if w.projectiles().next().is_none() {
                    break;
                }
            }
            la = w.unit(ia).is_some_and(|u| u.alive && u.hp > 0);
            lb = w.unit(ib).is_some_and(|u| u.alive && u.hp > 0);
        }
        let t = (w.tick() - t0) as f64 / TICKS_PER_SEC;
        match (la, lb) {
            (true, true) => {}
            (true, false) => return Some(("A".into(), t)),
            (false, true) => return Some(("B".into(), t)),
            (false, false) => return Some(("draw".into(), t)),
        }
    }
    Some(("none".into(), (w.tick() - t0) as f64 / TICKS_PER_SEC))
}

/// One FA adjacency parity measurement (receiver + flush givers vs reference from `lua.scd` + raw `.bp`).
#[derive(Debug, Clone, PartialEq)]
pub struct AdjParityRow {
    pub label: String,
    pub metric: Metric,
}

/// The whole report.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    pub units: Vec<UnitReport>,
    pub duels: Vec<Duel>,
    pub adjacency: Vec<AdjParityRow>,
    /// Phase 152: gameplay parity rows ([`crate::gameplay_parity`]).
    pub gameplay: Vec<AdjParityRow>,
    /// Phase 197: death-weapon / air-crash parity rows ([`measure_death_parity`]).
    pub death: Vec<AdjParityRow>,
}

impl Report {
    /// `(passing, population)` of the exit metric.
    pub fn exit_counts(&self) -> (usize, usize) {
        let pop: Vec<&UnitReport> = self.units.iter().filter(|u| u.armed).collect();
        (pop.iter().filter(|u| u.dps_ttk_ok()).count(), pop.len())
    }

    pub fn exit_share(&self) -> f64 {
        let (p, n) = self.exit_counts();
        if n == 0 { 1.0 } else { p as f64 / n as f64 }
    }
}

/// Options of a harness run.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Comma-separated id substrings (case-insensitive); empty = all units.
    pub filter: Vec<String>,
    pub threads: usize,
    /// Skip the speed / build / duel measurements (DPS + TTK only).
    pub quick: bool,
}

fn causes_for(u: &RefUnit, b: Bucket) -> Vec<Cause> {
    let ws: Vec<&RefWeapon> = u.weapons.iter().filter(|w| w.hits(b)).collect();
    let mut c = Vec::new();
    let max_r = ws.iter().map(|w| w.max_range).fold(f64::INFINITY, f64::min);
    let min_r = ws.iter().map(|w| w.min_range).fold(0.0, f64::max);
    if min_r >= max_r {
        c.push(Cause::DisjointRanges);
    }
    if ws.iter().any(|w| w.notes.contains(&"energy-charged")) {
        c.push(Cause::EnergyCharged);
    }
    c
}

/// Measures one unit.
pub fn measure_unit(cat: &Catalog, refs: &BTreeMap<String, RefUnit>, r: &RefUnit, quick: bool) -> UnitReport {
    let mut rep = UnitReport {
        id: r.id.clone(),
        name: r.name.clone(),
        tier: r.tier,
        class: r.class,
        dps: Vec::new(),
        ttk: None,
        range: None,
        speed: None,
        accel: None,
        build: None,
        armed: r.primary_bucket().is_some(),
    };
    let et = cat.get(&r.id);
    for b in Bucket::ALL {
        let ref_any = r.dps(b) > 0.0;
        let eng_any = et.is_some_and(|t| {
            t.weapons.iter().filter(|w| !w.kamikaze).any(|w| match b {
                Bucket::Air => w.anti_air,
                Bucket::Naval => w.anti_surface,
                Bucket::Land => w.anti_surface && !w.naval_only,
            })
        });
        if !ref_any && !eng_any {
            continue;
        }
        let d = if ref_any {
            r.bench_distance(b)
        } else {
            et.map(|t| t.weapons.iter().map(|w| w.range).min().unwrap_or(0) as f64 / SCALE as f64 * 0.8).unwrap_or(5.0)
        };
        let ref_cycle = r.weapons.iter().filter(|w| w.hits(b)).map(|w| w.cycle).max().unwrap_or(10);
        let reference = r.dps_at(b, d);
        let engine = measure_dps(cat, &r.id, b, d, ref_cycle).or(Some(0.0));
        let mut causes = causes_for(r, b);
        if !ref_any {
            causes.clear();
        }
        rep.dps.push((b, Metric::new("dps", reference, engine, 0.0, &causes)));
    }
    if let Some(b) = r.primary_bucket() {
        let vid = victim_of(b, r.tier);
        if let Some(v) = refs.get(vid) {
            let d = r.bench_distance(b);
            if let Some(reference) = reference_ttk(r, b, d, v) {
                let engine = measure_ttk(cat, &r.id, vid, d, reference * 3.0 + 30.0);
                let mut causes = causes_for(r, b);
                let pulses =
                    r.weapons.iter().any(|w| w.hits(b) && w.notes.iter().any(|n| matches!(*n, "beam" | "dot")));
                if pulses {
                    causes.push(Cause::LumpedPulses);
                }
                let hits = r
                    .weapons
                    .iter()
                    .filter(|w| w.hits(b))
                    .map(|w| reference * TICKS_PER_SEC / w.cycle.max(1) as f64)
                    .fold(0.0, f64::max);
                let n_weapons = r.weapons.iter().filter(|w| w.hits(b)).count();
                if hits < 4.0 && n_weapons > 1 {
                    causes.push(Cause::FewHits);
                }
                if b == Bucket::Air
                    && n_weapons > 1
                    && r.weapons.iter().any(|w| w.hits(b) && w.splash <= 0.0 && w.muzzle_velocity > 0.0)
                {
                    causes.push(Cause::HitscanAa);
                }
                rep.ttk = Some((vid.to_string(), Metric::new("ttk", reference, engine, 0.1, &causes)));
            }
        }
        // Range: the sim's longest weapon of the bucket vs the blueprint's.
        let ref_range = r.weapons.iter().filter(|w| w.hits(b)).map(|w| w.max_range).fold(0.0, f64::max);
        let eng_range = et.map(|t| {
            t.weapons
                .iter()
                .filter(|w| match b {
                    Bucket::Air => w.anti_air,
                    _ => w.anti_surface,
                })
                .map(|w| w.range)
                .max()
                .unwrap_or(0) as f64
                / SCALE as f64
        });
        rep.range = Some(Metric::new("range", ref_range, eng_range, 0.0, &[]));
    }
    if !quick {
        if r.speed > 0.0 {
            let m = measure_speed(cat, &r.id);
            rep.speed = Some(Metric::new("speed", r.speed, m.map(|x| x.0), 0.0, &[Cause::FlightModel]));
            if r.accel > 0.0 {
                let ref_t90 = 0.9 * r.speed / r.accel;
                rep.accel = Some(Metric::new("t90", ref_t90, m.map(|x| x.1), 0.1, &[Cause::FlightModel]));
            }
        }
        if let Some(f) = factory_for(cat, &r.id)
            && let Some(rate) = cat.get(&f).map(|t| t.build_rate).filter(|&r| r > 0)
        {
            let reference = r.build_time / rate as f64;
            let engine = measure_build(cat, &r.id, &f);
            rep.build = Some(Metric::new("build", reference, engine, 0.1, &[Cause::Rolloff]));
        }
    }
    rep
}

/// Runs the harness on an install.
pub fn run(game_dir: &Path, opts: &Options) -> Result<Report, String> {
    let roots = read_roots(game_dir)?;
    let cat = Catalog::from_roots_with_mods(game_dir, roots.clone(), &[])?;
    let mut rep = run_on(&roots, &cat, opts)?;
    if opts.filter.is_empty() {
        // Phase 152: the armour reference comes from the install's `lua.scd`.
        let armor = crate::gameplay_parity::read_armor_table(game_dir);
        rep.gameplay = crate::gameplay_parity::measure_gameplay_parity(&roots, &cat, &armor);
        // Phase 193: artillery flight, spread, lead, MinRadius and unpack rows.
        let phys = crate::artillery_parity::projectile_physics(game_dir);
        rep.gameplay.extend(crate::artillery_parity::parity_rows(&roots, &cat, &phys));
    }
    Ok(rep)
}

/// Runs the harness on parsed blueprints and a catalog built from them.
pub fn run_on(roots: &BTreeMap<String, Value>, cat: &Catalog, opts: &Options) -> Result<Report, String> {
    let refs: BTreeMap<String, RefUnit> =
        roots.iter().filter_map(|(id, root)| RefUnit::from_blueprint(id, root).map(|r| (id.clone(), r))).collect();
    let selected: Vec<&RefUnit> = refs
        .values()
        .filter(|r| cat.get(&r.id).is_some())
        .filter(|r| {
            opts.filter.is_empty()
                || opts.filter.iter().any(|f| r.id.to_ascii_lowercase().contains(&f.to_ascii_lowercase()))
        })
        .collect();
    let threads = opts.threads.max(1).min(selected.len().max(1));
    let mut units: Vec<UnitReport> = Vec::with_capacity(selected.len());
    std::thread::scope(|s| {
        let chunks: Vec<Vec<&RefUnit>> =
            (0..threads).map(|k| selected.iter().skip(k).step_by(threads).copied().collect()).collect();
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                let refs = &refs;
                s.spawn(move || chunk.into_iter().map(|r| measure_unit(cat, refs, r, opts.quick)).collect::<Vec<_>>())
            })
            .collect();
        for h in handles {
            units.extend(h.join().unwrap_or_default());
        }
    });
    units.sort_by(|a, b| a.id.cmp(&b.id));
    let mut duels = Vec::new();
    if !opts.quick && opts.filter.is_empty() {
        duels = measure_duels(roots, cat, DUELS);
    }
    let mut adjacency = Vec::new();
    if opts.filter.is_empty() {
        adjacency = measure_adjacency_parity(roots, cat);
    }
    let mut gameplay = Vec::new();
    if opts.filter.is_empty() {
        gameplay =
            crate::gameplay_parity::measure_gameplay_parity(roots, cat, &crate::gameplay_parity::fa_armor_fallback());
    }
    let mut death = Vec::new();
    if opts.filter.is_empty() {
        death = measure_death_parity(roots, cat);
    }
    Ok(Report { units, duels, adjacency, gameplay, death })
}

/// The duels of `pairs` (A attacks B at 95 % of A's range) whose units both exist in `roots`
/// and `cat`; pairs without a usable reference are skipped. Phase 118: the balance patch
/// pipeline runs the [`DUELS`] that involve a patched unit.
pub fn measure_duels(roots: &BTreeMap<String, Value>, cat: &Catalog, pairs: &[(&str, &str)]) -> Vec<Duel> {
    let mut duels = Vec::new();
    for &(a, b) in pairs {
        let (Some(ra), Some(rb)) = (roots.get(a).and_then(|r| ref_any(a, r)), roots.get(b).and_then(|r| ref_any(b, r)))
        else {
            continue;
        };
        if cat.get(a).is_none() || cat.get(b).is_none() {
            continue;
        }
        let vb = victim_bucket(&rb);
        let va = victim_bucket(&ra);
        let Some(ba) = Some(vb).filter(|&k| ra.dps(k) > 0.0) else { continue };
        let d = ra.weapons.iter().filter(|w| w.hits(ba)).map(|w| w.max_range).fold(0.0, f64::max) * 0.95;
        let ra_ttk = reference_ttk(&ra, ba, d, &rb);
        let rb_ttk = if rb.dps(va) > 0.0 { reference_ttk(&rb, va, d, &ra) } else { None };
        let engine = measure_duel(cat, a, b, d).unwrap_or(("none".into(), 0.0));
        duels.push(Duel { a: a.into(), b: b.into(), distance: d, ref_ttk: (ra_ttk, rb_ttk), engine });
    }
    duels
}

/// Measures FA structure adjacency parity across all 8 FA affect types (build cost E/M,
/// production E/M, maintenance upkeep E, shield upkeep, weapon energy, rate of fire, and
/// non-touching negative control), comparing live `Skirmish` measurements against raw
/// blueprint stats × `AdjacencyTable` multipliers.
pub fn measure_adjacency_parity(roots: &BTreeMap<String, Value>, cat: &Catalog) -> Vec<AdjParityRow> {
    let mut rows = Vec::new();
    let table: &AdjacencyTable = &cat.adjacency;
    // Need a real FA catalog (UEF structures present).
    if cat.get("UEB0101").is_none() || cat.get("UEB1101").is_none() || cat.get("UEB1103").is_none() {
        return rows;
    }

    // Helper: create a bench world with a mobile non-structure resource bank holding 25M M / 250M E
    // so army 0 never caps or stalls and `(before + income) - after` isolates exact spend.
    let make_world = |base_cat: &Catalog| -> Option<Skirmish> {
        let mut c = base_cat.clone();
        let mut bank = c.get("UEL0201").or_else(|| c.types.values().next())?.clone();
        bank.id = "ADJ_BANK".into();
        bank.role = crate::skirmish::Role::Mobile;
        bank.weapons.clear();
        bank.mass_per_tick = 0;
        bank.energy_per_tick = 0;
        bank.storage_mass = 50_000_000 * SCALE;
        bank.storage_energy = 500_000_000 * SCALE;
        bank.ext.maint_mass_per_tick = 0;
        bank.ext.maint_energy_per_tick = 0;
        c.types.insert("ADJ_BANK".into(), bank);
        let mut w = bench_world(&c).ok()?;
        w.spawn_unit(0, "ADJ_BANK", (12 * SCALE, 12 * SCALE))?;
        w.bench_set_resources(0, 25_000_000 * SCALE, 250_000_000 * SCALE);
        Some(w)
    };

    let spawn_ring = |w: &mut Skirmish, anchor: UnitId, giver: &str, count: usize| -> usize {
        let slots: Vec<(i64, i64)> =
            w.adjacency_ring_slots(anchor, giver).into_iter().filter(|&(_, ok)| ok).map(|(p, _)| p).collect();
        let mut placed = 0;
        for p in slots.into_iter().take(count) {
            if w.spawn_unit(0, giver, p).is_some() {
                placed += 1;
            }
        }
        placed
    };

    let ref_mult = |receiver: &str, givers: &[(&str, usize)], affect: AdjAffect| -> Option<f64> {
        let rt = cat.get(receiver)?;
        let mut gs = Vec::new();
        for &(gid, n) in givers {
            let gt = cat.get(gid)?;
            for _ in 0..n {
                gs.push(gt);
            }
        }
        Some(table.compute_state(rt, &gs).get(affect) as f64 / ADJ_PPM as f64)
    };

    let raw_econ = |id: &str, key: &str| -> Option<f64> {
        roots.get(id).and_then(|r| r.get("Economy")).and_then(|e| e.get_f64(key))
    };

    // 1. Factory build cost reduction (EnergyActive & MassActive): T1 Land Factory building UEL0201.
    for (label, giver, count, affect, is_energy) in [
        ("UEB0101 + 4x UEB1101 E-build", "UEB1101", 4usize, AdjAffect::EnergyActive, true),
        ("UEB0101 + 4x UEB1201 E-build", "UEB1201", 4, AdjAffect::EnergyActive, true),
        ("UEB0101 + 4x UEB1301 E-build", "UEB1301", 4, AdjAffect::EnergyActive, true),
        ("UEB0101 + 4x UEB1103 M-build", "UEB1103", 4, AdjAffect::MassActive, false),
    ] {
        let base_cost = raw_econ("UEL0201", if is_energy { "BuildCostEnergy" } else { "BuildCostMass" });
        let mult = ref_mult("UEB0101", &[(giver, count)], affect);
        if let (Some(cost), Some(m)) = (base_cost, mult) {
            let reference = (cost * m).max(1.0);
            let eng = (|| -> Option<f64> {
                let mut w = make_world(cat)?;
                let center = cat.get("UEB0101")?.snap_pos(256 * SCALE, 256 * SCALE);
                let fid = w.spawn_unit(0, "UEB0101", center)?;
                if spawn_ring(&mut w, fid, giver, count) != count {
                    return None;
                }
                w.step();
                let before_ids: Vec<UnitId> = w.units().map(|u| u.id).collect();
                if !w.apply_command_direct(0, Command::Produce { factory: fid, unit_type: "UEL0201".into(), count: 1 })
                {
                    return None;
                }
                let mut spent = 0i64;
                for _ in 0..2_000 {
                    let a0 = w.army(0)?;
                    let prev = if is_energy { a0.energy } else { a0.mass };
                    w.step();
                    let a1 = w.army(0)?;
                    let inc = if is_energy { a1.income_energy } else { a1.income_mass };
                    let now = if is_energy { a1.energy } else { a1.mass };
                    spent += (prev + inc) - now;
                    if w.units().any(|u| u.type_id == "UEL0201" && !before_ids.contains(&u.id)) {
                        return Some(spent as f64 / SCALE as f64);
                    }
                }
                None
            })();
            rows.push(AdjParityRow { label: label.into(), metric: Metric::new(label, reference, eng, 0.5, &[]) });
        }
    }

    // 2. Resource production boost (MassProduction & EnergyProduction).
    for (label, recv, giver, count, affect, is_energy) in [
        ("UEB1103 + 4x UEB1106 M-prod", "UEB1103", "UEB1106", 4usize, AdjAffect::MassProduction, false),
        ("UEB1202 + 4x UEB1106 M-prod", "UEB1202", "UEB1106", 4, AdjAffect::MassProduction, false),
        ("UEB1101 + 4x UEB1105 E-prod", "UEB1101", "UEB1105", 4, AdjAffect::EnergyProduction, true),
        ("UEB1102 + 4x UEB1105 E-prod", "UEB1102", "UEB1105", 4, AdjAffect::EnergyProduction, true),
    ] {
        let base_prod = raw_econ(recv, if is_energy { "ProductionPerSecondEnergy" } else { "ProductionPerSecondMass" });
        let mult = ref_mult(recv, &[(giver, count)], affect);
        if let (Some(bp), Some(m)) = (base_prod, mult) {
            let reference = bp * m;
            // Gross production of the receiver alone: army income with it minus the same layout
            // with it removed (the bench world has its own power plant; upkeep is not
            // production, so it is excluded from the mass / energy figure measured here).
            let income = |keep: bool| -> Option<i64> {
                let mut w = make_world(cat)?;
                let center = cat.get(recv)?.snap_pos(256 * SCALE, 256 * SCALE);
                let rid = w.spawn_unit(0, recv, center)?;
                if spawn_ring(&mut w, rid, giver, count) != count {
                    return None;
                }
                if !keep {
                    w.bench_unit_mut(rid)?.hp = 0;
                }
                w.run(2);
                let a = w.army(0)?;
                let upkeep = if keep {
                    let u = w.unit(rid)?;
                    let e = crate::ui_parity::unit_econ(&w, u);
                    if is_energy { e.upkeep_energy_tick } else { e.upkeep_mass_tick }
                } else {
                    0
                };
                Some(if is_energy { a.income_energy } else { a.income_mass } + upkeep)
            };
            let eng = (|| -> Option<f64> {
                let produced = income(true)? - income(false)?;
                Some(produced as f64 * TICKS_PER_SEC / SCALE as f64)
            })();
            rows.push(AdjParityRow { label: label.into(), metric: Metric::new(label, reference, eng, 0.05, &[]) });
        }
    }

    // 3. Maintenance upkeep reduction (Shield, Radar, T3 Mass Fabricator + production).
    for (label, recv, giver, count) in [
        ("UEB4202 + 4x UEB1201 E-upkeep", "UEB4202", "UEB1201", 4usize),
        ("UEB3101 + 4x UEB1101 E-upkeep", "UEB3101", "UEB1101", 4),
        ("UEB1303 + 4x UEB1301 E-upkeep", "UEB1303", "UEB1301", 4),
    ] {
        let base_upkeep = raw_econ(recv, "MaintenanceConsumptionPerSecondEnergy");
        let mult = ref_mult(recv, &[(giver, count)], AdjAffect::EnergyMaintenance);
        if let (Some(bu), Some(m)) = (base_upkeep, mult) {
            let reference = bu * m;
            // Energy change per tick with the receiver minus the same layout with the receiver
            // removed after placing the givers: isolates its (shield or structure) upkeep from
            // the givers' production, whichever path pays it.
            let delta = |keep: bool| -> Option<i64> {
                let mut w = make_world(cat)?;
                let center = cat.get(recv)?.snap_pos(256 * SCALE, 256 * SCALE);
                let rid = w.spawn_unit(0, recv, center)?;
                if spawn_ring(&mut w, rid, giver, count) != count {
                    return None;
                }
                if !keep {
                    w.bench_unit_mut(rid)?.hp = 0;
                }
                w.run(2);
                let prev = w.army(0)?.energy;
                w.step();
                Some(w.army(0)?.energy - prev)
            };
            let eng = (|| -> Option<f64> {
                let spent_per_tick = delta(false)? - delta(true)?;
                Some(spent_per_tick as f64 * TICKS_PER_SEC / SCALE as f64)
            })();
            rows.push(AdjParityRow { label: label.into(), metric: Metric::new(label, reference, eng, 0.5, &[]) });
        }
    }

    // 4. Energy weapon cost reduction & RateOfFire speedup (T2 Arty, T3 Heavy Arty, Ravager, Salvation).
    for (label_e, label_r, recv, giver, count, check_rof) in [
        ("UEB2303 + 4x UEB1201 E-shot", Some("UEB2303 + 4x UEB1201 cycle"), "UEB2303", "UEB1201", 4usize, true),
        ("UEB2302 + 4x UEB1301 E-shot", None, "UEB2302", "UEB1301", 4, false),
        ("XEB2306 + 4x UEB1101 E-shot", None, "XEB2306", "UEB1101", 4, false),
        ("XAB2307 + 4x UAB1301 E-shot", Some("XAB2307 + 4x UAB1301 cycle"), "XAB2307", "UAB1301", 4, true),
    ] {
        let Some(root) = roots.get(recv) else { continue };
        let Some(w0) = root
            .get("Weapon")
            .map(Value::table_list)
            .unwrap_or_default()
            .into_iter()
            .find(|w| w.get_f64("EnergyRequired").unwrap_or(0.0) > 0.0)
        else {
            continue;
        };
        let base_req = w0.get_f64("EnergyRequired").unwrap_or(0.0);
        let Some(m_e) = ref_mult(recv, &[(giver, count)], AdjAffect::EnergyWeapon) else { continue };
        let ref_e = base_req * m_e;
        let base_cycle = RefWeapon::from_blueprint(w0).map(|rw| rw.cycle as f64);
        let m_rof = ref_mult(recv, &[(giver, count)], AdjAffect::RateOfFire).unwrap_or(1.0);

        let measured = (|| -> Option<(f64, Option<f64>)> {
            let mut w = make_world(cat)?;
            let center = cat.get(recv)?.snap_pos(256 * SCALE, 256 * SCALE);
            let rid = w.spawn_unit(0, recv, center)?;
            if spawn_ring(&mut w, rid, giver, count) != count {
                return None;
            }
            let range = cat.get(recv)?.max_range();
            let dist = (range / 2).clamp(16 * SCALE, 200 * SCALE);
            let tpos = (center.0 + dist, center.1);
            let tid = w.spawn_unit(1, "UEL0201", tpos)?;
            w.bench_unit_mut(tid)?.fire_state = FireState::HoldFire;
            w.bench_unit_mut(tid)?.max_hp = 5_000_000 * SCALE;
            w.bench_unit_mut(tid)?.hp = 5_000_000 * SCALE;
            w.rebuild_spatial();
            // FA charges `EnergyRequired` once per fire cycle (a salvo), so cycles are counted
            // where the weapon's charge starts (`energy_debt` set); the energy spent between the
            // first and the fourth start is three full recharges (nothing else in the world
            // spends energy; `income_energy` is net of structure upkeep).
            let wi = w.unit(rid)?.weapons.iter().position(|x| x.energy_required > 0)?;
            let mut starts: Vec<u64> = Vec::new();
            let mut energy_spent = 0i64;
            // The weapon spawns owing its first charge (FA charges before the first salvo).
            let mut prev_debt = w.unit(rid)?.weapons[wi].energy_debt;
            for _ in 0..6_000 {
                let prev_e = w.army(0)?.energy;
                w.bench_hold(tid, tpos, None, true);
                w.step();
                let a = w.army(0)?;
                let tick_spent = (prev_e + a.income_energy) - a.energy;
                if !starts.is_empty() {
                    energy_spent += tick_spent;
                }
                let debt = w.unit(rid)?.weapons[wi].energy_debt;
                if debt > prev_debt {
                    starts.push(w.tick());
                    if starts.len() >= 4 {
                        let cycles = (starts.len() - 1) as f64;
                        let e_per_cycle = energy_spent as f64 / SCALE as f64 / cycles;
                        let avg_cycle = (starts.last()? - starts.first()?) as f64 / cycles;
                        return Some((e_per_cycle, Some(avg_cycle)));
                    }
                }
                prev_debt = debt;
            }
            None
        })();

        let (eng_e, eng_cycle) = match measured {
            Some((e, c)) => (Some(e), c),
            None => (None, None),
        };
        rows.push(AdjParityRow { label: label_e.into(), metric: Metric::new(label_e, ref_e, eng_e, 1.0, &[]) });
        if check_rof && let (Some(lbl), Some(bc)) = (label_r, base_cycle) {
            let ref_cycle = (bc * m_rof).round().max(1.0);
            rows.push(AdjParityRow { label: lbl.into(), metric: Metric::new(lbl, ref_cycle, eng_cycle, 1.0, &[]) });
        }
    }

    // 5. Negative control: diagonal / gapped Mass Storages around UEB1103 give 0 bonus.
    if let Some(base_m) = raw_econ("UEB1103", "ProductionPerSecondMass") {
        let eng = (|| -> Option<f64> {
            let mut w = make_world(cat)?;
            let c = cat.get("UEB1103")?.snap_pos(256 * SCALE, 256 * SCALE);
            w.spawn_unit(0, "UEB1103", c)?;
            // Four diagonal corner touches + four 1 m gapped storages: none share a positive edge.
            for (dx, dz) in [
                (2 * SCALE, 2 * SCALE),
                (-2 * SCALE, 2 * SCALE),
                (2 * SCALE, -2 * SCALE),
                (-2 * SCALE, -2 * SCALE),
                (3 * SCALE, 0),
                (-3 * SCALE, 0),
                (0, 3 * SCALE),
                (0, -3 * SCALE),
            ] {
                w.spawn_unit(0, "UEB1106", (c.0 + dx, c.1 + dz))?;
            }
            w.step();
            Some(w.army(0)?.income_mass as f64 * TICKS_PER_SEC / SCALE as f64)
        })();
        rows.push(AdjParityRow {
            label: "UEB1103 + diag/gap UEB1106 = 0%".into(),
            metric: Metric::new("UEB1103 + diag/gap UEB1106 = 0%", base_m, eng, 0.01, &[]),
        });
    }

    rows
}

/// Bucket a unit is hit in as a target.
/// Phase 197: reference death / crash values of one blueprint, parsed from the raw
/// `Weapon` table (never from the sim's `UnitType`): `((death dmg, radius),
/// (outer dmg, radius), (crash dmg, radius))`. FA runs `DeathWeapon` on death and
/// `DeathImpact` only when a falling aircraft impacts (`AirUnit.OnImpact`).
fn ref_death(root: &Value) -> ((f64, f64), (f64, f64), (f64, f64)) {
    let (mut death, mut outer, mut crash) = ((0.0, 0.0), (0.0, 0.0), (0.0, 0.0));
    for w in root.get("Weapon").map(Value::table_list).unwrap_or_default() {
        let label = w.get_str("Label").unwrap_or("");
        let f = |k: &str| w.get_f64(k).unwrap_or(0.0);
        if label == "DeathImpact" {
            if f("Damage") > crash.0 {
                crash = (f("Damage"), f("DamageRadius"));
            }
        } else if label == "DeathWeapon"
            || w.get_str("WeaponCategory") == Some("Death")
            || w.get_bool("FireOnDeath").unwrap_or(false)
        {
            let d = f("Damage").max(f("NukeInnerRingDamage"));
            let r = f("DamageRadius").max(f("NukeInnerRingRadius"));
            if d > death.0 {
                death = (d, r);
                outer = (f("NukeOuterRingDamage"), f("NukeOuterRingRadius"));
            }
        }
    }
    (death, outer, crash)
}

/// Phase 197: death-weapon and air-crash parity. One field row per FA unit whose
/// blueprint carries a death or crash entry (reference vs the catalog the sim
/// loaded), plus bench rows that kill real units: a T3 generator's blast on a
/// bystander, a storage chain reaction, and an air crash airborne vs landed.
pub fn measure_death_parity(roots: &BTreeMap<String, Value>, cat: &Catalog) -> Vec<AdjParityRow> {
    use crate::sim::SCALE;
    let mut rows = Vec::new();
    for (id, root) in roots {
        let Some(t) = cat.get(id) else { continue };
        let (death, outer, crash) = ref_death(root);
        let eng = (t.ext.death_damage, t.ext.death_radius, t.ext.death_outer, t.ext.crash_damage, t.ext.crash_radius);
        let fields: [(&str, f64, i64); 6] = [
            ("death dmg", death.0, eng.0),
            ("death radius", death.1, eng.1),
            ("death outer dmg", outer.0, eng.2.0),
            ("death outer radius", outer.1, eng.2.1),
            ("crash dmg", crash.0, eng.3),
            ("crash radius", crash.1, eng.4),
        ];
        for (name, reference, engine) in fields {
            if reference > 0.0 || engine > 0 {
                rows.push(AdjParityRow {
                    label: format!("death {id} {name}"),
                    metric: Metric::new(name, reference, Some(engine as f64 / SCALE as f64), 0.49, &[]),
                });
            }
        }
    }
    // Behavioural rows on a bench world (UEF ids; skipped without an FA catalog).
    if cat.get("UEB1301").is_some() && cat.get("UEL0401").is_some() {
        let dmg_on =
            |setup: &dyn Fn(&mut Skirmish) -> (crate::skirmish::UnitId, crate::skirmish::UnitId)| -> Option<f64> {
                let mut w = bench_world_for(cat, 0, 1).ok()?;
                let (dead, victim) = setup(&mut w);
                let max_hp = w.unit(victim)?.max_hp;
                w.script_unit_mut(dead)?.hp = 0;
                w.step();
                match w.unit(victim) {
                    Some(u) => Some((max_hp - u.hp) as f64 / SCALE as f64),
                    None => Some(max_hp as f64 / SCALE as f64),
                }
            };
        // T3 power generator (8000 / r10) dying next to another T3 generator
        // (9720 hp, unshielded, so the full blast lands on health).
        if let Some(e) = dmg_on(&|w: &mut Skirmish| {
            let b = w.spawn_unit(0, "UEB1301", (100 * SCALE, 100 * SCALE)).unwrap();
            let v = w.spawn_unit(1, "UEB1301", (103 * SCALE, 100 * SCALE)).unwrap();
            (b, v)
        }) {
            rows.push(AdjParityRow {
                label: "death UEB1301 blast on UEB1301".into(),
                metric: Metric::new("death blast", 8000.0, Some(e), 0.49, &[]),
            });
        }
        // Chain: one energy storage (2000 / r5, 500 hp) takes its neighbour with it.
        if let Ok(mut w) = bench_world_for(cat, 0, 1) {
            let a = w.spawn_unit(0, "UEB1105", (100 * SCALE, 100 * SCALE)).unwrap();
            let b = w.spawn_unit(0, "UEB1105", (103 * SCALE, 100 * SCALE)).unwrap();
            w.script_unit_mut(a).unwrap().hp = 0;
            w.step();
            w.step();
            let chained = if w.unit(b).is_none() { 1.0 } else { 0.0 };
            rows.push(AdjParityRow {
                label: "death UEB1105 chain kills neighbour".into(),
                metric: Metric::new("death chain", 1.0, Some(chained), 0.0, &[]),
            });
        }
        // Air crash: a T3 gunship (DeathImpact 500 / r1) dying airborne vs landed,
        // measured on an unshielded T3 generator underneath.
        for (name, airborne, reference) in [("airborne", true, 500.0), ("landed", false, 0.0)] {
            if let Some(e) = dmg_on(&|w: &mut Skirmish| {
                let p = w.spawn_unit(0, "UEA0304", (100 * SCALE, 100 * SCALE)).unwrap();
                let v = w.spawn_unit(1, "UEB1301", (100 * SCALE, 100 * SCALE)).unwrap();
                if !airborne {
                    w.script_unit_mut(p).unwrap().altitude = 0;
                }
                (p, v)
            }) {
                rows.push(AdjParityRow {
                    label: format!("crash UEA0304 {name} on UEB1301"),
                    metric: Metric::new("crash", reference, Some(e), 0.49, &[]),
                });
            }
        }
    }
    rows
}

fn victim_bucket(r: &RefUnit) -> Bucket {
    match r.class {
        UnitClass::Air => Bucket::Air,
        UnitClass::Naval => Bucket::Naval,
        UnitClass::Land => Bucket::Land,
    }
}

/// Reference unit of a structure / any blueprint for duels (structures are not in the
/// per-unit population but appear as duel targets).
pub fn ref_any(id: &str, root: &Value) -> Option<RefUnit> {
    RefUnit::from_blueprint(id, root).or_else(|| {
        let def = root.get("Defense");
        Some(RefUnit {
            id: id.to_string(),
            name: id.to_string(),
            tier: 1,
            class: UnitClass::Land,
            hp: def.and_then(|d| d.get_f64("MaxHealth"))?,
            regen: def.and_then(|d| d.get_f64("RegenRate")).unwrap_or(0.0),
            shield: 0.0,
            speed: 0.0,
            accel: 0.0,
            build_time: 0.0,
            weapons: root
                .get("Weapon")
                .map(Value::table_list)
                .unwrap_or_default()
                .into_iter()
                .filter_map(RefWeapon::from_blueprint)
                .collect(),
        })
    })
}

fn fmt_opt(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.2}")).unwrap_or_else(|| "-".into())
}

fn fmt_dev(m: &Metric) -> String {
    m.deviation().map(|d| format!("{:+.1}%", d * 100.0)).unwrap_or_else(|| "-".into())
}

/// Plain-text report.
pub fn render_text(rep: &Report) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "balance parity: {} units", rep.units.len());
    let _ = writeln!(
        s,
        "{:<8} {:<4} {:<5} {:<34} {:<8} {:>10} {:>10} {:>8} verdict",
        "unit", "tier", "class", "metric", "", "ref", "engine", "dev"
    );
    for u in &rep.units {
        let mut rows: Vec<(String, &Metric)> = u.dps.iter().map(|(b, m)| (format!("dps {}", b.label()), m)).collect();
        if let Some((v, m)) = &u.ttk {
            rows.push((format!("ttk vs {v}"), m));
        }
        for m in [&u.range, &u.speed, &u.accel, &u.build].into_iter().flatten() {
            rows.push((m.name.clone(), m));
        }
        for (name, m) in rows {
            let _ = writeln!(
                s,
                "{:<8} T{:<3} {:<5} {:<34} {:<8} {:>10} {:>10} {:>8} {} {}",
                u.id,
                u.tier,
                u.class.label(),
                name,
                "",
                format!("{:.2}", m.reference),
                fmt_opt(m.engine),
                fmt_dev(m),
                m.verdict.label(),
                m.reason
            );
        }
    }
    if !rep.duels.is_empty() {
        let _ = writeln!(s, "\nduels (A attacks B at 95% of A's range; reference TTK A->B / B->A):");
        for d in &rep.duels {
            let _ = writeln!(
                s,
                "  {} vs {} @ {:.1}: ref {}/{} -> {}; engine {} at {:.1}s{}",
                d.a,
                d.b,
                d.distance,
                fmt_opt(d.ref_ttk.0),
                fmt_opt(d.ref_ttk.1),
                d.ref_winner(),
                d.engine.0,
                d.engine.1,
                if d.engine.0 == d.ref_winner() { "" } else { "  <-- winner differs" }
            );
        }
    }
    if !rep.adjacency.is_empty() {
        let _ = writeln!(s, "\nadjacency parity ({} checks; ref from lua.scd + .bp):", rep.adjacency.len());
        for a in &rep.adjacency {
            let _ = writeln!(
                s,
                "  {:<36} ref {:>9.2}  engine {:>9}  {:>7}  {}",
                a.label,
                a.metric.reference,
                fmt_opt(a.metric.engine),
                fmt_dev(&a.metric),
                a.metric.verdict.label()
            );
        }
    }
    if !rep.death.is_empty() {
        let _ = writeln!(s, "\ndeath & crash parity ({} checks; Phase 197, ref from .bp weapons):", rep.death.len());
        for a in &rep.death {
            let _ = writeln!(
                s,
                "  {:<44} ref {:>9.2}  engine {:>9}  {:>7}  {}",
                a.label,
                a.metric.reference,
                fmt_opt(a.metric.engine),
                fmt_dev(&a.metric),
                a.metric.verdict.label()
            );
        }
    }
    if !rep.gameplay.is_empty() {
        let _ = writeln!(s, "\ngameplay parity ({} checks; Phase 152, ref from .bp + lua.scd):", rep.gameplay.len());
        for a in &rep.gameplay {
            let _ = writeln!(
                s,
                "  {:<44} ref {:>9.2}  engine {:>9}  {:>7}  {}",
                a.label,
                a.metric.reference,
                fmt_opt(a.metric.engine),
                fmt_dev(&a.metric),
                a.metric.verdict.label()
            );
        }
    }
    let (p, n) = rep.exit_counts();
    let count = |f: &dyn Fn(&Metric) -> bool| -> usize {
        rep.units
            .iter()
            .flat_map(|u| {
                u.dps
                    .iter()
                    .map(|x| &x.1)
                    .chain(u.ttk.as_ref().map(|x| &x.1))
                    .chain([&u.range, &u.speed, &u.accel, &u.build].into_iter().flatten())
            })
            .filter(|m| f(m))
            .count()
    };
    let _ = writeln!(
        s,
        "\nmetrics: {} ok, {} engine approximations, {} suspected bugs",
        count(&|m| m.verdict == Verdict::Within),
        count(&|m| m.verdict == Verdict::Approximation),
        count(&|m| m.verdict == Verdict::SuspectedBug)
    );
    let _ = writeln!(
        s,
        "exit: {p}/{n} armed T1-T3 land/air/naval units within {:.0}% on DPS and TTK ({:.1}%, target {:.0}%)",
        TOLERANCE * 100.0,
        rep.exit_share() * 100.0,
        EXIT_SHARE * 100.0
    );
    s
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push(' '),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn json_num(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite()).map(|x| format!("{x:.4}")).unwrap_or_else(|| "null".into())
}

fn json_metric(m: &Metric) -> String {
    format!(
        "{{\"reference\":{},\"engine\":{},\"deviation\":{},\"verdict\":{},\"reason\":{}}}",
        json_num(Some(m.reference)),
        json_num(m.engine),
        json_num(m.deviation()),
        json_str(m.verdict.label()),
        json_str(&m.reason)
    )
}

/// JSON report (`--json FILE`).
pub fn render_json(rep: &Report) -> String {
    let mut s = String::from("{\"units\":[");
    for (i, u) in rep.units.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(
            s,
            "{{\"id\":{},\"name\":{},\"tier\":{},\"class\":{},\"armed\":{},\"dps_ttk_ok\":{}",
            json_str(&u.id),
            json_str(&u.name),
            u.tier,
            json_str(u.class.label()),
            u.armed,
            u.dps_ttk_ok()
        );
        s.push_str(",\"dps\":{");
        for (k, (b, m)) in u.dps.iter().enumerate() {
            if k > 0 {
                s.push(',');
            }
            let _ = write!(s, "{}:{}", json_str(b.label()), json_metric(m));
        }
        s.push('}');
        if let Some((v, m)) = &u.ttk {
            let _ = write!(s, ",\"ttk\":{{\"victim\":{},\"metric\":{}}}", json_str(v), json_metric(m));
        }
        for m in [&u.range, &u.speed, &u.accel, &u.build].into_iter().flatten() {
            let _ = write!(s, ",{}:{}", json_str(&m.name), json_metric(m));
        }
        s.push('}');
    }
    s.push_str("],\"duels\":[");
    for (i, d) in rep.duels.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(
            s,
            "{{\"a\":{},\"b\":{},\"distance\":{},\"ref_ttk_a\":{},\"ref_ttk_b\":{},\"ref_winner\":{},\"engine_winner\":{},\"engine_secs\":{}}}",
            json_str(&d.a),
            json_str(&d.b),
            json_num(Some(d.distance)),
            json_num(d.ref_ttk.0),
            json_num(d.ref_ttk.1),
            json_str(d.ref_winner()),
            json_str(&d.engine.0),
            json_num(Some(d.engine.1))
        );
    }
    s.push_str("],\"adjacency\":[");
    for (i, a) in rep.adjacency.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(s, "{{\"label\":{},\"metric\":{}}}", json_str(&a.label), json_metric(&a.metric));
    }
    s.push_str("],\"death\":[");
    for (i, a) in rep.death.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(s, "{{\"label\":{},\"metric\":{}}}", json_str(&a.label), json_metric(&a.metric));
    }
    s.push_str("],\"gameplay\":[");
    for (i, a) in rep.gameplay.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(s, "{{\"label\":{},\"metric\":{}}}", json_str(&a.label), json_metric(&a.metric));
    }
    let (p, n) = rep.exit_counts();
    let _ = write!(s, "],\"exit\":{{\"passing\":{p},\"population\":{n},\"share\":{:.4}}}}}", rep.exit_share());
    s
}

/// `farust balance-parity [GAME_DIR] [--json FILE] [--units FILTER] [--threads N] [--quick]`.
pub fn cmd_balance_parity(args: &[String]) -> Result<(), String> {
    let flag = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let game_dir = (2..args.len())
        .find(|&i| {
            !args[i].starts_with("--")
                && !matches!(
                    args[i - 1].as_str(),
                    "--json" | "--units" | "--threads" | "--cross-faction" | "--vs" | "--tiers" | "--mod"
                )
        })
        .map(|i| std::path::PathBuf::from(&args[i]))
        .unwrap_or_else(crate::scd::default_game_dir);
    if args.iter().any(|a| a == "--cross-faction" || a == "--arty-dps") {
        return crate::faction_ttk::cmd(args, &game_dir);
    }
    if args.iter().any(|a| a == "--artillery") {
        // Phase 193: the artillery table and its parity checks.
        return crate::artillery_parity::cmd(&game_dir);
    }
    if args.iter().any(|a| a == "--gameplay") {
        // Phase 152: only the gameplay parity rows.
        let roots = read_roots(&game_dir)?;
        let cat = Catalog::from_roots_with_mods(&game_dir, roots.clone(), &[])?;
        let armor = crate::gameplay_parity::read_armor_table(&game_dir);
        let rep = Report {
            gameplay: crate::gameplay_parity::measure_gameplay_parity(&roots, &cat, &armor),
            ..Report::default()
        };
        print!("{}", render_text(&rep));
        return if rep.gameplay.iter().all(|r| r.metric.verdict == Verdict::Within) {
            Ok(())
        } else {
            Err("gameplay parity rows out of tolerance".into())
        };
    }
    let opts = Options {
        filter: flag("--units")
            .map(|f| f.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default(),
        threads: flag("--threads")
            .and_then(|t| t.parse().ok())
            .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get().min(8)).unwrap_or(4)),
        quick: args.iter().any(|a| a == "--quick"),
    };
    let rep = run(&game_dir, &opts)?;
    print!("{}", render_text(&rep));
    if let Some(path) = flag("--json") {
        std::fs::write(&path, render_json(&rep)).map_err(|e| format!("cannot write {path}: {e}"))?;
        println!("wrote {path}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "balance_parity_tests.rs"]
mod tests;
