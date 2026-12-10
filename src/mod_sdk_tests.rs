//! Phase 116 tests: `mod check`, the ability sandbox, and the example mods in `examples/mods/`
//! — each is loaded the way the engine loads an enabled mod and, where it applies, plays a
//! headless match on synthetic data (no Forged Alliance install needed).

use std::path::{Path, PathBuf};

use super::*;
use crate::skirmish::{GameOptions, GameResult, MapContext};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const U: i64 = SCALE;

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("mods").join(name)
}

fn synth_catalog(mods: &[Mod]) -> Catalog {
    Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), mods).unwrap()
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("farust-p116-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------------------------
// Ability mod
// ---------------------------------------------------------------------------------------------

fn sandbox_run(cat: Catalog) -> SandboxResult {
    let own = cat.factions[0].land_units[0].clone();
    let foe = cat.factions[1].land_units[0].clone();
    let o = SandboxOpts {
        unit: "RBL0101".into(),
        enhance: vec!["Overdrive".into(), "Bulwark".into(), "JumpDrive".into()],
        with: vec![(own, 3)],
        vs: vec![(foe, 4)],
        distance: 60,
        seconds: 60,
        every: 10,
        teleport: Some((260, 256)),
        launch: false,
        seed: 116,
    };
    let mut log = Vec::new();
    let r = run_sandbox(cat, &o, &mut |l| log.push(l)).unwrap();
    for l in &log {
        eprintln!("{l}");
    }
    r
}

/// Phase 116: the example ability mod passes `mod check` without findings and its abilities
/// (aura, named buff + enhancement beam, shield, teleport) work in a headless sandbox match,
/// deterministically.
#[test]
fn phase116_example_ability_mod_checks_clean_and_works_in_a_headless_match() {
    let dir = example("rally_banner");
    let rep = check_mod(&dir, None).unwrap();
    assert!(rep.errors.is_empty() && rep.warnings.is_empty(), "{rep:?}");
    let m = Mod::load_dir(&dir).unwrap();
    assert_eq!(m.uid, "farust-example-rally-banner");
    assert_eq!(m.buff_blueprints().unwrap().len(), 2, "both (commented) buff files are buffs, not units");
    let cat = synth_catalog(std::slice::from_ref(&m));
    assert!(cat.get("RBL0101").is_some(), "the new unit joins the UEF roster through its categories");
    let t = cat.get("RBL0101").unwrap();
    assert_eq!(t.ext.enhancements.len(), 3);
    assert_eq!(cat.buffs.len(), 2);

    let r = sandbox_run(cat.clone());
    assert_eq!(r.installed, ["Overdrive", "Bulwark", "JumpDrive"]);
    assert!(r.teleported, "the jump drive warped the unit");
    assert!(r.buffs_seen.contains("RallySpeed"), "the aura buffed the escort: {:?}", r.buffs_seen);
    assert!(r.unit_alive && r.enemies_left < r.enemies_total, "{r:?}");
    assert_eq!(sandbox_run(cat).hash, r.hash, "same inputs, same game");
}

#[test]
fn sandbox_shows_the_buffed_stats() {
    let m = Mod::load_dir(&example("rally_banner")).unwrap();
    let cat = synth_catalog(std::slice::from_ref(&m));
    let o = SandboxOpts {
        unit: "RBL0101".into(),
        enhance: vec!["Overdrive".into()],
        seconds: 8,
        every: 8,
        ..Default::default()
    };
    let mut log = Vec::new();
    run_sandbox(cat.clone(), &o, &mut |l| log.push(l)).unwrap();
    let text = log.join("\n");
    assert!(text.contains("installed Overdrive: hp 900/900"), "{text}");
    assert!(text.contains("Cannon dmg 30 rng 20 2.00/s"), "×1.5 damage, twice the rate: {text}");
    assert!(text.contains("Lance dmg"), "the enhancement weapon appears: {text}");
    let bad = SandboxOpts { unit: "RBL0101".into(), enhance: vec!["Nope".into()], ..Default::default() };
    let e = run_sandbox(cat, &bad, &mut |_| {}).unwrap_err();
    assert!(e.contains("has no enhancement 'Nope'") && e.contains("Overdrive"), "{e}");
    assert_eq!(parse_groups("UEL0201x3, url0107").unwrap(), [("UEL0201".into(), 3), ("URL0107".into(), 1)]);
    assert!(parse_groups("UEL0201x0").is_err());
}

#[test]
fn mod_check_reports_typos_and_dangling_references() {
    let s = Scratch::new("check");
    s.write("mod_info.lua", "name = \"Bad\"\nuid = \"bad mod\"\nversion = \"1.x\"\n");
    s.write(
        "units/BAD0101/BAD0101_unit.bp",
        "UnitBlueprint {
            Categories = { 'UEF', 'MOBILE', 'LAND' },
            Weapon = { { Label = 'Gun', Damage = 5, MaxRadius = 10 },
                       { Label = 'Ray', Damage = 5, MaxRadius = 10, EnabledByEnhancement = 'Missing' } },
            Aura = { Period = 1, Buffs = { 'Ghost' } },
            Enhancements = {
                Slots = { Back = {} },
                Plating = { Slot = 'Back', BuildTime = 10, NewHeath = 500, Icon = 'x', Prerequisite = 'Nothing',
                            Buffs = { { Affects = { MoveMul = { Mult = 2 }, Damage = { Add = 1, Weapons = { 'Cannon' } } } } } },
            },
        }",
    );
    s.write(
        "units/BAD0102/BAD0102_unit.bp",
        "UnitBlueprint {
            Categories = { 'UEF', 'MOBILE', 'LAND' },
            Weapon = { { Label = 'Zapper', Damage = 5, MaxRadius = 10 } },
            Aura = { Radius = 10, Period = 2, Buffs = { 'Short' } },
            Enhancements = { Slots = { RCH = {} }, Core = { Slot = 'RCH', BuildTime = 5, Buffs = { 'Lens' } } },
        }",
    );
    s.write(
        "units/buffs/short.bp",
        "BuffBlueprint { Name = 'Short', Duration = 1, Affects = { Regen = { Add = 2 } } }",
    );
    s.write(
        "units/buffs/lens.bp",
        "BuffBlueprint { Name = 'Lens', Affects = { MaxRadius = { Add = 4, Weapons = { 'Zaper' } } } }",
    );
    s.write("units/buffs/fast.bp", "-- a comment first\nBuffBlueprint { Name = 'Fast', Stacks = 'SOMETIMES', Affects = { MoveMult = { Mult = 2, Mlt = 3 } } }");
    let rep = check_mod(&s.0, None).unwrap();
    let all = format!("{:#?}", rep);
    for needle in [
        "uid 'bad mod' cannot be published",
        "mod_info.lua: mod 'Bad'",
        "buff 'Ghost' is not defined",
        "an aura needs Radius > 0",
        "EnabledByEnhancement 'Missing'",
        "Prerequisite 'Nothing'",
        "unknown key 'NewHeath' (did you mean 'NewHealth'?)",
        "affect 'MoveMul' is not modelled and is ignored (did you mean 'MoveMult'?)",
        "no weapon labelled 'Cannon'",
        "Stacks 'SOMETIMES'",
        "unknown key 'Mlt' (did you mean 'Mult'?)",
        "ignored by the engine (display / FA script keys): Icon",
        "BAD0102.Aura.Buffs[0] ('Short'): the buff lasts 1 s but BAD0102.Aura re-applies it only every 2 s",
        "BAD0102.Enhancements.Core.Buffs[0] ('Lens').Affects.MaxRadius: no weapon labelled 'Zaper'",
        "Plating.Buffs[0].Affects.Damage: no weapon labelled 'Cannon'",
    ] {
        assert!(all.contains(needle), "missing {needle:?} in {all}");
    }
    assert!(!all.contains("BuffBlueprint without"), "the commented buff file is a buff");
}

#[test]
fn known_enhancement_keys_are_in_the_reference() {
    let reference: String = crate::modding_ref::ENHANCEMENT_FIELDS
        .iter()
        .map(|f| f.key)
        .chain(crate::modding_ref::BP_EXTENSIONS.iter().flat_map(|(_, ks)| ks.iter().map(|k| k.path)))
        .collect::<Vec<_>>()
        .join(" ");
    for k in KNOWN_ENH_KEYS {
        assert!(reference.contains(k), "enhancement key {k} is not documented");
    }
}

// ---------------------------------------------------------------------------------------------
// Game-mode mod
// ---------------------------------------------------------------------------------------------

/// Flat 512 × 512 synthetic map with two starts and mass around them.
fn synth_map(id: &str) -> MapContext {
    use crate::pathfinding::PathGrid;
    let mut m = crate::mission::test_map_context(id);
    m.size = (512 * U, 512 * U);
    m.grid = PathGrid::new(128, 128, 4 * U);
    m.naval_grid = PathGrid::new(128, 128, 4 * U);
    m.amphib_grid = PathGrid::new(128, 128, 4 * U);
    m.scmap.map_width = 512.0;
    m.scmap.map_height = 512.0;
    let corners = [(60i64, 60i64), (450, 450)];
    m.starts = corners.iter().enumerate().map(|(i, &(x, z))| (format!("ARMY_{}", i + 1), (x * U, z * U))).collect();
    let mut mass = Vec::new();
    for (bx, by) in corners {
        for (dx, dy) in [(-18i64, -10i64), (18, -10), (-12, 20), (14, 22), (30, 0), (-30, 4)] {
            mass.push(((bx + dx) * U, (by + dy) * U));
        }
    }
    for (x, y) in [(256, 120), (120, 256), (392, 256), (256, 392)] {
        mass.push((x * U, y * U));
    }
    m.mass_points = mass;
    m
}

fn play_mode(mode: &crate::game_mode::GameMode, teams: [u8; 2], cap: u64) -> (Option<GameResult>, u64, u64) {
    let map = synth_map("P116_MODES");
    let mut options = GameOptions::default();
    mode.apply_options(&mut options);
    let setups = (0..2)
        .map(|i| ArmySetup { name: map.starts[i].0.clone(), faction: i, start: map.starts[i].1, team: teams[i] })
        .collect();
    let mut w = crate::game_mode::build_world(synth_catalog(&[]), &map, setups, 116, options, Some(mode)).unwrap();
    let mut ais: Vec<ScriptedAi> = (0..2).map(|a| ScriptedAi::with_difficulty(a as u8, Difficulty::Hard)).collect();
    while w.tick() < cap && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
    }
    (w.result(), w.tick(), w.state_hash())
}

/// Phase 116: the example game-mode mod's modes are found through the mod (load order after the
/// built-ins), lint clean on the synthetic catalog and map, and each plays a full hard-AI match
/// headless to its own win condition.
#[test]
fn phase116_example_mode_mod_lists_lints_and_plays() {
    let notes = crate::content_pack::check_dir(&example("frontier_modes")).unwrap();
    assert!(notes.iter().all(|n| !n.contains("warning")), "{notes:?}");
    let m = Mod::load_dir(&example("frontier_modes")).unwrap();
    let (modes, warnings) = crate::game_mode::modes_from(std::slice::from_ref(&m), None);
    assert!(warnings.is_empty(), "{warnings:?}");
    let ids: Vec<&str> = modes.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(&ids[ids.len() - 2..], ["blitz_hill", "scrap_siege"]);
    let cat = synth_catalog(&[]);
    let map = synth_map("P116_MODES");
    for mode in &modes[modes.len() - 2..] {
        let (errors, warns) = crate::game_mode::lint(&mode.source, Some(&cat), Some(&map));
        // The synthetic catalog has no T2 units, so `t2` tokens fall back (a warning only).
        assert!(
            errors.is_empty() && warns.iter().all(|w| w.contains("falls back")),
            "{}: {errors:?} {warns:?}",
            mode.id
        );
    }
    let hill = modes.iter().find(|x| x.id == "blitz_hill").unwrap();
    let (r, t, h) = play_mode(hill, [0, 1], 12 * 60 * TICK_HZ + 10);
    eprintln!("blitz_hill: {r:?} at tick {t}, hash {h:016x}");
    assert!(matches!(r, Some(GameResult::Victory(_) | GameResult::Draw)), "{r:?} at {t}");
    assert!(t <= 12 * 60 * TICK_HZ + 1, "decided by the hill (target or time limit)");
    let siege = modes.iter().find(|x| x.id == "scrap_siege").unwrap();
    let (r, t, h) = play_mode(siege, [0, 1], 16 * 60 * TICK_HZ);
    eprintln!("scrap_siege: {r:?} at tick {t}, hash {h:016x}");
    assert!(r.is_some(), "the survival match ends (waves cleared, time survived or players defeated) — {t}");
}

// ---------------------------------------------------------------------------------------------
// Mission / map pack
// ---------------------------------------------------------------------------------------------

/// Phase 116: the example mission / map pack ships a map that lints clean and a mission (also a
/// challenge) on it; the mission plays headless on that map with the hard AI as the player and
/// is won at 6:00.
#[test]
fn phase116_example_mission_pack_loads_and_plays_on_its_own_map() {
    let dir = example("frontier_ops");
    let m = Mod::load_dir(&dir).unwrap();
    crate::content_pack::check_dir(&dir).expect("a valid content package (hashes, licence, credits)");
    let roots = crate::map_pack::mod_map_roots(std::slice::from_ref(&m));
    assert_eq!(roots.len(), 1, "{roots:?}");
    let map_dir = dir.join("maps").join("FRONTIER_PASS");
    let lint = crate::pack_lint::lint_map(&map_dir, Path::new("/nonexistent"));
    assert_eq!(lint.errors(), 0, "{:?}", lint.issues);
    let (missions, errors) = crate::map_pack::missions_from(std::slice::from_ref(&m), None);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(missions.len(), 1);
    assert_eq!((missions[0].name.as_str(), missions[0].map.as_str()), ("Frontier Hold", "FRONTIER_PASS"));
    let mission = crate::mission::Mission::parse(&missions[0].source).unwrap();
    assert_eq!(mission.challenge.as_ref().map(|c| c.id.as_str()), Some("frontier_hold"));

    let files = crate::scenario::map_files_from_dir(
        "FRONTIER_PASS",
        &map_dir,
        Path::new("/nonexistent"),
        crate::scenario::MapSource::default(),
    )
    .unwrap()
    .expect("a _scenario.lua");
    let map = MapContext::load_files(Path::new("/nonexistent"), &files).unwrap();
    assert_eq!(map.starts.len(), 2);
    let o =
        crate::mission::HeadlessOpts { seed: 1, max_ticks: 9000, human_ai: Some("hard"), record: false, trace: None };
    let run =
        crate::mission::run_headless_on(mission, synth_catalog(&[]), &map, &o, &mut |l| eprintln!("{l}")).unwrap();
    assert_eq!(run.world.result(), Some(GameResult::Victory(0)), "at tick {}", run.world.tick());
    assert_eq!(run.world.tick(), 6 * 60 * TICK_HZ);
}
