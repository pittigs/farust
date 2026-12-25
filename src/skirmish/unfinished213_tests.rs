//! Phase 213: what an unfinished unit may do.
//!
//! FA (`lua.scd` `lua/sim/Unit.lua`, `lua/defaultunits.lua`): a unit under construction is a
//! real unit from `OnCreate` on, with `IsBeingBuilt()` true until `OnStopBeingBuilt`. Intel
//! (`SetupIntel`), shields, idle effects, `ActiveLoop`, `AnimationPermOpen` and movement
//! effects start only in `OnStopBeingBuilt`; adjacency skips it (`OnAdjacentTo`), it has no
//! death weapon (`DoDeathWeapon`) and no death clip (`OnKilled`); its wreck carries its
//! fraction of the mass (`CreateWreckageProp`). farust models the unit under construction as a
//! [`BuildJob`] on its builder (structures and field experimentals on the engineer, units on
//! the factory, upgrades on the old unit): it is a site, not a unit, until it completes.
//!
//! One test per system on a half-built unit, on the FA install (skipped without one). Each
//! test that pins a right row also completes the build and checks the system then works, so
//! it cannot pass by accident. Rows where farust differs from FA in the sim are written as
//! FA's behaviour and `#[ignore]`d until a rules bump (Phase 213 sim deltas, `docs/PLAN.md`).

use std::sync::OnceLock;

use super::*;

/// The FA install's catalog, loaded once (`None` without an install).
fn fa_catalog() -> Option<&'static Catalog> {
    static CAT: OnceLock<Option<Catalog>> = OnceLock::new();
    CAT.get_or_init(|| {
        let gd = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&gd).join("units.scd").is_file() {
            return None;
        }
        Catalog::load(&gd).ok().filter(|c| c.get("UEL0105").is_some() && c.get("UEL0401").is_some())
    })
    .as_ref()
}

/// Centre of the synthetic 512 m map (no mass point within 100 m).
const C: (i64, i64) = (256 * SCALE, 256 * SCALE);

fn at(dx: i64, dz: i64) -> (i64, i64) {
    (C.0 + dx * SCALE, C.1 + dz * SCALE)
}

/// UEF (army 0) against Cybran (army 1) on the flat synthetic map, no commanders.
fn world() -> Option<Skirmish> {
    let cat = fa_catalog()?;
    let (uef, cyb) = (cat.faction_index("uef")?, cat.faction_index("cybran")?);
    let mut w = crate::balance_patch::synthetic_world(cat.clone(), uef, cyb, 1).ok()?;
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    // A storage bank 140 m away (storage has no production, upkeep or adjacency in reach),
    // so topped-up stores are not clamped to nothing.
    for k in 0..6 {
        for (a, x) in [(0, -150), (1, 150)] {
            w.spawn_unit(a, "UEB1105", at(x, -150 + k * 8))?;
            w.spawn_unit(a, "UEB1106", at(x + 8, -150 + k * 8))?;
        }
    }
    w.rebuild_spatial();
    Some(w)
}

fn top_up(w: &mut Skirmish) {
    for a in 0..2 {
        w.bench_set_resources(a, 50_000 * SCALE, 500_000 * SCALE);
    }
}

fn steps(w: &mut Skirmish, n: u32, refill: bool) {
    for _ in 0..n {
        if refill {
            top_up(w);
        }
        w.step();
    }
}

fn job_permille(w: &Skirmish, builder: UnitId) -> Option<i64> {
    w.unit(builder).and_then(|u| u.build.as_ref()).map(BuildJob::progress_permille)
}

/// Runs until each builder's job is between 40 % and 70 %, pausing each builder there (FA:
/// a paused builder holds the unit at its fraction). Returns the fractions (per mille).
fn to_half_all(w: &mut Skirmish, builders: &[UnitId]) -> Vec<i64> {
    let mut got: Vec<Option<i64>> = vec![None; builders.len()];
    for _ in 0..20_000 {
        top_up(w);
        w.step();
        for (i, &b) in builders.iter().enumerate() {
            if got[i].is_none()
                && let Some(p) = job_permille(w, b)
                && (400..700).contains(&p)
            {
                w.bench_unit_mut(b).unwrap().build_paused = true;
                got[i] = Some(p);
            }
        }
        if got.iter().all(Option::is_some) {
            return got.into_iter().flatten().collect();
        }
    }
    let late: Vec<_> = builders.iter().zip(&got).filter(|(_, g)| g.is_none()).map(|(b, _)| *b).collect();
    panic!("builders {late:?} never reached half way");
}

fn to_half(w: &mut Skirmish, builder: UnitId) -> i64 {
    to_half_all(w, &[builder])[0]
}

/// Un-pauses `builder` and runs until its job is done.
fn finish(w: &mut Skirmish, builder: UnitId) {
    w.bench_unit_mut(builder).unwrap().build_paused = false;
    for _ in 0..40_000 {
        top_up(w);
        w.step();
        if w.unit(builder).is_none_or(|u| u.build.is_none()) {
            return;
        }
    }
    panic!("builder {builder} never finished");
}

fn build(w: &mut Skirmish, builder: UnitId, unit_type: &str, p: (i64, i64)) {
    let ok = w
        .apply_command_direct(0, Command::Build { builder, unit_type: unit_type.into(), x: p.0, y: p.1, queue: false });
    assert!(ok, "{unit_type} accepted");
}

fn of_type<'a>(w: &'a Skirmish, t: &'a str) -> impl Iterator<Item = &'a Unit> + 'a {
    w.units().filter(move |u| u.alive && u.type_id == t)
}

/// Existence: a structure, a factory-built unit, a field experimental and an upgrade, each
/// half built, are sites (jobs) and not units; the upgrade's old unit stands and keeps its
/// type. So a half-built transport cannot be loaded, a half-built factory cannot queue and a
/// half-built silo has no missiles (there is no unit to order).
#[test]
fn phase213_a_half_built_unit_is_a_site_not_a_unit() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    // Structure (T1 engineer, T1 radar), field experimental (T3 engineer, Fatboy), factory
    // unit (air factory, T1 transport), upgrade (T1 shield ... UEF T2 radar from T1 radar).
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let t3 = w.spawn_unit(0, "UEL0309", at(-8, 60)).unwrap();
    let air = w.spawn_unit(0, "UEB0102", at(60, 0)).unwrap();
    let radar = w.spawn_unit(0, "UEB3101", at(60, 60)).unwrap();
    let silo_eng = w.spawn_unit(0, "UEL0208", at(-60, -60)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB3101", at(0, 0));
    build(&mut w, t3, "UEL0401", at(14, 60));
    build(&mut w, silo_eng, "UEB2108", at(-52, -60));
    assert!(w.apply_command_direct(0, Command::Produce { factory: air, unit_type: "UEA0107".into(), count: 1 }));
    assert!(w.apply_command_direct(0, Command::Upgrade { unit: radar, target_type: "UEB3201".into() }));
    to_half_all(&mut w, &[eng, t3, air, radar, silo_eng]);
    assert_eq!(of_type(&w, "UEB3101").count(), 1, "only the old radar is a T1 radar unit");
    for t in ["UEL0401", "UEA0107", "UEB3201", "UEB2108"] {
        assert_eq!(of_type(&w, t).count(), 0, "a half-built {t} is no unit");
    }
    assert!(w.unit(radar).is_some_and(|u| u.alive && u.type_id == "UEB3101"), "the old unit keeps working");
    for b in [eng, t3, air, radar, silo_eng] {
        finish(&mut w, b);
    }
    for t in ["UEB3101", "UEL0401", "UEA0107", "UEB3201", "UEB2108"] {
        assert_eq!(of_type(&w, t).count(), 1, "{t} exists once finished");
    }
}

/// Shield: no bubble and no sim shield on a half-built T2 shield generator (FA
/// `OnStopBeingBuilt` creates it); there is one once it completes.
#[test]
fn phase213_shield_only_after_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0208", at(-8, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB4202", at(0, 0));
    to_half(&mut w, eng);
    steps(&mut w, 30, true);
    assert!(w.units().all(|u| u.shield_max_hp == 0), "no shield anywhere while half built");
    finish(&mut w, eng);
    steps(&mut w, 30, true);
    assert!(of_type(&w, "UEB4202").any(|u| u.shield_max_hp > 0 && u.shield_on), "shield on completion");
}

/// Intel: a half-built T1 radar shows nothing on radar (FA `SetupIntel` in
/// `OnStopBeingBuilt`); finished, it shows the enemy as a blip.
#[test]
fn phase213_radar_only_after_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let enemy = w.spawn_unit(1, "URL0105", at(70, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB3101", at(0, 0));
    to_half(&mut w, eng);
    steps(&mut w, 20, true);
    let seen = |w: &Skirmish| w.intel_visibility(0, w.unit(enemy).unwrap());
    assert_eq!(seen(&w), IntelVisibility::Hidden, "no radar while half built");
    finish(&mut w, eng);
    steps(&mut w, 20, true);
    assert_eq!(seen(&w), IntelVisibility::RadarBlip, "radar on completion");
}

/// Vision: FA gives the unit its `Intel.VisionRadius` in `OnCreate` (`Unit.lua`
/// `SetIntelRadius('Vision', bpVision)`), i.e. from the start of construction. farust's site
/// has no vision: only its builder sees. A T2 engineer (vision 20) building a T2 point defence
/// (vision 28) does not see an enemy 26 m past the site; FA's half-built point defence does.
#[test]
#[ignore = "Phase 213 sim delta, needs a rules bump: a half-built unit has no vision of its own (FA: OnCreate gives it)"]
fn phase213_sim_delta_half_built_unit_has_its_vision() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0208", at(-10, 0)).unwrap();
    let enemy = w.spawn_unit(1, "URL0105", at(26, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB2301", at(0, 0));
    to_half(&mut w, eng);
    let e = w.unit(eng).unwrap();
    let d = ((e.pos.x - 26 * SCALE - C.0).abs()) / SCALE;
    assert!(d > e.vision_radius / SCALE + 2, "the builder alone cannot see the enemy ({d} m)");
    assert_eq!(w.intel_visibility(0, w.unit(enemy).unwrap()), IntelVisibility::Visible);
}

/// Weapons: a half-built point defence never fires (FA: weapons and silos start with the
/// finished unit); once finished it hits the enemy engineer in range.
#[test]
fn phase213_weapons_only_after_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let enemy = w.spawn_unit(1, "URL0105", at(14, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB2101", at(0, 0));
    to_half(&mut w, eng);
    let hp0 = w.unit(enemy).unwrap().hp;
    steps(&mut w, 100, true);
    assert_eq!(w.unit(enemy).map(|u| u.hp), Some(hp0), "a half-built point defence never fires");
    assert_eq!(w.projectiles().filter(|p| p.army == 0).count(), 0);
    finish(&mut w, eng);
    steps(&mut w, 100, true);
    assert!(w.unit(enemy).is_none_or(|u| u.hp < hp0), "the finished point defence fires");
}

/// Production: a half-built generator and a half-built extractor produce nothing (net income
/// stays 0 with the builders paused); finished, they do.
#[test]
fn phase213_production_only_after_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let mp = w.mass_points[0];
    let e1 = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let e2 = w.spawn_unit(0, "UEL0105", (mp.0 - 6 * SCALE, mp.1)).unwrap();
    w.rebuild_spatial();
    build(&mut w, e1, "UEB1101", at(0, 0));
    build(&mut w, e2, "UEB1103", mp);
    to_half_all(&mut w, &[e1, e2]);
    steps(&mut w, 20, true);
    let a = &w.armies()[0];
    assert_eq!((a.income_mass, a.income_energy), (0, 0), "nothing produced while half built");
    finish(&mut w, e1);
    finish(&mut w, e2);
    steps(&mut w, 20, true);
    let a = &w.armies()[0];
    assert!(a.income_mass > 0 && a.income_energy > 0, "{} / {}", a.income_mass, a.income_energy);
}

/// Upkeep: a half-built radar draws no maintenance (no request on the economy with its
/// builder paused); finished, it does.
#[test]
fn phase213_upkeep_only_after_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB3101", at(0, 0));
    to_half(&mut w, eng);
    steps(&mut w, 20, true);
    let a = &w.armies()[0];
    assert_eq!((a.req_mass, a.req_energy, a.income_energy), (0, 0, 0), "no upkeep while half built");
    finish(&mut w, eng);
    steps(&mut w, 20, true);
    let a = &w.armies()[0];
    assert!(a.req_energy > 0 && a.income_energy < 0, "radar upkeep once finished");
}

/// Storage: a half-built energy storage adds no capacity; finished, it does.
#[test]
fn phase213_storage_only_after_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB1105", at(0, 0));
    to_half(&mut w, eng);
    steps(&mut w, 5, true);
    let cap0 = w.armies()[0].energy_cap;
    assert_eq!(cap0, 6 * w.catalog().get("UEB1105").unwrap().storage_energy, "only the bank stores");
    finish(&mut w, eng);
    steps(&mut w, 5, true);
    assert!(w.armies()[0].energy_cap > cap0, "storage capacity once finished");
}

/// Adjacency: a half-built generator next to a finished land factory gives it nothing (FA
/// `StructureUnit.OnAdjacentTo` returns while either side `IsBeingBuilt`); finished, it does.
#[test]
fn phase213_adjacency_only_after_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let fac = w.spawn_unit(0, "UEB0101", at(0, 0)).unwrap();
    let eng = w.spawn_unit(0, "UEL0105", at(0, -16)).unwrap();
    w.rebuild_spatial();
    let half_x = w.unit(fac).unwrap().half_extents.0 / SCALE;
    let site = (C.0 + (half_x + 1) * SCALE, C.1);
    build(&mut w, eng, "UEB1101", site);
    to_half(&mut w, eng);
    steps(&mut w, 10, true);
    let neutral = AdjState::default();
    assert_eq!(w.unit(fac).unwrap().adj, neutral, "no adjacency bonus from a half-built generator");
    finish(&mut w, eng);
    steps(&mut w, 10, true);
    assert_ne!(w.unit(fac).unwrap().adj, neutral, "the finished generator gives its bonus");
}

/// Blocking: a started site blocks another structure on its footprint (FA: the frame is
/// placed at the start; Phase 190 pins that it blocks paths and pushes units off).
#[test]
fn phase213_started_site_blocks_building() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let eng2 = w.spawn_unit(0, "UEL0105", at(8, 8)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB3101", at(0, 0));
    to_half(&mut w, eng);
    assert!(!w.site_is_free("UEB1101", at(0, 0).0, at(0, 0).1), "the site is taken");
    build(&mut w, eng2, "UEB1101", at(0, 0));
    steps(&mut w, 200, true);
    assert_eq!(of_type(&w, "UEB1101").count(), 0);
    assert!(w.unit(eng2).is_some_and(|u| u.build.is_none()), "the second build is dropped");
}

/// Pause: a paused builder holds the unit at its fraction (FA: `OnPaused` stops the build).
#[test]
fn phase213_paused_builder_holds_the_fraction() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let fac = w.spawn_unit(0, "UEB0101", at(40, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB1101", at(0, 0));
    assert!(w.apply_command_direct(0, Command::Produce { factory: fac, unit_type: "UEL0201".into(), count: 1 }));
    let pq = to_half_all(&mut w, &[eng, fac]);
    let (p, q) = (pq[0], pq[1]);
    steps(&mut w, 200, true);
    assert_eq!(job_permille(&w, eng), Some(p));
    assert_eq!(job_permille(&w, fac), Some(q));
}

/// Unit cap: a started construction counts against the cap (FA: the unit exists from
/// `OnCreate`), so a capped army cannot start a second one.
#[test]
fn phase213_started_site_counts_for_the_unit_cap() {
    let Some(w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let base = w.army_unit_count(0);
    let opts = GameOptions { unit_cap: base + 3, ..w.options() };
    let mut w = w.with_options(opts);
    let e1 = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let e2 = w.spawn_unit(0, "UEL0105", at(-8, 20)).unwrap();
    w.rebuild_spatial();
    build(&mut w, e1, "UEB1101", at(0, 0));
    to_half(&mut w, e1);
    assert_eq!(w.army_unit_count(0), base + 3, "two engineers and one site");
    let cmd = Command::Build { builder: e2, unit_type: "UEB1101".into(), x: at(0, 20).0, y: at(0, 20).1, queue: false };
    let accepted = w.apply_command_direct(0, cmd);
    steps(&mut w, 100, true);
    assert!(!accepted || w.unit(e2).is_some_and(|u| u.build.is_none()), "capped: the second site never starts");
}

/// Score: a unit counts as built only when it completes (FA `Units_History` is an engine
/// stat; farust counts at completion).
#[test]
fn phase213_score_counts_at_completion() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB1101", at(0, 0));
    to_half(&mut w, eng);
    let built0 = w.armies()[0].units_built;
    steps(&mut w, 20, true);
    assert_eq!(w.armies()[0].units_built, built0);
    finish(&mut w, eng);
    assert_eq!(w.armies()[0].units_built, built0 + 1);
}

/// Targeting and health: FA's half-built unit is a unit an enemy can shoot, with health that
/// grows with the fraction (`Unit.lua` `UnitBuiltPercentageCallbackThread` reads
/// `GetHealthPercent()` as build progress). farust's site cannot be targeted or damaged.
#[test]
#[ignore = "Phase 213 sim delta, needs a rules bump: a half-built unit cannot be targeted or damaged (FA: health grows with the fraction)"]
fn phase213_sim_delta_half_built_unit_can_be_shot() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB1101", at(0, 0));
    let p = to_half(&mut w, eng);
    let site = of_type(&w, "UEB1101").next().map(|u| (u.id, u.hp, u.max_hp));
    let Some((sid, hp, max_hp)) = site else { panic!("the half-built generator is no unit") };
    assert!((hp * 1000 / max_hp - p).abs() <= 50, "health {hp}/{max_hp} follows the fraction {p}");
    let pd = w.spawn_unit(1, "URB2101", at(14, 0)).unwrap();
    w.rebuild_spatial();
    let _ = pd;
    steps(&mut w, 100, true);
    assert!(w.unit(sid).is_none_or(|u| u.hp < hp), "the enemy point defence shoots the site");
}

/// Builder leaves: FA's half-built structure stands at its fraction when its engineer is
/// stopped or killed (it is a unit), and another engineer resumes it by repairing it
/// (`Unit.OnStartBuild`, `order == 'Repair'`, `InheritWork`). farust drops the job with the
/// builder (`cancel_build`): the site and what was paid into it are gone.
#[test]
#[ignore = "Phase 213 sim delta, needs a rules bump: a site vanishes with its builder's order (FA: it stands and can be resumed)"]
fn phase213_sim_delta_site_outlives_its_builder() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let other = w.spawn_unit(0, "UEL0105", at(-8, 12)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB1101", at(0, 0));
    to_half(&mut w, eng);
    w.script_kill_unit(eng, None, None);
    steps(&mut w, 20, true);
    let site = of_type(&w, "UEB1101").next().map(|u| u.id);
    let Some(sid) = site else { panic!("the half-built generator vanished with its engineer") };
    assert!(w.apply_command_direct(0, Command::Repair { units: vec![other], target: sid, queue: false }));
    steps(&mut w, 3000, true);
    assert!(w.unit(sid).is_some_and(|u| u.hp == u.max_hp), "another engineer finishes it");
}

/// Wreck: a unit killed while being built leaves a wreck worth its fraction of
/// `BuildCostMass × Wreckage.MassMult` (`Unit.lua` `CreateWreckageProp`), no death weapon
/// (`DoDeathWeapon`). A factory killed mid-build kills the unit it builds (`OnKilled`,
/// `FACTORY`). farust leaves only the factory's wreck.
#[test]
#[ignore = "Phase 213 sim delta, needs a rules bump: a unit killed half built leaves no wreck (FA: wreck with its fraction of the mass)"]
fn phase213_sim_delta_half_built_unit_leaves_a_fraction_wreck() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let fac = w.spawn_unit(0, "UEB0101", at(0, 0)).unwrap();
    w.rebuild_spatial();
    assert!(w.apply_command_direct(0, Command::Produce { factory: fac, unit_type: "UEL0201".into(), count: 1 }));
    let p = to_half(&mut w, fac);
    let wrecks0 = w.wrecks().count();
    w.script_kill_unit(fac, Some(1), None);
    steps(&mut w, 5, false);
    let tank_cost = w.catalog().get("UEL0201").unwrap().cost_mass;
    let tank_wreck = w.wrecks().find(|wr| wr.type_id == "UEL0201").map(|wr| wr.mass_left);
    assert_eq!(w.wrecks().count(), wrecks0 + 2, "the factory's wreck and the tank's");
    let m = tank_wreck.expect("a wreck of the half-built tank");
    let want = tank_cost * 9 / 10 * p / 1000;
    assert!((m - want).abs() <= want / 10 + 1, "wreck mass {m}, want ~{want}");
}

/// Reclaim (FA engine rule, not readable in the Lua: FA lets engineers reclaim a half-built
/// structure). farust: a reclaim order on a site finds nothing to reclaim there and leaves
/// the job as it is. Pins today's behaviour; listed as not judged.
#[test]
fn phase213_reclaim_on_a_site_takes_nothing() {
    let Some(mut w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let other = w.spawn_unit(0, "UEL0105", at(8, 0)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB1101", at(0, 0));
    let p = to_half(&mut w, eng);
    let mass0 = w.armies()[0].mass;
    w.apply_command_direct(0, Command::Reclaim { units: vec![other], x: at(0, 0).0, y: at(0, 0).1, queue: false });
    for _ in 0..100 {
        w.step();
    }
    assert_eq!(job_permille(&w, eng), Some(p), "the site is untouched");
    assert!(w.armies()[0].mass <= mass0, "no mass came from the site");
}

/// Victory (FA `victory.lua` counts `brain:GetCurrentUnits(category)`, an engine count; not
/// readable whether it includes units being built). farust: a site does not keep an army
/// alive once its builder is gone (annihilation). Pins today's behaviour; listed as not
/// judged.
#[test]
fn phase213_annihilation_does_not_count_a_site() {
    let Some(w) = world() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let opts = GameOptions { victory: VictoryCondition::Annihilation, ..w.options() };
    let mut w = w.with_options(opts);
    let eng = w.spawn_unit(0, "UEL0105", at(-8, 0)).unwrap();
    let _enemy = w.spawn_unit(1, "URL0105", at(100, 100)).unwrap();
    w.rebuild_spatial();
    build(&mut w, eng, "UEB1101", at(0, 0));
    to_half(&mut w, eng);
    let own: Vec<UnitId> = w.units().filter(|u| u.army == 0).map(|u| u.id).collect();
    for id in own {
        w.script_kill_unit(id, Some(1), None);
    }
    steps(&mut w, 50, true);
    assert!(w.armies()[0].defeated, "nothing of army 0 is left");
}
