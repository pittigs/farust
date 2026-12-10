//! Phase 122 tests: the FA factions as data, mod factions, re-skins, the wire table and the
//! exit matches (a fifth faction made of re-skinned units plays a full AI-vs-AI skirmish).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::jobs::WorkerPool;
use crate::pathfinding::PathGrid;
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Catalog, GameResult, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

/// The pre-Phase-122 hard-coded tables (`FACTION_TABLE`, `EXTENDED_FACTIONS`,
/// `PHASE18_EXTRAS`), kept here as the reference the data files must reproduce.
#[rustfmt::skip]
const OLD_CORE: [(&str, [&str; 10]); 4] = [
    ("uef", ["UEL0001", "UEB0101", "UEB1103", "UEB1101", "UEB2101", "UEB3101", "UEL0105", "UEL0201", "UEL0106", "UEL0103"]),
    ("cybran", ["URL0001", "URB0101", "URB1103", "URB1101", "URB2101", "URB3101", "URL0105", "URL0107", "URL0106", "URL0103"]),
    ("aeon", ["UAL0001", "UAB0101", "UAB1103", "UAB1101", "UAB2101", "UAB3101", "UAL0105", "UAL0201", "UAL0106", "UAL0103"]),
    ("seraphim", ["XSL0001", "XSB0101", "XSB1103", "XSB1101", "XSB2101", "XSB3101", "XSL0105", "XSL0201", "XSL0101", "XSL0103"]),
];

/// `air_fac naval_fac hydro m_sto e_sto shield aa tac_msl strat_msl tmd smd exp t2_fac t3_fac
/// t2_air_fac t3_air_fac t2_nav_fac t3_nav_fac t2_mex t3_mex t2_pgen t3_pgen t3_shield t2_aa
/// t2_eng t3_eng | t2_land | t3_land | air | naval | extra producible | extra buildable`.
#[rustfmt::skip]
const OLD_EXT: [&str; 4] = [
    "UEB0102 UEB0103 UEB1102 UEB1106 UEB1105 UEB4202 UEB2104 UEB2108 UEB2305 UEB4201 UEB4302 UEL0401 UEB0201 UEB0301 UEB0202 UEB0302 UEB0203 UEB0303 UEB1202 UEB1302 UEB1201 UEB1301 UEB4301 UEB2204 UEL0208 UEL0309 | UEL0202 | UEL0303 | UEA0102 UEA0103 UEA0203 UEA0304 | UES0103 UES0201 UES0302 | UEA0107 UEA0104 | UEB4203",
    "URB0102 URB0103 URB1102 URB1106 URB1105 URB4202 URB2104 URB2108 URB2305 URB4201 URB4302 URL0402 URB0201 URB0301 URB0202 URB0302 URB0203 URB0303 URB1202 URB1302 URB1201 URB1301 URB4204 URB2204 URL0208 URL0309 | URL0202 | URL0303 | URA0102 URA0103 URA0203 URA0304 | URS0103 URS0201 URS0302 | URA0107 URA0104 URL0306 | URB4203",
    "UAB0102 UAB0103 UAB1102 UAB1106 UAB1105 UAB4202 UAB2104 UAB2108 UAB2305 UAB4201 UAB4302 UAL0401 UAB0201 UAB0301 UAB0202 UAB0302 UAB0203 UAB0303 UAB1202 UAB1302 UAB1201 UAB1301 UAB4301 UAB2204 UAL0208 UAL0309 | UAL0202 | UAL0303 | UAA0102 UAA0103 UAA0203 UAA0304 | UAS0103 UAS0201 UAS0302 | UAA0107 UAA0104 | UAB4203",
    "XSB0102 XSB0103 XSB1102 XSB1106 XSB1105 XSB4202 XSB2104 XSB2108 XSB2305 XSB4201 XSB4302 XSL0401 XSB0201 XSB0301 XSB0202 XSB0302 XSB0203 XSB0303 XSB1202 XSB1302 XSB1201 XSB1301 XSB4301 XSB2204 XSL0208 XSL0309 | XSL0202 | XSL0303 | XSA0102 XSA0103 XSA0203 XSA0304 | XSS0103 XSS0201 XSS0302 | XSA0107 XSA0104 | XSB4203",
];

/// The old catalog's load order: `(id, role)` per faction, exactly as `Catalog::from_roots`
/// walked the tables before Phase 122.
fn old_load_plan(fi: usize) -> Vec<(String, Role)> {
    use Role::*;
    let (_, core) = OLD_CORE[fi];
    let roles = [Commander, Factory, Extractor, Generator, PointDefense, Radar, Engineer, Mobile, Mobile, Mobile];
    let mut out: Vec<(String, Role)> = core.iter().zip(roles).map(|(i, r)| (i.to_string(), r)).collect();
    let parts: Vec<Vec<&str>> = OLD_EXT[fi].split('|').map(|p| p.split_whitespace().collect()).collect();
    let ext_roles = [
        AirFactory,
        NavalFactory,
        Hydro,
        MassStorage,
        EnergyStorage,
        Shield,
        AntiAir,
        MissileSilo,
        MissileSilo,
        MissileDefense,
        MissileDefense,
        Experimental,
        Factory,
        Factory,
        AirFactory,
        AirFactory,
        NavalFactory,
        NavalFactory,
        Extractor,
        Extractor,
        Generator,
        Generator,
        Shield,
        AntiAir,
        Engineer,
        Engineer,
    ];
    out.extend(parts[0].iter().zip(ext_roles).map(|(i, r)| (i.to_string(), r)));
    for p in &parts[1..5] {
        out.extend(p.iter().map(|i| (i.to_string(), Mobile)));
    }
    out.extend(parts[5].iter().map(|i| (i.to_string(), Mobile)));
    out.extend(parts[6].iter().map(|i| (i.to_string(), Radar)));
    out
}

#[test]
fn builtin_data_reproduces_the_pre_phase122_tables() {
    let defs = builtin();
    assert_eq!(defs.len(), FA_FACTION_COUNT);
    for (fi, d) in defs.iter().enumerate() {
        assert_eq!(d.key, OLD_CORE[fi].0, "wire id {fi}");
        assert_eq!(d.wire_id as usize, fi);
        assert!(d.is_builtin() && d.mechanics.is_standard() && d.base.is_empty());
        let plan: Vec<(String, Role)> = d.roster.load_plan().iter().map(|(i, r, _)| (i.to_string(), *r)).collect();
        assert_eq!(plan, old_load_plan(fi), "{} load plan", d.key);
        // Slots the old `Faction` struct exposed.
        let f = crate::skirmish::Faction::from_def(d);
        let (_, core) = OLD_CORE[fi];
        assert_eq!(
            [&f.commander, &f.factory, &f.extractor, &f.generator, &f.point_defense, &f.radar, &f.engineer],
            core[..7].iter().collect::<Vec<_>>()[..]
        );
        assert_eq!(f.land_units, core[7..]);
        assert_eq!(
            d.roster.extra_producible,
            OLD_EXT[fi].split('|').nth(5).unwrap().split_whitespace().collect::<Vec<_>>()
        );
        assert_eq!(d.voice, d.key);
        assert_eq!(d.effects, d.key);
        assert!(d.theme.is_some());
    }
    // Lobby order: UEF, Aeon, Cybran, Seraphim (the settings' FACTION_KEYS).
    let keys: Vec<String> = lobby_entries(builtin()).into_iter().map(|(k, _)| k).collect();
    assert_eq!(keys, crate::settings::FACTION_KEYS);
    // Content hashes are stable per file and distinct.
    let hs: BTreeSet<u64> = defs.iter().map(|d| d.content_hash).collect();
    assert_eq!(hs.len(), 4);
}

/// The scene theme for FA keys comes from the data and keeps the pre-Phase-122 colours.
#[test]
fn fa_themes_come_from_data() {
    let t = crate::scene::faction_theme("cybran");
    assert_eq!(t.name, "Cybran");
    assert_eq!(t.primary, [0.88, 0.20, 0.18, 1.0]);
    assert_eq!(t.panel_bg, [0.12, 0.05, 0.06, 0.86]);
    let u = crate::scene::faction_theme("UEF");
    assert_eq!(u.accent, [0.52, 0.88, 1.00, 1.0]);
}

// ---------------------------------------------------------------------------
// Synthetic FA blueprints (no game data needed)
// ---------------------------------------------------------------------------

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

pub(crate) fn synthetic_fa_roots() -> BTreeMap<String, Value> {
    let mut roots = BTreeMap::new();
    for d in builtin() {
        synthetic_faction_roots(d, &mut roots);
    }
    roots
}

/// The test mod: "Vanguard Compact", the UEF tree re-skinned under `VN` ids, with the Aeon
/// ACU picked as its commander (only two of its enhancements kept), its own colours,
/// Cybran's announcer and a Construction / Economy hook variant.
const VANGUARD: &str = "\
-- Phase 122 exit test mod: a fifth faction made of re-skinned FA units, data only.
FactionBlueprint {
    Key = 'vanguard',
    Name = 'Vanguard Compact',
    Description = 'UEF hulls under new colours, led by a captured Aeon commander.',
    Category = 'VANGUARD',
    Base = 'uef',
    Reskin = {
        { Source = 'UEF', Prefixes = { { 'UE', 'VN' }, { 'XE', 'VX' }, { 'DE', 'VD' } } },
    },
    Units = {
        { Id = 'VNL0001', From = 'UAL0001', Name = 'Vanguard Warden', Enhancements = { 'Shield', 'ResourceAllocation' } },
    },
    Names = { VNL0201 = 'Rampart Tank', VNL0105 = 'Vanguard Engineer' },
    Mechanics = {
        Economy = { Kind = 'Scaled', MassPct = 100, EnergyPct = 110 },
        Construction = { Kind = 'Scaled', BuildRatePct = 110 },
        Movement = 'Standard',
    },
    Theme = { Primary = '#C8A040', Border = '#E0C060', Accent = '#60E0C0', PanelBg = { 0.10, 0.08, 0.04, 0.86 } },
    Voice = 'cybran',
}
";

fn vanguard_mod() -> crate::mods::Mod {
    crate::mods::Mod::from_memory(
        "name = \"Vanguard Compact\"\nuid = \"vanguard-test\"\nversion = \"1\"\n",
        vec![("factions/vanguard.bp".into(), VANGUARD.into())],
        "vanguard",
    )
}

#[test]
fn mod_faction_parses_with_base_reskin_and_hooks() {
    let m = vanguard_mod();
    // The faction file is not a unit blueprint.
    assert!(m.blueprints().unwrap().is_empty());
    let reg = registry(std::slice::from_ref(&m)).unwrap();
    assert_eq!(reg.len(), 5);
    let v = &reg[4];
    assert_eq!((v.key.as_str(), v.wire_id, v.category.as_str()), ("vanguard", 4, "VANGUARD"));
    assert_eq!(v.source, FactionSource::Mod { name: "Vanguard Compact".into(), uid: "vanguard-test".into() });
    // Base roster mapped onto the re-skinned ids; the ACU slot is the Aeon pick.
    assert_eq!(v.roster.commander, "VNL0001");
    assert_eq!(v.roster.factory, "VNB0101");
    assert_eq!(v.roster.land_units, ["VNL0201", "VNL0106", "VNL0103"]);
    assert_eq!(v.roster.extra_producible, ["VNA0107", "VNA0104"]);
    assert_eq!(v.opening_acu, builtin_def("uef").unwrap().opening_acu, "AI tables inherited from the base");
    assert_eq!(v.voice, "cybran");
    assert_eq!(v.effects, "uef");
    assert_eq!(v.mechanics.economy, EconomyRule::Scaled { mass_pct: 100, energy_pct: 110 });
    assert_eq!(v.mechanics.construction, ConstructionRule::Scaled { build_rate_pct: 110 });
    assert!(v.mechanics.construction.allows_site());
    let t = v.theme.unwrap();
    assert!((t.primary[0] - 200.0 / 255.0).abs() < 1e-6 && t.panel_bg == [0.10, 0.08, 0.04, 0.86]);
    // Shows up in the faction list after the FA four.
    let names: Vec<String> = lobby_entries(&reg).into_iter().map(|(_, n)| n).collect();
    assert_eq!(names, ["UEF", "Aeon", "Cybran", "Seraphim", "Vanguard Compact"]);
    // The content hash follows the file and the mod.
    let mut m2 = vanguard_mod();
    m2.files[0].1 = m2.files[0].1.replace("110 }", "120 }");
    m2.hash ^= 1;
    assert_ne!(registry(&[m2]).unwrap()[4].content_hash, v.content_hash);
}

#[test]
fn bad_faction_files_are_refused_with_a_reason() {
    let reg = |text: &str| {
        let m = crate::mods::Mod::from_memory("name = \"x\"", vec![("factions/x.bp".into(), text.into())], "x");
        registry(&[m]).map(|_| ())
    };
    let ok = "FactionBlueprint { Key = 'x', Category = 'XFAC', Base = 'cybran' }";
    assert!(reg(ok).is_ok());
    let e = reg("FactionBlueprint { Key = 'uef', Category = 'XFAC', Base = 'cybran' }").unwrap_err();
    assert!(e.contains("declared twice"), "{e}");
    let e = reg("FactionBlueprint { Key = 'x', Category = 'XFAC' }").unwrap_err();
    assert!(e.contains("Roster.Commander missing"), "{e}");
    let e = reg("FactionBlueprint { Key = 'x', Category = 'XFAC', Base = 'nomads' }").unwrap_err();
    assert!(e.contains("not an FA faction"), "{e}");
    let e =
        reg("FactionBlueprint { Key = 'x', Category = 'XFAC', Base = 'uef', Roster = { Tanks = 'A' } }").unwrap_err();
    assert!(e.contains("unknown Roster slot 'Tanks'"), "{e}");
    let e = reg("FactionBlueprint { Key = 'x', Base = 'uef' }").unwrap_err();
    assert!(e.contains("Category missing"), "{e}");
    let e = reg("FactionBlueprint { Key = 'x', Category = 'X', Base = 'uef', Mechanics = { Economy = 'Biomass' } }")
        .unwrap_err();
    assert!(e.contains("unknown Economy rule"), "{e}");
    let e = reg("FactionBlueprint { Key = 'x', Category = 'X', Base = 'uef', Ai = { OpeningAcu = { 'Nuke' } } }")
        .unwrap_err();
    assert!(e.contains("unknown AI opening step 'Nuke'"), "{e}");
    let e = reg("FactionBlueprint { Key = 'x', Category = 'X', Base = 'uef', Voice = 'klingon' }").unwrap_err();
    assert!(e.contains("not an FA set"), "{e}");
}

/// Phase 155: `Ai.ReactArty` is data — the FA factions ship the identical curve, a mod
/// faction can override or inherit it, bad values are refused, and the curve ramps.
#[test]
fn react_ai_table_is_data_with_a_generic_default() {
    for key in ["uef", "cybran", "aeon", "seraphim"] {
        assert_eq!(builtin_def(key).unwrap().react_ai, Some(ReactAi::DEFAULT), "{key}");
    }
    let reg = |text: &str| {
        let m = crate::mods::Mod::from_memory("name = \"x\"", vec![("factions/x.bp".into(), text.into())], "x");
        registry(&[m])
    };
    let custom = reg("FactionBlueprint { Key = 'x', Category = 'XFAC', Base = 'cybran', \
         Ai = { ReactArty = { ArtyMinDps = 10, ArtyFullDps = 50, ArtyWeight = 33 } } }")
    .unwrap();
    assert_eq!(custom[4].react_ai, Some(ReactAi { arty_min_dps: 10, arty_full_dps: 50, arty_weight: 33 }));
    // Without the table a mod faction inherits its Base's (here: the FA curve).
    let inherit = reg("FactionBlueprint { Key = 'x', Category = 'XFAC', Base = 'cybran' }").unwrap();
    assert_eq!(inherit[4].react_ai, Some(ReactAi::DEFAULT));
    let e = reg("FactionBlueprint { Key = 'x', Category = 'X', Base = 'uef', \
         Ai = { ReactArty = { ArtyMinDps = -1 } } }")
    .unwrap_err();
    assert!(e.contains("Ai.ReactArty"), "{e}");
    // The curve: nothing below the trigger, full weight at FullDps, monotone between.
    let c = ReactAi::DEFAULT;
    assert_eq!(c.arty_weight_at(24), 0);
    assert!(c.arty_weight_at(40) > 0 && c.arty_weight_at(40) < c.arty_weight);
    assert_eq!(c.arty_weight_at(170), c.arty_weight);
    assert_eq!(c.arty_weight_at(9_999), c.arty_weight);
    assert!(c.arty_weight_at(60) < c.arty_weight_at(120));
}

#[test]
fn reskin_clones_blueprints_under_the_new_category_and_ids() {
    let mut roots = synthetic_fa_roots();
    let reg = registry(&[vanguard_mod()]).unwrap();
    let art = apply_reskins(&mut roots, &reg).unwrap();
    // UEF units cloned; the UEF ACU is replaced by the Aeon pick.
    assert_eq!(art.get("VNB0101").map(String::as_str), Some("UEB0101"));
    assert_eq!(art.get("VNL0001").map(String::as_str), Some("UAL0001"));
    assert!(!art.values().any(|v| v == "UEL0001"), "the UEF ACU is not cloned: {art:?}");
    let acu = &roots["VNL0001"];
    let cats = acu.get("Categories").unwrap().string_list();
    assert!(cats.contains(&"VANGUARD".to_string()) && !cats.contains(&"AEON".to_string()), "{cats:?}");
    assert_eq!(
        acu.get("Economy").unwrap().get("BuildableCategory").unwrap().string_list(),
        ["BUILTBYCOMMANDER VANGUARD"]
    );
    assert_eq!(acu.get_str("Description"), Some("Vanguard Warden"));
    let fac = &roots["VNB0101"];
    assert_eq!(
        fac.get("Economy").unwrap().get("BuildableCategory").unwrap().string_list(),
        ["BUILTBYTIER1FACTORY VANGUARD MOBILE LAND"]
    );
    assert_eq!(roots["VNL0201"].get_str("Description"), Some("Rampart Tank"));
    // Sources untouched.
    assert!(roots["UEB0101"].get("Categories").unwrap().string_list().contains(&"UEF".to_string()));
    // Enhancement whitelist.
    let mut r2 = BTreeMap::new();
    r2.insert(
        "UAL0001".to_string(),
        blueprint::parse_blueprint(
            "UnitBlueprint { Categories = {'AEON','COMMAND'}, Enhancements = { Slots = { LCH = {} }, Shield = { Slot = 'Back' }, \
             ShieldRemove = { Slot = 'Back' }, Teleporter = { Slot = 'Back' }, ResourceAllocation = { Slot = 'RCH' } } }",
        )
        .unwrap(),
    );
    let only_pick = "FactionBlueprint { Key = 'p', Category = 'PF', Base = 'aeon', \
        Units = { { Id = 'PFL0001', From = 'UAL0001', Enhancements = { 'Shield' } } }, Roster = { Commander = 'PFL0001' } }";
    let m = crate::mods::Mod::from_memory("name = \"p\"", vec![("factions/p.bp".into(), only_pick.into())], "p");
    apply_reskins(&mut r2, &registry(&[m]).unwrap()).unwrap();
    let keys: Vec<&str> = r2["PFL0001"].get("Enhancements").unwrap().keyed_tables().iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, ["Slots", "Shield", "ShieldRemove"]);
    // A clone id that already exists is refused.
    let clash = "FactionBlueprint { Key = 'c', Category = 'CF', Base = 'uef', Units = { { Id = 'URL0001', From = 'UAL0001' } } }";
    let m = crate::mods::Mod::from_memory("name = \"c\"", vec![("factions/c.bp".into(), clash.into())], "c");
    let mut r3 = synthetic_fa_roots();
    let e = apply_reskins(&mut r3, &registry(&[m]).unwrap()).unwrap_err();
    assert!(e.contains("already exists"), "{e}");
}

#[test]
fn wire_table_roundtrips_and_detects_mismatches() {
    let reg = registry(&[vanguard_mod()]).unwrap();
    let w = wire_entries(&reg, [0usize, 4, 1, 4]);
    assert_eq!(w, vec![FactionWire { wire_id: 4, key: "vanguard".into(), hash: reg[4].content_hash }]);
    assert!(wire_entries(&reg, [0usize, 1, 2, 3]).is_empty(), "FA factions are never listed");
    let mut buf = Vec::new();
    encode_wire(&mut buf, &w);
    let mut pos = 0;
    assert_eq!(decode_wire(&buf, &mut pos).unwrap(), w);
    assert_eq!(pos, buf.len());
    let mut bad = buf.clone();
    bad[1] = 2; // wire id 2 is an FA faction
    assert!(decode_wire(&bad, &mut 0).is_err());
    assert!(decode_wire(&buf[..buf.len() - 1], &mut 0).is_err());

    let cat =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), synthetic_fa_roots(), &[vanguard_mod()]).unwrap();
    assert_eq!(catalog_wire_entries(&cat, [4usize]), w);
    verify_wire(&cat, &w).unwrap();
    let mut other = w.clone();
    other[0].hash ^= 1;
    assert!(verify_wire(&cat, &other).unwrap_err().contains("faction mismatch"));
    let fa_only = Catalog::from_roots_with_mods(Path::new("/nonexistent"), synthetic_fa_roots(), &[]).unwrap();
    assert!(verify_wire(&fa_only, &w).unwrap_err().contains("does not have"));
}

/// The FA catalog built through the registry: the four factions keep their wire ids, keys,
/// slots and derived playable sets.
#[test]
fn synthetic_fa_catalog_and_fifth_faction_catalog() {
    let fa = Catalog::from_roots_with_mods(Path::new("/nonexistent"), synthetic_fa_roots(), &[]).unwrap();
    let keys: Vec<&str> = fa.factions.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys, ["uef", "cybran", "aeon", "seraphim"]);
    for (fi, key) in keys.iter().enumerate() {
        let ids: Vec<&str> = fa.faction_roster(fi).iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids.len(), 10, "{key}: {ids:?}");
    }
    let cat =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), synthetic_fa_roots(), &[vanguard_mod()]).unwrap();
    assert_eq!(cat.factions.len(), 5);
    // FA factions are unaffected by the mod faction.
    for fi in 0..4 {
        assert_eq!(cat.factions[fi], fa.factions[fi]);
        assert_eq!(cat.faction_roster(fi).len(), 10);
    }
    let v = &cat.factions[4];
    assert_eq!(v.key, "vanguard");
    assert_eq!(cat.faction_index("Vanguard"), Some(4));
    let roster: Vec<&str> = cat.faction_roster(4).iter().map(|t| t.id.as_str()).collect();
    assert_eq!(roster.len(), 10, "{roster:?}");
    assert!(roster.iter().all(|id| id.starts_with("VN")), "{roster:?}");
    // Build trees derived from the re-skinned categories.
    assert!(cat.builder_can_build("VNL0001", "VNB0101"), "re-skinned Aeon ACU builds the Vanguard factory");
    assert!(!cat.builder_can_build("VNL0001", "UEB0101"), "but not the UEF one");
    assert!(cat.builder_can_produce("VNB0101", "VNL0105"));
    assert!(!cat.builder_can_produce("UEB0101", "VNL0105"));
    // The ACU is the Aeon one (its art too).
    assert_eq!(cat.art_id("VNL0001"), "UAL0001");
    assert_eq!(cat.get("VNL0001").unwrap().max_hp, cat.get("UAL0001").unwrap().max_hp);
    // Mechanic hooks applied to the faction's own units only.
    let (vp, up) = (cat.get("VNB1101").unwrap(), cat.get("UEB1101").unwrap());
    assert_eq!(vp.energy_per_tick, up.energy_per_tick * 110 / 100);
    assert_eq!(cat.get("VNB1103").unwrap().mass_per_tick, cat.get("UEB1103").unwrap().mass_per_tick);
    assert_eq!(cat.get("VNL0105").unwrap().build_rate, cat.get("UEL0105").unwrap().build_rate * 110 / 100);
    assert_eq!(cat.get("UEL0105").unwrap().build_rate, fa.get("UEL0105").unwrap().build_rate);
    // HUD palette recoloured from the mod theme; FA palettes unchanged.
    let p = crate::ui_kit::ClassicPalette::for_faction(v);
    assert_eq!(p.accent, v.def.as_ref().unwrap().theme.unwrap().accent);
    assert_eq!(
        crate::ui_kit::ClassicPalette::for_faction(&cat.factions[1]).accent,
        crate::ui_kit::ClassicPalette::for_faction_key("cybran").accent
    );
}

/// Runs a full AI-vs-AI match until a result (or `cap` ticks); returns (result, ticks, hash).
fn play_out(mut w: Skirmish, diffs: &[Difficulty], threads: usize, cap: u64) -> (Option<GameResult>, u64, u64) {
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    let n = w.armies().len();
    let mut ais: Vec<ScriptedAi> =
        (0..n).map(|a| ScriptedAi::with_difficulty(a as u8, diffs[a % diffs.len()])).collect();
    while w.tick() < cap && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
    }
    (w.result(), w.tick(), w.state_hash())
}

const SYN_DIFFS: &[Difficulty] = &[Difficulty::Hard, Difficulty::Easy];

fn synthetic_world(seed: u64) -> Skirmish {
    let cat =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), synthetic_fa_roots(), &[vanguard_mod()]).unwrap();
    let u = SCALE;
    let mut mass = Vec::new();
    for (bx, by) in [(60i64, 60i64), (450, 450)] {
        for (dx, dy) in [(-18, -10), (18, -10), (-12, 20), (14, 22), (30, 0), (-30, 4)] {
            mass.push(((bx + dx) * u, (by + dy) * u));
        }
    }
    for (x, y) in [(256, 120), (120, 256), (392, 256), (256, 392)] {
        mass.push((x * u, y * u));
    }
    Skirmish::new(
        cat,
        PathGrid::new(128, 128, 4 * u),
        (512 * u, 512 * u),
        mass,
        &[
            ArmySetup { name: "ARMY_1".into(), faction: 4, start: (60 * u, 60 * u), team: 0 },
            ArmySetup { name: "ARMY_2".into(), faction: 1, start: (450 * u, 450 * u), team: 1 },
        ],
        seed,
    )
    .unwrap()
}

/// Phase 122 exit (synthetic, always runs): the mod's fifth faction (re-skinned units, data
/// only) plays a hard-AI skirmish against Cybran to completion, deterministically on 1 and 4
/// threads.
#[test]
fn phase122_exit_fifth_faction_plays_ai_vs_ai_synthetic() {
    let w = synthetic_world(122);
    assert_eq!(w.faction(0).unwrap().key, "vanguard");
    assert_eq!(w.commander_of(0).unwrap().type_id, "VNL0001");
    let (r1, t1, h1) = play_out(synthetic_world(122), SYN_DIFFS, 1, 60_000);
    assert!(r1.is_some(), "match did not finish in {t1} ticks");
    let (r4, t4, h4) = play_out(synthetic_world(122), SYN_DIFFS, 4, 60_000);
    assert_eq!((r1, t1, h1), (r4, t4, h4), "1 thread vs 4 threads");
    eprintln!("synthetic vanguard vs cybran: {r1:?} at tick {t1}, hash {h1:016x}");
}

/// Phase 122 exit with FA data (skipped without it): the Vanguard mod re-skins the real UEF
/// tree with the real Aeon ACU and plays hard AI vs hard-AI Cybran on a real map to the end,
/// 1 thread == 4 threads.
#[test]
fn phase122_exit_fifth_faction_plays_ai_vs_ai_fa_data() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return;
    }
    let roots = Catalog::read_blueprints(&game_dir).unwrap();
    let cat = Catalog::from_roots_with_mods(&game_dir, roots, &[vanguard_mod()]).unwrap();
    let Ok(map) = crate::skirmish::MapContext::load(&game_dir, "SCMP_013") else {
        return;
    };
    let vi = cat.faction_index("vanguard").unwrap();
    assert_eq!(vi, 4);
    let roster = cat.faction_roster(vi);
    assert!(roster.len() >= 60, "re-skinned UEF tree: {} units", roster.len());
    let uef = cat.faction_roster(0).len();
    assert!(roster.len() + 5 >= uef, "vanguard {} vs uef {uef}", roster.len());
    let acu = cat.get("VNL0001").unwrap();
    let names: Vec<&str> = acu.ext.enhancements.iter().map(|e| e.name.as_str()).collect();
    assert!(
        names.contains(&"Shield") && names.contains(&"ResourceAllocation") && !names.contains(&"Teleporter"),
        "{names:?}"
    );
    let mk = || Skirmish::on_map(cat.clone(), &map, &[(0, vi), (1, 1)], 7).unwrap();
    let (r1, t1, h1) = play_out(mk(), &[Difficulty::Hard], 1, 72_000);
    assert!(r1.is_some(), "FA-data match did not finish in {t1} ticks");
    let (r4, t4, h4) = play_out(mk(), &[Difficulty::Hard], 4, 72_000);
    assert_eq!((r1, t1, h1), (r4, t4, h4), "1 thread vs 4 threads");
    eprintln!("FA vanguard vs cybran on SCMP_013: {r1:?} at tick {t1}, hash {h1:016x}");
}

/// Phase 128: every FA and original content faction has lore/tagline/playstyle, original
/// factions declare their own voice sets (no FA reuse), and custom UI themes apply only to
/// non-FA factions (FA factions fall back to the FA look).
#[test]
fn phase128_faction_lore_themes_and_original_voices() {
    let reg = presentation_registry();
    assert!(reg.len() >= 7, "expected 4 FA + 3 original factions, got {}", reg.len());
    for d in &reg {
        assert!(!d.lore_text().is_empty(), "{}: missing lore", d.key);
        assert!(!d.tagline.is_empty(), "{}: missing tagline", d.key);
        assert!(!d.playstyle.is_empty(), "{}: missing playstyle", d.key);
        assert!(d.theme.is_some(), "{}: missing theme", d.key);
        let f = crate::skirmish::Faction::from_def(d);
        if d.is_builtin() {
            assert!(!d.has_original_voice(), "{}: FA voice", d.key);
            assert!(
                crate::ui_kit::ClassicPalette::custom_tint_for_faction(&f).is_none(),
                "{}: FA falls back to FA Modern look",
                d.key
            );
        } else {
            assert!(d.has_original_voice(), "{}: original faction must not reuse FA voice", d.key);
            assert_eq!(d.voice, d.key, "{}: Voice should match key", d.key);
            let tint = crate::ui_kit::ClassicPalette::custom_tint_for_faction(&f)
                .unwrap_or_else(|| panic!("{}: missing custom UI theme tint", d.key));
            assert_eq!(tint.border_outer, d.theme.unwrap().border);
            assert_eq!(tint.accent, d.theme.unwrap().accent);
        }
    }
    // Distinct border/accent colours across the three original factions.
    let bloom = crate::ui_kit::ClassicPalette::for_faction_key("bloom");
    let rustborn = crate::ui_kit::ClassicPalette::for_faction_key("rustborn");
    let lattice = crate::ui_kit::ClassicPalette::for_faction_key("lattice");
    assert_ne!(bloom.border_outer, rustborn.border_outer);
    assert_ne!(bloom.border_outer, lattice.border_outer);
    assert_ne!(rustborn.border_outer, lattice.border_outer);
}

/// Phase 177: packaged builds find the content package next to the executable, under the
/// prefix's `share/farust` (AppImage / Flatpak) and in a macOS bundle's `Resources`; the
/// checkout still works for development.
#[test]
fn content_package_is_found_next_to_the_executable_and_in_share_dirs() {
    let near = content_dirs_near_exe(Path::new("/app/bin"));
    assert_eq!(near[0], Path::new("/app/bin/content/farust-content"));
    assert_eq!(near[1], Path::new("/app/share/farust/content/farust-content"));
    if cfg!(target_os = "macos") {
        assert_eq!(near[2], Path::new("/app/Resources/content/farust-content"));
    } else {
        assert_eq!(near.len(), 2);
    }
    let all = content_dir_candidates();
    let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    assert!(all.contains(&exe_dir.join("content").join("farust-content")), "{all:?}");
    // The checkout's package is found (the tests run from the repository).
    let found = default_content_dir().expect("content/farust-content in the checkout");
    assert!(found.join("mod_info.lua").is_file());
}
