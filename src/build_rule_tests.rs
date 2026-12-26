//! Phase 203: builders build only what their blueprint allows.
//!
//! The expected answer is derived here straight from the blueprints (FA engine rule: a
//! builder may start a unit whose categories match one of its `Economy.BuildableCategory`
//! expressions, or one its engineering-suite enhancements add, of its own faction), not
//! from the roster's option table the sim uses, and checked against what `Command::Build`
//! does and what the player's build card shows.

use std::collections::BTreeMap;
use std::path::Path;

use crate::blueprint::Value;
use crate::command_card;
use crate::roster::{BpInfo, expr_matches};
use crate::skirmish::{Catalog, Command, Role, Skirmish};

/// Blueprint roots after the mod list and the factions' re-skins — what
/// [`Catalog::from_roots_with_mods`] derives its roster from.
fn final_roots(mut roots: BTreeMap<String, Value>, mods: &[crate::mods::Mod]) -> BTreeMap<String, Value> {
    crate::mods::apply(&mut roots, mods).unwrap();
    let defs = crate::faction::registry(mods).unwrap();
    crate::faction::apply_reskins(&mut roots, &defs).unwrap();
    roots
}

fn content_mod() -> crate::mods::Mod {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
    crate::mods::Mod::load_dir(&dir).expect("content package loads")
}

/// (catalog, blueprint facts by id) for the given roots plus the content package.
fn catalog_and_infos(roots: BTreeMap<String, Value>, game_dir: &Path) -> (Catalog, BTreeMap<String, BpInfo>) {
    let mods = [content_mod()];
    let fin = final_roots(roots.clone(), &mods);
    let cat = Catalog::from_roots_with_mods(game_dir, roots, &mods).unwrap();
    let cats: Vec<String> = cat.factions.iter().map(|f| f.category.to_ascii_uppercase()).collect();
    let infos =
        fin.iter().map(|(id, r)| (id.clone(), BpInfo::from_blueprint(id, r).with_faction_cats(&cats))).collect();
    (cat, infos)
}

/// The FA rule from the blueprints alone (commanders: their engineering suite up to `suite`).
fn blueprint_allows(infos: &BTreeMap<String, BpInfo>, cat: &Catalog, b: &str, t: &str, suite: Option<u8>) -> bool {
    let (Some(bi), Some(ti), Some(tt)) = (infos.get(b), infos.get(t), cat.get(t)) else {
        return false;
    };
    if b == t || bi.faction() != ti.faction() {
        return false;
    }
    if suite.is_some_and(|s| tt.tier > s) {
        return false;
    }
    bi.buildable.iter().chain(bi.enh_adds.iter()).any(|e| expr_matches(e, &ti.cats))
}

/// Every constructor of the catalog against every structure / experimental: the sim refuses
/// by the builder rule exactly when the blueprint does not allow the pair, and the build
/// card offers exactly what the sim accepts. Returns the number of allowed pairs checked.
fn check_every_pair(cat: &Catalog, infos: &BTreeMap<String, BpInfo>) -> usize {
    let targets: Vec<String> = cat
        .types
        .values()
        .filter(|t| t.role.is_structure() || t.role == Role::Experimental)
        .map(|t| t.id.clone())
        .collect();
    let builders: Vec<String> = cat
        .types
        .values()
        .filter(|t| t.role.is_builder() || t.ext.mobile_builder)
        .filter(|t| cat.roster.entries.get(&t.id).is_some_and(|e| e.faction.is_some()))
        .map(|t| t.id.clone())
        .collect();
    assert!(builders.len() >= 20, "too few builders: {builders:?}");
    let mut allowed_pairs = 0;
    let mut mismatches: Vec<String> = Vec::new();
    for b in &builders {
        let fi = cat.roster.entries[b].faction.unwrap();
        let other = (fi + 1) % cat.factions.len();
        let mut w = crate::balance_patch::synthetic_world(cat.clone(), fi, other, 1).unwrap();
        let id = w.spawn_unit(0, b, (100 * crate::sim::SCALE, 100 * crate::sim::SCALE)).unwrap();
        let suites: &[Option<u8>] =
            if w.unit(id).unwrap().role == Role::Commander { &[Some(1), Some(2), Some(3)] } else { &[None] };
        for &suite in suites {
            if let Some(s) = suite {
                w.units.get_mut(&id).unwrap().enh.engineering_tier = s;
            }
            let card: std::collections::BTreeSet<String> =
                command_card::construction_options_for_units(cat, fi, &[w.unit(id).unwrap()])
                    .into_iter()
                    .map(|c| c.unit_type)
                    .collect();
            for t in &targets {
                let want = blueprint_allows(infos, cat, b, t, suite);
                let before = w.build_rule_refusals(0);
                w.apply_command_direct(
                    0,
                    Command::Build {
                        builder: id,
                        unit_type: t.clone(),
                        x: 140 * crate::sim::SCALE,
                        y: 140 * crate::sim::SCALE,
                        queue: true,
                    },
                );
                let sim_ok = w.build_rule_refusals(0) == before;
                if sim_ok != want {
                    mismatches.push(format!("{b} (suite {suite:?}) -> {t}: blueprint {want}, sim {sim_ok}"));
                }
                if card.contains(t) != sim_ok {
                    mismatches.push(format!("{b} (suite {suite:?}) -> {t}: card {}, sim {sim_ok}", card.contains(t)));
                }
                allowed_pairs += usize::from(want);
            }
            w.apply_command_direct(0, Command::Stop { units: vec![id] });
        }
    }
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
    allowed_pairs
}

/// Phase 203 exit: every FA and content builder × structure pair of the install is accepted
/// exactly when the blueprint allows it (skipped without an install).
#[test]
fn every_installed_builder_builds_exactly_what_its_blueprint_allows() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let roots = Catalog::read_blueprints(&game_dir).unwrap();
    let (cat, infos) = catalog_and_infos(roots, &game_dir);
    let n = check_every_pair(&cat, &infos);
    assert!(n > 500, "only {n} allowed pairs");
    // The owner's report: a UEF T1 engineer may not start the T2 shield generator; T2 may.
    let fi = cat.faction_index("uef").unwrap();
    assert!(!cat.may_build_type(fi, "UEL0105", 1, "UEB4202"));
    assert!(cat.may_build_type(fi, "UEL0208", 2, "UEB4202"));
    // Cybran's ED2 shield is an upgrade of ED1 only: no builder places it.
    let ci = cat.faction_index("cybran").unwrap();
    assert!(!cat.directly_buildable(ci, "URB4204"));
    assert!(cat.directly_buildable(ci, "URB4202"));
}

/// The same check on the synthetic FA blueprints plus the content package (always runs).
#[test]
fn every_synthetic_builder_builds_exactly_what_its_blueprint_allows() {
    let (cat, infos) = catalog_and_infos(crate::faction::synthetic::synthetic_fa_roots(), Path::new("/nonexistent"));
    let n = check_every_pair(&cat, &infos);
    assert!(n > 100, "only {n} allowed pairs");
    for key in ["uef", "cybran", "aeon", "seraphim", "bloom", "lattice", "rustborn"] {
        let fi = cat.faction_index(key).unwrap();
        let f = &cat.factions[fi];
        // A T1 engineer never places the faction's T2 shield / T3 generator / experimental.
        for slot in [&f.shield, &f.t3_pgen, &f.experimental] {
            if !slot.is_empty() && cat.get(slot).is_some() {
                assert!(!cat.may_build_type(fi, &f.engineer, 1, slot), "{key}: T1 engineer may start {slot}");
            }
        }
    }
}

/// Hand-made test catalogs (no roster) keep the faction-slot fallback, gated by the
/// builder's tier; a real blueprint without build options (an engineering drone) builds
/// nothing.
#[test]
fn hand_made_builders_use_the_faction_slots_up_to_their_tier() {
    let mut cat = crate::skirmish::tests::test_catalog();
    assert!(cat.roster.options.is_empty());
    let f = cat.factions[0].clone();
    assert!(cat.may_build_type(0, &f.engineer, 1, &f.factory));
    let t2 = cat.types.values().find(|t| cat.faction_can_build(0, &t.id) && t.tier == 2).map(|t| t.id.clone());
    if let Some(t2) = t2 {
        assert!(!cat.may_build_type(0, &f.engineer, 1, &t2), "T1 test engineer may start T2 {t2}");
        assert!(cat.may_build_type(0, &f.engineer, 2, &t2));
    }
    // A roster entry without options builds nothing.
    let e = crate::roster::RosterEntry {
        id: f.engineer.clone(),
        name: String::new(),
        faction: Some(0),
        tier: 1,
        role: Some(Role::Engineer),
        group: None,
        categories: Default::default(),
        status: crate::roster::Status::Playable,
    };
    std::sync::Arc::make_mut(&mut cat.roster).entries.insert(f.engineer.clone(), e);
    assert!(!cat.may_build_type(0, &f.engineer, 1, &f.factory));
    let _ = Skirmish::may_build;
}
