//! Phase 198: audit of every enhancement of every commander-like unit.
//!
//! For each unit type with an `Enhancements` table (the three content commanders always; the
//! FA ACUs, support commanders and their presets when the install is present) and each
//! enhancement: it is started through `Command::Enhance` after its prerequisites, the cost and
//! the measured install time are compared with the raw blueprint (`BuildCostMass`,
//! `BuildCostEnergy`, `BuildTime / BuildRate`), its effect keys are checked on the unit
//! (engineering tiers, build rate, health, regen, shields, weapons, launchers, intel,
//! stealth, economy, teleport, fields, content layers), prerequisites and slot conflicts are
//! enforced, the run survives a replay round trip (saves are replays) with the same state hash,
//! and `ShowBones` / `HideBones` mesh changes are listed. The table is printed (and written to
//! `$FARUST_ENH_AUDIT` when set) so `docs/PLAN.md` can quote it.

use std::path::Path;

use super::*;
use crate::blueprint::Value;

/// One audited enhancement.
#[derive(Debug, Clone)]
struct Row {
    unit: String,
    name: String,
    slot: String,
    fa: String,
    farust: String,
    gaps: Vec<String>,
}

/// Raw blueprint of `id`: the content package's `.bp` or FA's `units.scd`.
fn raw_blueprint(id: &str, game_dir: Option<&Path>) -> Option<Value> {
    let lower = id.to_ascii_lowercase();
    let content = super::layer_tests::content_dir().join("units").join(&lower).join(format!("{lower}_unit.bp"));
    let text = match std::fs::read(&content) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(_) => {
            let scd = crate::scd::gamedata_dir(game_dir?).join("units.scd");
            let want = format!("/{}_unit.bp", id.to_ascii_lowercase());
            let files = crate::scd::read_scd_matching(&scd, |n| n.to_ascii_lowercase().ends_with(&want)).ok()?;
            String::from_utf8_lossy(&files.first()?.1).into_owned()
        }
    };
    crate::blueprint::parse_blueprint(&text).ok()
}

fn faction_of(cat: &Catalog, t: &UnitType) -> usize {
    cat.factions
        .iter()
        .position(|f| t.ext.categories.iter().any(|c| c.eq_ignore_ascii_case(&f.key)))
        .or_else(|| cat.factions.iter().position(|f| f.commander.eq_ignore_ascii_case(&t.id)))
        .unwrap_or(0)
}

fn fresh(cat: &Catalog, t: &UnitType) -> (Skirmish, UnitId) {
    let f = faction_of(cat, t);
    let mut w = super::layer_tests::world_with(cat.clone(), (f, if f == 0 { 1 } else { 0 }), 198);
    let id = w.spawn_unit(0, &t.id, (120 * SCALE, 120 * SCALE)).expect("spawn");
    (w, id)
}

/// Runs `Enhance(name)` to completion with unlimited resources; returns the ticks taken, or
/// `None` when the order is refused / never finishes. Every accepted command is logged.
fn install(w: &mut Skirmish, id: UnitId, name: &str, log: &mut Vec<(u64, Command)>) -> Option<u64> {
    let cmd = Command::Enhance { unit: id, name: name.into() };
    let tick = w.tick();
    if !w.apply_command_direct(0, cmd.clone()) {
        return None;
    }
    log.push((tick, cmd));
    for n in 1..=40_000u64 {
        w.armies[0].mass = w.armies[0].mass.max(10_000_000 * SCALE);
        w.armies[0].energy = w.armies[0].energy.max(100_000_000 * SCALE);
        w.step();
        let busy = matches!(w.units.get(&id).and_then(|u| u.orders.front()), Some(UnitOrder::Enhance(_)));
        if !busy {
            return w.units.get(&id).is_some_and(|u| u.enh.installed.iter().any(|(_, x)| x == name)).then_some(n);
        }
    }
    None
}

/// Plays `log` on a fresh world (commands re-encoded like a replay / save) to `ticks`.
fn replay(cat: &Catalog, t: &UnitType, log: &[(u64, Command)], ticks: u64) -> Skirmish {
    let (mut w, _) = fresh(cat, t);
    let mut it = log.iter().peekable();
    while w.tick() < ticks {
        while let Some((at, cmd)) = it.peek().filter(|(at, _)| *at == w.tick).cloned() {
            let _ = at;
            let mut bytes = Vec::new();
            crate::replay::encode_command(&mut bytes, cmd);
            let mut pos = 0;
            let back = crate::replay::decode_command(&bytes, &mut pos).expect("decodes");
            assert!(w.apply_command_direct(0, back), "replayed command accepted");
            it.next();
        }
        w.armies[0].mass = w.armies[0].mass.max(10_000_000 * SCALE);
        w.armies[0].energy = w.armies[0].energy.max(100_000_000 * SCALE);
        w.step();
    }
    w
}

/// Keys that only describe the enhancement (not an effect).
const META_KEYS: [&str; 13] = [
    "Slot",
    "Name",
    "Prerequisite",
    "BuildCostMass",
    "BuildCostEnergy",
    "BuildTime",
    "Icon",
    "ShowBones",
    "HideBones",
    "UpgradeUnitAmbientBones",
    "UpgradeEffectBones",
    "RemoveEnhancements",
    "BuildableCategoryRemoves",
];

fn audit_unit(cat: &Catalog, t: &UnitType, game_dir: Option<&Path>) -> Vec<Row> {
    let raw = raw_blueprint(&t.id, game_dir);
    let enh_raw = raw.as_ref().and_then(|r| r.get("Enhancements").cloned());
    let base_rate = t.build_rate;
    let mut out = Vec::new();
    for spec in t.ext.enhancements.iter().filter(|e| !e.is_removal()) {
        let e = enh_raw.as_ref().and_then(|v| v.get(&spec.name).cloned());
        let f = |k: &str| e.as_ref().and_then(|v| v.get_f64(k));
        let mut gaps = Vec::new();
        let mut does = Vec::new();
        // --- costs from the blueprint ---
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        if let Some(m) = f("BuildCostMass")
            && q(m).max(1) != spec.cost_mass
        {
            gaps.push(format!("mass {} vs bp {m}", spec.cost_mass / SCALE));
        }
        if let Some(en) = f("BuildCostEnergy")
            && q(en).max(1) != spec.cost_energy
        {
            gaps.push(format!("energy {} vs bp {en}", spec.cost_energy / SCALE));
        }
        // --- prerequisite enforcement on a fresh unit ---
        if spec.prerequisite.is_some() {
            let (mut w, id) = fresh(cat, t);
            if w.apply_command_direct(0, Command::Enhance { unit: id, name: spec.name.clone() }) {
                gaps.push("starts without its prerequisite".into());
            }
        }
        // --- slot conflict: another root enhancement in the same slot blocks it ---
        // (SEB-9: shoulder-pod drones coexist with everything in their slot).
        let pod = |n: &str| crate::skirmish::abilities::is_pod_enh(&t.id, n);
        if let Some(other) = t.ext.enhancements.iter().find(|o| {
            !o.is_removal()
                && o.slot == spec.slot
                && o.name != spec.name
                && o.prerequisite.is_none()
                && spec.prerequisite.as_deref() != Some(o.name.as_str())
                && !chain_of(t, spec).contains(&o.name)
                && !pod(&o.name)
                && !pod(&spec.name)
        }) {
            let (mut w, id) = fresh(cat, t);
            w.script_apply_enhancement(id, &other.name);
            if w.apply_command_direct(0, Command::Enhance { unit: id, name: spec.name.clone() }) {
                gaps.push(format!("starts while {} holds the slot", other.name));
            }
        }
        // --- install through the prerequisites, measure time, check effects ---
        let (mut w, id) = fresh(cat, t);
        let plan = crate::ui_parity::plan_enhancement(&t.ext.enhancements, &[], &spec.name).unwrap_or_default();
        let mut log = Vec::new();
        let mut ticks = None;
        let base = w.units[&id].clone();
        let mut before = base.clone();
        for (k, step) in plan.iter().enumerate() {
            if k + 1 == plan.len() {
                before = w.units[&id].clone();
            }
            ticks = install(&mut w, id, step, &mut log);
            if ticks.is_none() {
                gaps.push(format!("could not install {step}"));
                break;
            }
        }
        let rate_then = if before.enh.build_rate > 0 { before.enh.build_rate } else { base_rate }.max(1);
        let want_ticks = (spec.build_work + rate_then - 1) / rate_then;
        if let Some(n) = ticks
            && n.abs_diff(want_ticks as u64) > 2
        {
            gaps.push(format!("took {n} ticks, BuildTime/BuildRate gives {want_ticks}"));
        }
        if let Some(bt) = f("BuildTime")
            && (bt * TICK_HZ as f64).round() as i64 != spec.build_work
        {
            gaps.push(format!("build time {} vs bp {bt}", spec.build_work));
        }
        let u = w.units[&id].clone();
        let mut effects = 0;
        let mut check = |ok: bool, what: String, gaps: &mut Vec<String>| {
            effects += 1;
            if ok {
                does.push(what);
            } else {
                gaps.push(format!("{what}: not applied"));
            }
        };
        if spec.engineering_tier > 0 {
            let fi = faction_of(cat, t);
            let opts = crate::command_card::construction_options_for_units(cat, fi, &[&u]);
            let top = opts.iter().map(|i| i.tier).filter(|t| *t <= 3).max().unwrap_or(1);
            check(
                u.enh.engineering_tier >= spec.engineering_tier && top >= spec.engineering_tier,
                format!("builds T{} ({} entries)", spec.engineering_tier, opts.len()),
                &mut gaps,
            );
        }
        if let Some(br) = f("NewBuildRate") {
            let now = if u.enh.build_rate > 0 { u.enh.build_rate } else { base_rate };
            check(now == br.round() as i64, format!("build rate {now}"), &mut gaps);
        }
        if let Some(h) = f("NewHealth") {
            let d = u.max_hp - base.max_hp;
            check(d == q(h), format!("+{} hp", d / SCALE), &mut gaps);
        }
        if let Some(r) = f("NewRegenRate") {
            let d = (u.enh.regen_per_tick - base.enh.regen_per_tick) * TICK_HZ as i64;
            // SEB-46: `SetRegenRate` enhancements land on their absolute value.
            let want = if crate::skirmish::abilities::FA_SET_REGEN.contains(&(t.id.as_str(), spec.name.as_str())) {
                q(r) - base.enh.regen_per_tick * TICK_HZ as i64
            } else {
                q(r)
            };
            check((d - want).abs() <= TICK_HZ as i64, format!("regen {:+} hp/s", d / SCALE), &mut gaps);
        }
        if let Some(sh) = f("ShieldMaxHealth") {
            check(u.shield_max_hp == q(sh), format!("shield {}", u.shield_max_hp / SCALE), &mut gaps);
        }
        if spec.teleport {
            check(w.can_teleport(&u), "teleport".into(), &mut gaps);
        }
        if t.ext.enh_missiles.iter().any(|(n, _)| *n == spec.name) {
            check(u.enh.missile.is_some(), "missile launcher".into(), &mut gaps);
        }
        if t.ext.enh_weapons.iter().any(|(n, _)| *n == spec.name) {
            check(u.weapons.len() > base.weapons.len(), format!("weapon ({} total)", u.weapons.len()), &mut gaps);
        }
        if crate::skirmish::abilities::is_pod_enh(&t.id, &spec.name) {
            check(!w.pods_of(id).is_empty(), "shoulder drone".into(), &mut gaps);
        }
        if let Some(r) = f("NewMaxRadius") {
            check(u.weapons.iter().any(|x| x.range_sq == (q(r) as i128).pow(2)), format!("range {r}"), &mut gaps);
        }
        if f("NewRateOfFire").is_some() {
            let changed = u.weapons.iter().zip(&base.weapons).any(|(a, b)| a.reset != b.reset);
            check(changed, "rate of fire".into(), &mut gaps);
        }
        let dmg_keys = [
            "NewDamage",
            "NewDamageMod",
            "ZephyrDamageMod",
            "DamageMod",
            "AdditionalDamage",
            "NewDamageRadius",
            "NewDamageRadiusMod",
        ];
        if dmg_keys.iter().any(|k| f(k).is_some()) {
            let changed = u
                .weapons
                .iter()
                .zip(&base.weapons)
                .any(|(a, b)| a.damage != b.damage || a.splash_radius != b.splash_radius);
            check(changed, "damage".into(), &mut gaps);
        }
        if let Some(m) = f("ProductionPerSecondMass") {
            let d = (u.enh.mass_per_tick - base.enh.mass_per_tick) * TICK_HZ as i64;
            check((d - q(m)).abs() <= TICK_HZ as i64, format!("+{m} mass/s"), &mut gaps);
        }
        if let Some(en) = f("ProductionPerSecondEnergy") {
            let d = (u.enh.energy_per_tick - base.enh.energy_per_tick) * TICK_HZ as i64;
            check((d - q(en)).abs() <= TICK_HZ as i64, format!("+{en} energy/s"), &mut gaps);
        }
        if let Some(v) = f("NewVisionRadius") {
            check(u.vision_radius == q(v), format!("vision {v}"), &mut gaps);
        }
        if let Some(v) = f("NewOmniRadius") {
            check(u.omni_radius == q(v), format!("omni {v}"), &mut gaps);
        }
        if spec.cloak || spec.radar_stealth {
            check(u.enh.cloak == spec.cloak && u.enh.radar_stealth, "stealth / cloak".into(), &mut gaps);
        }
        if spec.jammer_radius > 0 || spec.stealth_field_radius > 0 || spec.cloak_field_radius > 0 {
            let ok = u.enh.jammer_radius >= spec.jammer_radius
                && u.enh.stealth_field_radius >= spec.stealth_field_radius
                && u.enh.cloak_field_radius >= spec.cloak_field_radius;
            check(ok, "jammer / stealth field".into(), &mut gaps);
        }
        if !spec.auras.is_empty() {
            check(u.enh.auras.len() > base.enh.auras.len(), "aura field".into(), &mut gaps);
        }
        if spec.layer != EnhLayers::default() {
            check(u.enh.layer == spec.layer.max(&base.enh.layer), "faction layer values".into(), &mut gaps);
        }
        if spec.salv != EnhSalvage::default() {
            check(u.enh.salv == spec.salv.max(base.enh.salv), "salvage values".into(), &mut gaps);
        }
        let buffs = !spec.buffs.is_empty();
        if effects == 0 {
            if buffs {
                does.push("buff (unchecked kind)".into());
            } else {
                gaps.push("no effect in data (FA scripts it in Lua)".into());
            }
        }
        // --- keys the audit does not recognise ---
        if let Some(v) = &e {
            let known = [
                "NewBuildRate",
                "NewHealth",
                "NewRegenRate",
                "ShieldMaxHealth",
                "ShieldSize",
                "ShieldRegenRate",
                "ShieldRechargeTime",
                "ShieldEnergyDrainRechargeTime",
                "ShieldRegenStartTime",
                "MaintenanceConsumptionPerSecondEnergy",
                "PersonalShield",
                "OwnerShieldMesh",
                "ImpactEffects",
                "ImpactMesh",
                "Mesh",
                "MeshZ",
                "NewMaxRadius",
                "NewRateOfFire",
                "NewDamage",
                "NewDamageMod",
                "ZephyrDamageMod",
                "DamageMod",
                "NewDamageRadius",
                "NewDamageRadiusMod",
                "AdditionalDamage",
                // Presentation / FA Lua bookkeeping only.
                "ShieldVerticalOffset",
                "ShieldEnhancementNumber",
                "ProductionPerSecondMass",
                "ProductionPerSecondEnergy",
                "NewVisionRadius",
                "NewOmniRadius",
                "BuildableCategoryAdds",
                "NewBuildRange",
                "NewRootReach",
                "NewBiomassRadius",
                "SporeCloudRadius",
                "NewHoldCap",
                "NewReclaimMultPct",
                "AddFieldSupply",
                "NewFieldRadius",
                "NewResidualSeconds",
                "DroneSpawner",
                "TeleportNeedsField",
                "TeleportCooldown",
                "CommandCaps",
                "TeleportDelay",
                "TeleportFlyTime",
                "NewJammerRadius",
                "RadarStealthFieldRadius",
                "CloakFieldRadius",
                "NewRadius",
                "RegenCeiling",
                "RegenFloor",
                "RegenPerSecond",
                "MaxHealthFactor",
                "ACUAddHealth",
                "Radius",
                "AffectsUnitCategories",
                "NewMaxHealth",
                "AdditionalHealth",
                "NewRegenRateSelf",
                "Buffs",
            ];
            let unknown: Vec<&str> =
                keys(v).into_iter().filter(|k| !META_KEYS.contains(k) && !known.contains(k)).collect();
            if !unknown.is_empty() {
                gaps.push(format!("keys not modelled: {}", unknown.join(",")));
            }
        }
        // --- mesh change ---
        let bones = |k: &str| e.as_ref().and_then(|v| v.get(k)).map(Value::string_list).unwrap_or_default();
        let (show, hide) = (bones("ShowBones"), bones("HideBones"));
        if !show.is_empty() || !hide.is_empty() {
            gaps.push(format!("mesh bones not shown/hidden (show {} hide {})", show.join("+"), hide.join("+")));
        }
        // --- replay / save round trip ---
        if ticks.is_some() {
            let again = replay(cat, t, &log, w.tick());
            if again.state_hash() != w.state_hash() || again.units[&id].enh.installed != u.enh.installed {
                gaps.push("replay round trip differs".into());
            }
        }
        let fa = [
            format!(
                "{}M {}E BT {}",
                spec.cost_mass / SCALE,
                spec.cost_energy / SCALE,
                spec.build_work / TICK_HZ as i64
            ),
            spec.prerequisite.as_ref().map(|p| format!("after {p}")).unwrap_or_default(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
        let farust = match ticks {
            Some(n) => format!("{:.1}s; {}", n as f64 / TICK_HZ as f64, does.join(", ")),
            None => "not installed".into(),
        };
        out.push(Row { unit: t.id.clone(), name: spec.name.clone(), slot: spec.slot.clone(), fa, farust, gaps });
    }
    out
}

fn keys(v: &Value) -> Vec<&str> {
    match v {
        Value::Table { entries, .. } => entries.iter().filter_map(|e| e.key.as_deref()).collect(),
        _ => Vec::new(),
    }
}

fn chain_of(t: &UnitType, spec: &EnhancementSpec) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = spec.prerequisite.clone();
    while let Some(p) = cur {
        if out.len() > 16 {
            break;
        }
        cur = t.ext.enhancement(&p).and_then(|s| s.prerequisite.clone());
        out.push(p);
    }
    out
}

fn table(rows: &[Row]) -> String {
    let mut s = String::from(
        "| unit | enhancement | slot | FA data | farust behaviour | result |\n|---|---|---|---|---|---|\n",
    );
    for r in rows {
        let res = if r.gaps.is_empty() { "ok".to_string() } else { format!("gap: {}", r.gaps.join("; ")) };
        s.push_str(&format!("| {} | {} | {} | {} | {} | {} |\n", r.unit, r.name, r.slot, r.fa, r.farust, res));
    }
    s
}

fn emit(rows: &[Row]) {
    let t = table(rows);
    println!("{t}");
    if let Some(p) = std::env::var_os("FARUST_ENH_AUDIT") {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
        std::io::Write::write_all(&mut f, t.as_bytes()).unwrap();
    }
}

/// The three content commanders: every enhancement starts, costs and time match the
/// blueprint, its effect applies, prerequisites / slots hold and a replay reproduces it.
#[test]
fn content_commander_enhancements_all_work() {
    let cat = super::layer_tests::bloom_catalog();
    let mut rows = Vec::new();
    for id in ["bloom_gardener", "rustborn_foreman", "lattice_kernel"] {
        let t = cat.get(&id.to_ascii_uppercase()).unwrap_or_else(|| panic!("{id} in the content catalog")).clone();
        assert!(t.ext.enhancements.len() >= 6, "{id} has an Enhancements table");
        rows.extend(audit_unit(&cat, &t, None));
    }
    emit(&rows);
    let gaps: Vec<&Row> = rows.iter().filter(|r| !r.gaps.is_empty()).collect();
    assert!(gaps.is_empty(), "content enhancement gaps: {gaps:#?}");
}

/// FA data only: the ACUs, support commanders and presets. Engineering suites must unlock
/// their tier and match cost / time; the other gaps are reported in the table.
#[test]
fn fa_commander_enhancements_audit() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
        return crate::test_support::skip::skip_no_fa();
    };
    let mut ids: Vec<String> = cat
        .types
        .values()
        .filter(|t| t.ext.enhancements.iter().any(|e| !e.is_removal()))
        .map(|t| t.id.clone())
        .collect();
    ids.sort();
    for need in ["UEL0001", "URL0001", "UAL0001", "XSL0001"] {
        assert!(ids.iter().any(|i| i == need), "{need} has enhancements");
    }
    let mut rows = Vec::new();
    for id in &ids {
        let t = cat.get(id).unwrap().clone();
        rows.extend(audit_unit(&cat, &t, Some(&game_dir)));
    }
    emit(&rows);
    for r in &rows {
        let spec = cat.get(&r.unit).unwrap().ext.enhancement(&r.name).unwrap();
        if spec.engineering_tier > 0 {
            assert!(
                !r.gaps.iter().any(|g| g.contains("builds T") || g.contains("ticks") || g.contains("mass ")),
                "{} {}: {:?}",
                r.unit,
                r.name,
                r.gaps
            );
        }
        // Known open gaps (docs/PLAN.md Phase 198): the renderer shows every upgrade bone, a few
        // enhancements are FA Lua mechanics, and assisted shield regen is not modelled.
        let known = ["mesh bones", "no effect in data", "keys not modelled: RegenAssistMult"];
        assert!(r.gaps.iter().all(|g| known.iter().any(|k| g.starts_with(k))), "{} {}: {:?}", r.unit, r.name, r.gaps);
    }
}
