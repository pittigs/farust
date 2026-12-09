//! Phase 152: gameplay parity rows of `farust balance-parity` (the Phase 97 harness).
//!
//! One row per FA rule Phase 152 brought into the sim. The reference is read from the raw
//! blueprints (`units.scd`) and FA's Lua (`lua.scd`, e.g. `lua/armordefinition.lua`) — never
//! from the sim's [`crate::skirmish::UnitType`] — and the engine value is measured in a bench
//! world, so a loader or sim bug shows up as a deviation. Without an install the rows are
//! skipped (the FA ids are missing from the catalog).

use std::collections::BTreeMap;
use std::path::Path;

use crate::balance_parity::{AdjParityRow, Metric, bench_world_for};
use crate::blueprint::Value;
use crate::pathfinding::PathGrid;
use crate::sim::SCALE;
use crate::skirmish::{
    ADJ_PPM, AdjAffect, ArmySetup, Catalog, Command, GameOptions, Skirmish, UnitId, VictoryCondition,
};

/// FA `lua/armordefinition.lua`: armour name → `(damage type, multiplier)`.
pub type ArmorTable = BTreeMap<String, Vec<(String, f64)>>;

/// The stock FA table (used when the install's `lua.scd` cannot be read).
pub fn fa_armor_fallback() -> ArmorTable {
    let mut t = ArmorTable::new();
    t.insert("Default".into(), vec![("Normal".into(), 1.0)]);
    t.insert("Normal".into(), vec![("Normal".into(), 1.0)]);
    t.insert("Light".into(), vec![("Normal".into(), 1.0)]);
    t.insert(
        "Commander".into(),
        vec![("Normal".into(), 1.0), ("Overcharge".into(), 0.033333), ("Deathnuke".into(), 0.05)],
    );
    t.insert(
        "Structure".into(),
        vec![("Normal".into(), 1.0), ("Overcharge".into(), 0.066666), ("Deathnuke".into(), 0.01)],
    );
    t.insert("Experimental".into(), vec![("ExperimentalFootfall".into(), 0.0)]);
    t
}

/// Parses `armordefinition.lua` (`{ 'Name', 'Type mult', … }` entries).
pub fn parse_armor_table(src: &str) -> ArmorTable {
    let mut t = ArmorTable::new();
    for block in src.split('{').skip(2) {
        let block = block.split('}').next().unwrap_or("");
        let quoted: Vec<&str> = block
            .lines()
            .map(|l| l.split('#').next().unwrap_or(""))
            .flat_map(|l| l.split('\'').skip(1).step_by(2))
            .collect();
        let Some((name, rest)) = quoted.split_first() else { continue };
        let entries = rest
            .iter()
            .filter_map(|e| {
                let mut it = e.split_whitespace();
                Some((it.next()?.to_string(), it.next()?.parse::<f64>().ok()?))
            })
            .collect();
        t.insert((*name).to_string(), entries);
    }
    t
}

/// The install's armour table, else [`fa_armor_fallback`].
pub fn read_armor_table(game_dir: &Path) -> ArmorTable {
    let scd = crate::scd::gamedata_dir(game_dir).join("lua.scd");
    crate::scd::read_scd_file_ci(&scd, "lua/armordefinition.lua")
        .ok()
        .map(|(_, b)| parse_armor_table(&String::from_utf8_lossy(&b)))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(fa_armor_fallback)
}

/// Multiplier of damage type `kind` against armour `armor` (types an armour does not list
/// deal full damage).
pub fn armor_mult(t: &ArmorTable, armor: &str, kind: &str) -> f64 {
    t.get(armor).and_then(|e| e.iter().find(|(k, _)| k == kind)).map(|(_, m)| *m).unwrap_or(1.0)
}

/// The blueprint weapon with `Label == label`.
fn bp_weapon<'a>(roots: &'a BTreeMap<String, Value>, id: &str, label: &str) -> Option<&'a Value> {
    let ws = roots.get(id)?.get("Weapon")?;
    ws.table_list().into_iter().find(|w| w.get_str("Label") == Some(label))
}

fn armor_of(roots: &BTreeMap<String, Value>, id: &str) -> String {
    roots.get(id).and_then(|r| r.get("Defense")).and_then(|d| d.get_str("ArmorType")).unwrap_or("Normal").to_string()
}

/// A bench dummy: `base`'s type with 1 000 000 health and no weapons (so it only measures
/// damage taken), registered as `id`.
fn dummy_type(cat: &mut Catalog, base: &str, id: &str) -> Option<()> {
    let mut t = cat.get(base)?.clone();
    t.id = id.into();
    t.max_hp = 1_000_000 * SCALE;
    t.weapons.clear();
    t.shield_max_hp = 0;
    t.shield_radius = 0;
    t.ext.death_damage = 0;
    t.ext.death_outer = (0, 0);
    t.ext.regen_per_sec = 0;
    cat.types.insert(id.into(), t);
    Some(())
}

fn hp_lost(w: &Skirmish, id: UnitId) -> Option<f64> {
    let u = w.unit(id)?;
    Some((u.max_hp - u.hp) as f64 / SCALE as f64)
}

/// Every Phase 152 row (empty without FA data).
pub fn measure_gameplay_parity(
    roots: &BTreeMap<String, Value>,
    cat: &Catalog,
    armor: &ArmorTable,
) -> Vec<AdjParityRow> {
    let mut rows = Vec::new();
    death_nuke_rows(roots, cat, armor, &mut rows);
    adjacency_army_rows(cat, &mut rows);
    overcharge_rows(roots, cat, armor, &mut rows);
    rows
}

fn push(rows: &mut Vec<AdjParityRow>, label: &str, reference: f64, engine: Option<f64>, slack: f64) {
    rows.push(AdjParityRow { label: label.into(), metric: Metric::new(label, reference, engine, slack, &[]) });
}

/// Item 1: the ACU death nuke's two rings (`UEL0001_unit.bp` `DeathWeapon`) against plain,
/// commander and structure armour.
fn death_nuke_rows(roots: &BTreeMap<String, Value>, cat: &Catalog, armor: &ArmorTable, rows: &mut Vec<AdjParityRow>) {
    let (acu, plain, cmd, structure) = ("UEL0001", "UEL0201", "UAL0001", "UEB1101");
    if [acu, plain, cmd, structure].iter().any(|id| cat.get(id).is_none()) {
        return;
    }
    let Some(dw) = bp_weapon(roots, acu, "DeathWeapon") else { return };
    let f = |k: &str| dw.get_f64(k).unwrap_or(0.0);
    let (inner_d, inner_r, outer_d, outer_r) =
        (f("NukeInnerRingDamage"), f("NukeInnerRingRadius"), f("NukeOuterRingDamage"), f("NukeOuterRingRadius"));
    let kind = dw.get_str("DamageType").unwrap_or("Normal").to_string();
    let both = inner_d + outer_d;
    let mut c = cat.clone();
    for (base, id) in [(plain, "P152_PLAIN"), (cmd, "P152_CMD"), (structure, "P152_STRUCT")] {
        if dummy_type(&mut c, base, id).is_none() {
            return;
        }
    }
    let Ok(mut w) = bench_world_for(&c, 0, 1.min(c.factions.len() - 1)) else { return };
    let o = (256 * SCALE, 256 * SCALE);
    let Some(a) = w.spawn_unit(0, acu, o) else { return };
    // Victims just inside / outside the rings (each dummy's footprint radius is added by
    // the sim's area test, so offsets are from its edge).
    let edge = |id: &str| c.get(id).map(|t| t.radius).unwrap_or(0);
    let place = |dx: f64, id: &str| (o.0 + (dx * SCALE as f64) as i64 - edge(id), o.1);
    let mut spawn = |army: u8, id: &str, p: (i64, i64)| w.spawn_unit(army, id, p);
    let v_inner = spawn(1, "P152_PLAIN", place(inner_r - 1.0, "P152_PLAIN"));
    let v_ring = spawn(1, "P152_PLAIN", (o.0, o.1 + ((outer_r + inner_r) / 2.0 * SCALE as f64) as i64));
    let v_out = spawn(1, "P152_PLAIN", (o.0, o.1 - ((outer_r + 1.0) * SCALE as f64) as i64 - edge("P152_PLAIN")));
    let v_cmd = spawn(1, "P152_CMD", (o.0 - ((inner_r - 6.0) * SCALE as f64) as i64, o.1));
    let v_st = spawn(1, "P152_STRUCT", (o.0 + (12 * SCALE), o.1 + 12 * SCALE));
    if let Some(u) = w.bench_unit_mut(a) {
        // Below any one tick of regeneration (zero would be healed before cleanup).
        u.hp = -1_000 * SCALE;
    }
    w.step();
    let m = |w: &Skirmish, id: Option<UnitId>| id.and_then(|id| hp_lost(w, id));
    push(rows, &format!("{acu} death nuke at {:.0} m (both)", inner_r - 1.0), both, m(&w, v_inner), 1.0);
    push(rows, &format!("{acu} death nuke at {:.0} m (outer)", (outer_r + inner_r) / 2.0), outer_d, m(&w, v_ring), 1.0);
    push(rows, &format!("{acu} death nuke at {:.0} m (none)", outer_r + 1.0), 0.0, m(&w, v_out), 1.0);
    let mc = armor_mult(armor, &armor_of(roots, cmd), &kind);
    push(rows, &format!("{acu} death nuke vs {cmd} (x{mc})"), both * mc, m(&w, v_cmd), 1.0);
    let ms = armor_mult(armor, &armor_of(roots, structure), &kind);
    push(rows, &format!("{acu} death nuke vs {structure} (x{ms})"), both * ms, m(&w, v_st), 1.0);
}

/// Item 3: adjacency only between structures of the same army (the engine's
/// `OnAdjacentTo` callback; FAF `StructureUnit.lua`). Four flush T1 generators of an
/// *allied* army leave a T1 land factory's build energy at x1.0; four own ones give the
/// `T1PowerGeneratorAdjacencyBuffs` value.
fn adjacency_army_rows(cat: &Catalog, rows: &mut Vec<AdjParityRow>) {
    let (fac, pgen) = ("UEB0101", "UEB1101");
    if cat.get(fac).is_none() || cat.get(pgen).is_none() {
        return;
    }
    let cell = 4 * SCALE;
    let Ok(mut w) = Skirmish::new(
        cat.clone(),
        PathGrid::new(128, 128, cell),
        (512 * SCALE, 512 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "Ally".into(), faction: 0, start: (20 * SCALE, 490 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 0, start: (490 * SCALE, 490 * SCALE), team: 1 },
        ],
        152,
    ) else {
        return;
    };
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    let Some(center) = cat.get(fac).map(|t| t.snap_pos(256 * SCALE, 256 * SCALE)) else { return };
    let Some(fid) = w.spawn_unit(0, fac, center) else { return };
    let slots: Vec<(i64, i64)> =
        w.adjacency_ring_slots(fid, pgen).into_iter().filter(|&(_, ok)| ok).map(|(p, _)| p).collect();
    if slots.len() < 12 {
        return;
    }
    let mult = |w: &Skirmish| w.unit(fid).map(|u| u.adj.get(AdjAffect::EnergyActive) as f64 / ADJ_PPM as f64);
    for p in &slots[0..4] {
        w.spawn_unit(1, pgen, *p);
    }
    w.step();
    push(rows, &format!("{fac} + 4x allied {pgen} E-build mult"), 1.0, mult(&w), 0.0);
    for p in &slots[4..8] {
        w.spawn_unit(2, pgen, *p);
    }
    w.step();
    push(rows, &format!("{fac} + 4x enemy {pgen} E-build mult"), 1.0, mult(&w), 0.0);
    let (Some(rt), Some(gt)) = (cat.get(fac), cat.get(pgen)) else { return };
    let reference = cat.adjacency.compute_state(rt, &[gt; 4]).get(AdjAffect::EnergyActive) as f64 / ADJ_PPM as f64;
    for p in &slots[8..12] {
        w.spawn_unit(0, pgen, *p);
    }
    w.step();
    push(rows, &format!("{fac} + 4x own {pgen} E-build mult"), reference, mult(&w), 0.0);
}

/// Item 7: manual Overcharge (`UEL0001_unit.bp` `OverCharge` weapon): damage against
/// plain, commander and structure armour, the pause after a shot (1 / `RateOfFire`), the
/// energy drained per shot (`EnergyRequired`) and its rate (`EnergyDrainPerSecond`).
fn overcharge_rows(roots: &BTreeMap<String, Value>, cat: &Catalog, armor: &ArmorTable, rows: &mut Vec<AdjParityRow>) {
    let (acu, plain, cmd, structure) = ("UEL0001", "UEL0201", "UAL0001", "UEB1101");
    if [acu, plain, cmd, structure].iter().any(|id| cat.get(id).is_none()) {
        return;
    }
    let Some(oc) = bp_weapon(roots, acu, "OverCharge") else { return };
    let f = |k: &str| oc.get_f64(k).unwrap_or(0.0);
    let (damage, energy, drain, rof) = (f("Damage"), f("EnergyRequired"), f("EnergyDrainPerSecond"), f("RateOfFire"));
    let kind = oc.get_str("DamageType").unwrap_or("Normal").to_string();
    let mut c = cat.clone();
    for (base, id) in [(plain, "P152_PLAIN"), (cmd, "P152_CMD"), (structure, "P152_STRUCT")] {
        if dummy_type(&mut c, base, id).is_none() {
            return;
        }
    }
    // Only Overcharge hits the dummies: the ACU's own gun is taken off.
    if let Some(t) = c.types.get_mut(acu) {
        t.weapons.clear();
    }
    let Ok(mut w) = bench_world_for(&c, 0, 1.min(c.factions.len() - 1)) else { return };
    let o = (256 * SCALE, 256 * SCALE);
    let Some(a) = w.spawn_unit(0, acu, o) else { return };
    let d = 20 * SCALE;
    let victims: Vec<Option<UnitId>> =
        [("P152_PLAIN", (o.0 + d, o.1)), ("P152_CMD", (o.0, o.1 + d)), ("P152_STRUCT", (o.0 - d, o.1 - d / 2))]
            .iter()
            .map(|(id, p)| w.spawn_unit(1, id, *p))
            .collect();
    for v in victims.iter().flatten() {
        w.bench_hold(*v, w.unit(*v).map(|u| (u.pos.x, u.pos.y)).unwrap_or(o), None, false);
    }
    let mut pause = None;
    let mut debt = None;
    let mut drain_rate = None;
    for (k, v) in victims.iter().enumerate() {
        let Some(v) = *v else { continue };
        w.bench_set_resources(0, 100_000 * SCALE, 100_000 * SCALE);
        if !w.apply_command_direct(0, Command::Overcharge { unit: a, target: v }) {
            return;
        }
        for _ in 0..200 {
            let (before, debt0) = w.unit(a).map(|u| (u.oc_pause, u.oc_debt)).unwrap_or((0, 0));
            w.step();
            let u = w.unit(a);
            if k == 0 && pause.is_none() && u.is_some_and(|u| u.oc_pause > before) {
                pause = u.map(|u| u.oc_pause as f64 / 10.0);
                debt = u.map(|u| u.oc_debt as f64 / SCALE as f64);
            } else if k == 0 && pause.is_some() && drain_rate.is_none() {
                drain_rate = u.map(|u| (debt0 - u.oc_debt) as f64 / SCALE as f64 * 10.0);
            }
            if u.is_some_and(|u| {
                u.oc_pause == 0
                    && u.oc_debt == 0
                    && !matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Overcharge(_)))
            }) {
                break;
            }
        }
        w.run(30);
    }
    let m = |w: &Skirmish, id: Option<UnitId>| id.and_then(|id| hp_lost(w, id));
    push(rows, &format!("{acu} Overcharge vs {plain}"), damage, m(&w, victims[0]), 1.0);
    let mc = armor_mult(armor, &armor_of(roots, cmd), &kind);
    push(rows, &format!("{acu} Overcharge vs {cmd} (x{mc})"), damage * mc, m(&w, victims[1]), 1.0);
    let ms = armor_mult(armor, &armor_of(roots, structure), &kind);
    push(rows, &format!("{acu} Overcharge vs {structure} (x{ms})"), damage * ms, m(&w, victims[2]), 1.0);
    push(rows, &format!("{acu} Overcharge pause (s)"), (10.0 / rof).round() / 10.0, pause, 0.0);
    push(rows, &format!("{acu} Overcharge energy per shot"), energy, debt, 0.0);
    push(rows, &format!("{acu} Overcharge drain (E/s)"), drain, drain_rate, 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armor_table_parses_fa_format() {
        let src = "armordefinition = {\n    {   # Armor Type Name\n        'Default',\n        # Armor Definition\n        'Normal 1.0',\n    },\n    {\n        'Commander',\n        'Normal 1.0',\n        'Overcharge 0.033333',\n        'Deathnuke 0.05',\n    },\n}\n";
        let t = parse_armor_table(src);
        assert_eq!(armor_mult(&t, "Commander", "Deathnuke"), 0.05);
        assert_eq!(armor_mult(&t, "Commander", "Overcharge"), 0.033333);
        assert_eq!(armor_mult(&t, "Default", "Overcharge"), 1.0);
        assert_eq!(armor_mult(&fa_armor_fallback(), "Structure", "Deathnuke"), 0.01);
    }
}
