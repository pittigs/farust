//! Phase 130 tests: placeholder art passes the importer cleanly, `faction new` scaffolds a mod
//! that `faction check` accepts, and faction mods (the scaffold and the committed example made by
//! the docs dry run) load and play headless AI matches.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::*;
use crate::asset_import::{import_unit_dir, validate_icon};
use crate::content_pack::tests::Scratch;
use crate::jobs::WorkerPool;
use crate::pathfinding::PathGrid;
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Catalog, GameResult, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

/// The example faction mod committed by the Phase 130 docs dry run.
pub(crate) fn example_mod_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/factions/sporeling")
}

fn opts(key: &str) -> NewFaction {
    NewFaction {
        key: key.into(),
        name: "Test Pact".into(),
        color: [0xC0, 0x4A, 0x2A],
        author: "farust tests".into(),
        no_art: false,
    }
}

#[test]
fn every_placeholder_shape_imports_without_warnings() {
    let s = Scratch::new("kit-shapes");
    for shape in Shape::ALL {
        let id = format!("kit_{}", shape.key());
        let src = s.0.join(&id);
        write_placeholder_sources(&src, &id, shape, 2, [0x30, 0x60, 0x90]).unwrap();
        let out = import_unit_dir(&src, &id, "kit", shape.class(), "Kit").unwrap();
        assert!(out.warnings.is_empty(), "{id}: {:?}", out.warnings);
        let clips: Vec<&str> = out
            .files
            .iter()
            .filter(|(p, _)| p.contains("/anims/"))
            .map(|(p, _)| p.rsplit('_').next().unwrap())
            .collect();
        assert!(clips.contains(&"idle.sca"), "{id}: {clips:?}");
        assert_eq!(clips.contains(&"move.sca"), shape.mobile(), "{id}: {clips:?}");
        assert!(out.files.iter().any(|(p, _)| p.ends_with(&format!("{id}_select.wav"))));
        assert_eq!(out.files.iter().any(|(p, _)| p.ends_with(&format!("{id}_fire.wav"))), shape.armed());
        let icon = placeholder_icon(shape, 2);
        assert!(validate_icon(&icon, "rest").unwrap().is_empty(), "{id} icon");
    }
}

#[test]
fn placeholders_are_deterministic_and_the_voice_set_is_complete() {
    assert_eq!(placeholder_glb("kit_tank", Shape::Tank), placeholder_glb("kit_tank", Shape::Tank));
    assert_ne!(placeholder_select_wav("kit_tank"), placeholder_select_wav("kit_flak"));
    let set = placeholder_voice_set("kit");
    let n = crate::audio_play::AnnouncerEvent::ALL.len()
        + crate::audio_play::SELECT_CATEGORIES.len()
        + crate::audio_play::ACK_KINDS.len()
        + crate::audio_play::MUSIC_STINGERS.len()
        + 12;
    assert_eq!(set.len(), n);
    for (rel, bytes) in &set {
        let clip = crate::asset_import::decode_wav(bytes).unwrap();
        assert_eq!(clip.sample_rate, 48_000, "{rel}");
        assert!(clip.frames() > 0, "{rel}");
        let peak = clip.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.891, "{rel}: peak {peak}");
    }
    assert!(valid_key("ember").is_ok());
    for bad in ["", "Ember", "1st", "ember_pact", "uef", "bloom", "averyveryverylongkey"] {
        assert!(valid_key(bad).is_err(), "{bad}");
    }
}

#[test]
fn scaffolded_mod_passes_faction_check_and_package_check() {
    let s = Scratch::new("kit-scaffold");
    let dir = s.0.join("ember");
    let notes = scaffold(&dir, &opts("ember")).unwrap();
    assert!(!notes.iter().any(|n| n.contains("warning")), "{notes:?}");
    // Deterministic: a second scaffold has the same package manifest (every file hash).
    let dir2 = s.0.join("ember2");
    scaffold(&dir2, &opts("ember")).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("package.toml")).unwrap(),
        std::fs::read_to_string(dir2.join("package.toml")).unwrap()
    );
    // A non-empty target is refused.
    assert!(scaffold(&dir, &opts("ember")).unwrap_err().contains("not empty"));
    let r = check_mod(&dir, Path::new("/nonexistent"), Some(crate::faction::tests::synthetic_fa_roots())).unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    // The synthetic catalog has no maps: the tutorial's map is the only thing not checked; the
    // scaffold's lore placeholders are flagged until the modder replaces them.
    assert!(
        r.warnings.iter().all(|w| w.contains("map checks skipped") || w.contains("scaffold's placeholder text")),
        "{:?}",
        r.warnings
    );
    assert!(r.warnings.iter().any(|w| w.contains("scaffold's placeholder text")), "{:?}", r.warnings);
    assert!(r.notes.iter().any(|n| n.contains("10 playable unit(s)")), "{:?}", r.notes);
    assert!(r.notes.iter().any(|n| n.contains("art 10/10 units, loc 10/10 units")), "{:?}", r.notes);
    assert!(r.notes.iter().any(|n| n.contains("tutorial challenge 'ember_tutorial'")), "{:?}", r.notes);
    // Breaking the build tree is caught: the factory no longer produces tanks.
    let fac = dir.join("units/ember_factory/ember_factory_unit.bp");
    let text = std::fs::read_to_string(&fac).unwrap();
    std::fs::write(&fac, text.replace("'BUILTBYTIER1FACTORY EMBER MOBILE LAND', ", "")).unwrap();
    let r = check_mod(&dir, Path::new("/nonexistent"), Some(crate::faction::tests::synthetic_fa_roots())).unwrap();
    assert!(r.errors.iter().any(|e| e.contains("cannot produce land unit EMBER_TANK")), "{:?}", r.errors);
    assert!(r.errors.iter().any(|e| e.contains("package:")), "edited file fails the hash check: {:?}", r.errors);

    // Removing a unit without updating the roster names the slot, not the FA data files; the
    // removed unit's art left behind is flagged as an orphan once the roster is fixed.
    std::fs::remove_dir_all(dir.join("units/ember_artillery")).unwrap();
    let r = check_mod(&dir, Path::new("/nonexistent"), Some(crate::faction::tests::synthetic_fa_roots())).unwrap();
    assert!(
        r.errors.iter().any(|e| e.contains("names 'EMBER_ARTILLERY'") && e.contains("update Roster")),
        "{:?}",
        r.errors
    );
    assert!(r.errors.iter().any(|e| e.contains("Ai.React names 'EMBER_ARTILLERY'")), "{:?}", r.errors);
    let ff = dir.join("factions/ember/ember_faction.bp");
    let text = std::fs::read_to_string(&ff).unwrap();
    let text = text
        .replace("{ 'ember_tank', 'ember_artillery', 'ember_flak' }", "{ 'ember_tank', 'ember_flak' }")
        .replace("Units = { 'ember_artillery' }", "Units = { 'ember_tank' }");
    std::fs::write(&ff, text).unwrap();
    std::fs::write(&fac, std::fs::read_to_string(dir2.join("units/ember_factory/ember_factory_unit.bp")).unwrap())
        .unwrap();
    let r = check_mod(&dir, Path::new("/nonexistent"), Some(crate::faction::tests::synthetic_fa_roots())).unwrap();
    assert!(r.errors.iter().all(|e| e.contains("package:")), "{:?}", r.errors);
    assert!(r.warnings.iter().any(|w| w.contains("art 'ember_artillery' is shipped but no unit")), "{:?}", r.warnings);
}

#[test]
fn mod_tutorial_challenges_are_found_and_audited() {
    let s = Scratch::new("kit-tutorial");
    let dir = s.0.join("ember");
    scaffold(&dir, &opts("ember")).unwrap();
    let m = crate::mods::Mod::load_dir(&dir).unwrap();
    let mods = vec![m];
    let all = crate::challenge::mod_challenges_in(&mods);
    assert_eq!(all.iter().map(|c| c.id()).collect::<Vec<_>>(), ["ember_tutorial"]);
    let t = crate::challenge::mod_tutorial_for("ember", &mods).unwrap();
    assert_eq!((t.category(), t.faction()), ("tutorial", "ember"));
    assert!(crate::challenge::mod_tutorial_for("bloom", &mods).is_none());

    // Presentation audit: the mod faction gets its own row at 100 %.
    let mut roots = crate::faction::tests::synthetic_fa_roots();
    crate::mods::apply(&mut roots, &mods).unwrap();
    let catalog =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &mods)
            .unwrap();
    let icon_names = crate::strategic_icons::catalog_icon_names(&catalog);
    let list: Vec<String> = icon_names.values().cloned().collect();
    let atlas = crate::scene::load_strategic_icon_atlas(None, &list);
    let mut lib = crate::xact::CueLibrary::empty();
    lib.scan_content_dir(&dir);
    let loc = crate::loc::LocDb::load_with_mods(Path::new("/nonexistent"), &mods);
    let defs = crate::faction::registry(&mods).unwrap();
    let rep = crate::presentation_audit::audit_loaded(
        &catalog,
        &roots,
        &atlas,
        &icon_names,
        &mut lib,
        &loc,
        &defs,
        std::slice::from_ref(&dir),
        false,
        false,
    );
    let f = rep.factions.iter().find(|f| f.faction == "ember").expect("ember row");
    assert!(f.original && f.units_total == 10, "{f:?}");
    assert_eq!(f.tutorial_id.as_deref(), Some("ember_tutorial"));
    assert!(f.is_complete_original(), "{:?}", f.missing);
}

/// A 512 m synthetic map with mass points around both starts and in the middle.
fn synthetic_match(cat: Catalog, f0: usize, f1: usize, seed: u64) -> Skirmish {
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
            ArmySetup { name: "ARMY_1".into(), faction: f0, start: (60 * u, 60 * u), team: 0 },
            ArmySetup { name: "ARMY_2".into(), faction: f1, start: (450 * u, 450 * u), team: 1 },
        ],
        seed,
    )
    .unwrap()
}

/// Plays AI vs AI until a result or `cap` ticks: (result, ticks, hash, units built by army 0).
fn play(mut w: Skirmish, diffs: [Difficulty; 2], threads: usize, cap: u64) -> (Option<GameResult>, u64, u64, u32) {
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    let mut ais: Vec<ScriptedAi> = (0..2).map(|a| ScriptedAi::with_difficulty(a as u8, diffs[a])).collect();
    while w.tick() < cap && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
    }
    (w.result(), w.tick(), w.state_hash(), w.armies()[0].units_built)
}

fn mod_catalog(dir: &Path) -> (Catalog, usize) {
    let m = crate::mods::Mod::load_dir(dir).unwrap();
    let cat =
        Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[m])
            .unwrap();
    let fi = cat.factions.iter().position(|f| f.def.as_ref().is_some_and(|d| !d.is_builtin())).unwrap();
    (cat, fi)
}

/// The scaffold's faction (hard AI) plays a full match against easy synthetic Cybran and wins it.
#[test]
fn scaffolded_faction_plays_a_full_ai_match() {
    let s = Scratch::new("kit-match");
    let dir = s.0.join("ember");
    scaffold(&dir, &NewFaction { no_art: true, ..opts("ember") }).unwrap();
    let (cat, fi) = mod_catalog(&dir);
    let (r, t, h, built) = play(synthetic_match(cat, fi, 1, 130), [Difficulty::Hard, Difficulty::Easy], 1, 60_000);
    eprintln!("scaffold ember vs cybran: {r:?} at tick {t}, hash {h:016x}, built {built}");
    assert_eq!(r, Some(GameResult::Victory(0)), "after {t} ticks");
}

/// Phase 130 exit: the example faction mod written by a fresh agent from the docs alone
/// (`examples/factions/sporeling`) passes `faction check`, and plays a headless hard-AI match
/// to the end on the synthetic catalog, identically on 1 and 4 threads.
#[test]
fn phase130_exit_example_faction_mod_plays_a_headless_ai_match() {
    let dir = example_mod_dir();
    let r = check_mod(&dir, Path::new("/nonexistent"), Some(crate::faction::tests::synthetic_fa_roots())).unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert!(r.notes.iter().any(|n| n.contains("10 playable unit(s)")), "{:?}", r.notes);
    let (cat, fi) = mod_catalog(&dir);
    let roster = cat.faction_roster(fi);
    assert_eq!(roster.len(), 10, "{:?}", roster.iter().map(|t| &t.id).collect::<Vec<_>>());
    let (r1, t1, h1, b1) =
        play(synthetic_match(cat.clone(), fi, 1, 7), [Difficulty::Hard, Difficulty::Easy], 1, 60_000);
    eprintln!("example mod vs cybran: {r1:?} at tick {t1}, hash {h1:016x}, built {b1}");
    assert!(r1.is_some(), "the match did not finish in {t1} ticks");
    assert!(b1 >= 20, "the mod's AI built only {b1} units");
    let (r4, t4, h4, b4) = play(synthetic_match(cat, fi, 1, 7), [Difficulty::Hard, Difficulty::Easy], 4, 60_000);
    assert_eq!((r1, t1, h1, b1), (r4, t4, h4, b4), "1 thread vs 4 threads");
}

/// With FA data (skipped without): the example mod's hard AI plays real hard-AI UEF on a real
/// map to the end.
#[test]
fn phase130_example_faction_mod_plays_hard_ai_on_fa_data() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let Ok(map) = crate::skirmish::MapContext::load(&game_dir, "SCMP_007") else {
        return crate::test_support::skip::skip_no_fa();
    };
    let m = crate::mods::Mod::load_dir(&example_mod_dir()).unwrap();
    let cat = Catalog::load_with_mods(&game_dir, &[m]).unwrap();
    let fi = cat.factions.iter().position(|f| f.def.as_ref().is_some_and(|d| !d.is_builtin())).unwrap();
    let w = Skirmish::on_map(cat, &map, &[(0, fi), (1, 0)], 7).unwrap();
    let (r, t, h, built) = play(w, [Difficulty::Hard, Difficulty::Hard], 4, 72_000);
    eprintln!("example mod vs UEF on SCMP_007: {r:?} at tick {t}, hash {h:016x}, built {built}");
    assert!(r.is_some(), "FA-data match did not finish in {t} ticks");
}
