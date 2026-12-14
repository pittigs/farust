//! Synthetic FA blueprints (no game data needed): a small but complete FA-like roster for
//! each built-in faction under the real FA ids (`UEL0201`, ...), with original stats.
//!
//! Written for the Phase 122 tests; Phase 118 moved it out of test code so the balance patch
//! pipeline (`farust balance-patch run --synthetic`) and its CI job can exercise the parity
//! harness and self-play gates without a Forged Alliance install.

use std::collections::BTreeMap;

use super::{FactionDef, builtin};
use crate::blueprint::{self, Value};

fn weapon(damage: u32, range: u32, rof: f32, indirect: bool) -> String {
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

/// A small but complete synthetic FA faction: the ten required slots with FA-like stats,
/// categories and build lists, so the Phase 24 roster derives the build tree from them.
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
            weapon(100, 22, 1.0, false)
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
            weapon(50, 26, 1.0, false)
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
            0 => (300, weapon(14, 20, 1.0, false), "Tank"),
            1 => (90, weapon(6, 18, 2.0, false), "Scout"),
            _ => (200, weapon(90, 32, 0.2, true), "Artillery"),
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

/// Synthetic blueprint roots of the four FA factions (keyed by upper-case id).
pub fn synthetic_fa_roots() -> BTreeMap<String, Value> {
    let mut roots = BTreeMap::new();
    for d in builtin() {
        synthetic_faction_roots(d, &mut roots);
    }
    roots
}
