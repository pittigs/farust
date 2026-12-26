//! Phase 217 tests: FA's death numbers, the plans, the runner's budget and (with the install)
//! the parity gate.

use super::*;

fn spec(size: [f32; 3], class: DeathClass, anims: Vec<AnimChoice>) -> DeathSpec {
    DeathSpec {
        bp: DeathBp { size, class, wreck: true, wreck_layers: layer::LAND | layer::SEABED, script: Script::None },
        anims,
    }
}

fn ctx(id: u32, layer: u8, clip_secs: Vec<f32>) -> DeathCtx {
    DeathCtx {
        unit_id: id,
        pos: [10.0, 0.0, 10.0],
        yaw: 0.0,
        layer,
        radius: 1.0,
        clip_secs,
        bones: Vec::new(),
        scale: 1.0,
    }
}

fn anim(weight: f32, lo: f32, hi: f32) -> AnimChoice {
    AnimChoice { weight, rate_min: lo, rate_max: hi }
}

fn count(p: &DeathPlan, tag: &str) -> usize {
    p.events.iter().filter(|(_, e)| e.tag() == tag).count()
}

#[test]
fn draws_are_deterministic_per_unit_and_differ_between_units() {
    let a: Vec<f32> = (0..8).map(|_| 0.0).scan(Draw::new(7), |d, _| Some(d.unit())).collect();
    let b: Vec<f32> = (0..8).map(|_| 0.0).scan(Draw::new(7), |d, _| Some(d.unit())).collect();
    let c: Vec<f32> = (0..8).map(|_| 0.0).scan(Draw::new(8), |d, _| Some(d.unit())).collect();
    assert_eq!(a, b);
    assert_ne!(a, c);
    let mut d = Draw::new(3);
    for _ in 0..1000 {
        let u = d.unit();
        assert!((0.0..1.0).contains(&u));
        let i = d.int(2, 5);
        assert!((2..=5).contains(&i));
    }
}

#[test]
fn choose_anim_follows_fa_weights() {
    // UAL0106-like: weights 100 and 300 → FA picks the first with num < 101 of 0..=400.
    let anims = [anim(100.0, 1.0, 1.0), anim(300.0, 1.0, 1.0)];
    let mut hits = [0usize; 2];
    for id in 0..20_000u32 {
        hits[choose_anim(&anims, &mut Draw::new(id)).unwrap()] += 1;
    }
    let p0 = hits[0] as f32 / 20_000.0;
    assert!((p0 - 101.0 / 401.0).abs() < 0.02, "first clip share {p0}");
    // Weight 0 everywhere (no `Weight` keys): num = 0 < 1 → always the first entry.
    let flat = [anim(0.0, 1.0, 1.0), anim(0.0, 1.0, 1.0)];
    assert!((0..100).all(|id| choose_anim(&flat, &mut Draw::new(id)) == Some(0)));
    assert_eq!(choose_anim(&[], &mut Draw::new(1)), None);
}

#[test]
fn anim_rate_stays_in_fa_range_with_tenth_steps() {
    // Atlantis 0.1–0.2, Tempest 0.5–1.5: Random(1, 2) / 10 and Random(5, 15) / 10.
    let mut seen = std::collections::BTreeSet::new();
    for id in 0..500 {
        let r = anim_rate(&anim(1.0, 0.5, 1.5), &mut Draw::new(id));
        assert!((0.5..=1.5).contains(&r), "{r}");
        assert!(((r * 10.0).round() - r * 10.0).abs() < 1e-4, "{r}");
        seen.insert((r * 10.0).round() as i32);
    }
    assert_eq!(seen.len(), 11);
    assert_eq!(anim_rate(&anim(1.0, 1.0, 1.0), &mut Draw::new(1)), 1.0);
}

#[test]
fn bounding_radii_keep_fas_precedence_bug() {
    // `(SizeX or 0 + SizeZ or 0) * 0.5` runs as `SizeX * 0.5`.
    assert_eq!(xz_radius([1.0, 0.5, 3.0]), 0.5);
    assert!((xyz_radius([3.0, 1.0, 1.0]) - 0.999).abs() < 1e-5);
    assert_eq!(SizeClass::of(0.49), SizeClass::Small);
    assert_eq!(SizeClass::of(0.5), SizeClass::Medium);
    assert_eq!(SizeClass::of(4.0), SizeClass::Medium);
    assert_eq!(SizeClass::of(4.01), SizeClass::Large);
}

#[test]
fn debris_count_is_fas_get_random_int() {
    for id in 0..200 {
        let n = debris_count(1.0, &mut Draw::new(id));
        assert!((6..=10).contains(&n), "{n}");
    }
}

#[test]
fn mobile_death_explodes_once_within_half_a_second_and_leaves_its_wreck() {
    let s = spec([0.7, 0.4, 1.0], DeathClass::Mobile, vec![]);
    for id in 0..50 {
        let p = plan(&s, &ctx(id, layer::LAND, vec![]));
        assert_eq!(count(&p, "explosion"), 1);
        assert!((0.0..=0.5).contains(&p.wreck_at));
        assert_eq!(p.hold, p.wreck_at);
        assert!(p.fa_wreck);
        assert_eq!(count(&p, "wreck-smoke"), 1);
        assert!(p.clip.is_none() && !p.sinks && !p.falls);
    }
}

#[test]
fn clip_death_explodes_again_at_the_clip_end() {
    let s = spec([0.9, 1.0, 0.9], DeathClass::Mobile, vec![anim(0.0, 1.0, 1.0)]);
    let p = plan(&s, &ctx(5, layer::LAND, vec![1.0]));
    assert_eq!(p.clip, Some((0, 1.0)));
    assert_eq!(count(&p, "explosion"), 2);
    assert!((p.wreck_at - 1.0).abs() < 1e-5);
    let last = p.events.iter().rfind(|(_, e)| e.tag() == "explosion").unwrap();
    assert!((last.0 - 1.0).abs() < 1e-5);
}

#[test]
fn large_structure_runs_timed_explosions_first() {
    // UEB0101: SizeX 4.2 → XZ 2.1 ≥ 1: floor(1.4 × GetRandomInt(2, 5)) + 1 hits, 0.2–0.7 s
    // apart, then 0.5 s, then the scalable explosion.
    let s = spec([4.2, 1.5, 4.2], DeathClass::Structure, vec![]);
    for id in 0..40 {
        let p = plan(&s, &ctx(id, layer::LAND, vec![]));
        let hits: Vec<f32> = p.events.iter().filter(|(_, e)| e.tag() == "hit-offset").map(|e| e.0).collect();
        assert!((3..=8).contains(&hits.len()), "{}", hits.len());
        for w in hits.windows(2) {
            assert!((0.2..=0.7 + 1e-4).contains(&(w[1] - w[0])));
        }
        let boom = p.events.iter().find(|(_, e)| e.tag() == "explosion").unwrap().0;
        assert!(boom >= hits.last().unwrap() + 0.7 - 1e-4 && boom <= hits.last().unwrap() + 1.2 + 1e-4);
        assert_eq!(count(&p, "shake"), 1);
        // The decal tracker's scorch lands with the scalable explosion.
        let mark = scorch_mark(id, s.bp.size, true);
        assert!((mark.delay - boom).abs() < 1e-5);
        assert!((mark.width - 2.1 * 3.0).abs() < 1e-5);
        assert!(mark.texture < 10 && (300.0..=600.0).contains(&mark.life));
    }
    // A small structure (XZ < 1): only the scalable explosion.
    let small = spec([0.6, 0.6, 0.6], DeathClass::Structure, vec![]);
    let p = plan(&small, &ctx(3, layer::LAND, vec![]));
    assert_eq!(count(&p, "hit-offset"), 0);
    assert_eq!(scorch_mark(3, small.bp.size, true).width, 0.3 * 4.0);
}

#[test]
fn ships_sink_for_the_clip_plus_five_seconds_without_an_fa_wreck() {
    let mut s = spec([1.5, 1.0, 6.0], DeathClass::Sea, vec![anim(0.0, 1.0, 1.0)]);
    s.bp.wreck = false;
    let p = plan(&s, &ctx(9, layer::WATER, vec![12.0]));
    assert!(p.sinks && !p.fa_wreck);
    assert_eq!(count(&p, "explosion"), 1, "SeaUnit: no end-of-clip explosion");
    assert!((p.wreck_at - 12.0).abs() < 1e-4);
    assert!((p.hold - 17.0).abs() < 1e-4);
    assert!(count(&p, "emit") > 6, "ExplosionThread / SinkingThread emitters");
    // Beached (land layer): no sinking threads.
    let q = plan(&s, &ctx(9, layer::LAND, vec![12.0]));
    assert!(!q.sinks);
}

#[test]
fn airborne_aircraft_fall_and_explode_on_impact() {
    let s = spec([1.2, 0.4, 1.2], DeathClass::Air, vec![]);
    let p = plan(&s, &ctx(2, layer::AIR, vec![]));
    assert!(p.falls);
    assert_eq!(count(&p, "hit"), 1);
    assert_eq!(count(&p, "explosion"), 0);
    let land = impact_plan(&s, &ctx(2, layer::LAND, vec![]));
    assert_eq!(count(&land, "explosion"), 1);
    let sea = impact_plan(&s, &ctx(2, layer::WATER, vec![]));
    assert_eq!(count(&sea, "water-impact"), 1);
    assert_eq!(count(&sea, "explosion"), 0);
}

#[test]
fn monkeylord_runs_its_scripted_thread_and_wrecks_at_4_7_s() {
    let mut s = spec([2.0, 1.5, 2.5], DeathClass::Mobile, vec![anim(0.0, 1.0, 1.0)]);
    s.bp.script = Script::Monkeylord;
    let p = plan(&s, &ctx(11, layer::LAND, vec![3.0]));
    assert_eq!(count(&p, "explosion"), 0, "the spider thread has no scalable explosion");
    assert!((p.wreck_at - 4.7).abs() < 1e-4);
    assert!(count(&p, "hit") >= 5);
    assert_eq!(count(&p, "shake"), 1);
    assert!(p.events.iter().any(|(t, e)| (t - 2.3).abs() < 1e-4 && e.tag() == "emit"), "dust ring at 2.3 s");
}

#[test]
fn commanders_hold_two_seconds_and_leave_no_fa_wreck() {
    let s = spec([1.0, 1.0, 1.0], DeathClass::Commander, vec![]);
    let p = plan(&s, &ctx(1, layer::LAND, vec![]));
    assert!(!p.fa_wreck);
    assert!((p.hold - p.wreck_at - 2.0).abs() < 1e-5);
}

#[test]
fn script_base_and_class_read_fa_scripts() {
    use parity::{class_of_base, script_base};
    let s = "local TLandUnit = import('/lua/terranunits.lua').TLandUnit\nUEL0201 = Class(TLandUnit) {\n}\n";
    assert_eq!(script_base("uel0201", s).as_deref(), Some("TLandUnit"));
    let s = "XSB1101 = Class(import('/lua/seraphimunits.lua').SEnergyCreationUnit) {\n";
    assert_eq!(script_base("XSB1101", s).as_deref(), Some("SEnergyCreationUnit"));
    assert_eq!(class_of_base("TAirUnit", false), DeathClass::Air);
    assert_eq!(class_of_base("TSeaUnit", false), DeathClass::Sea);
    assert_eq!(class_of_base("CSubUnit", false), DeathClass::Sub);
    assert_eq!(class_of_base("TLandFactoryUnit", false), DeathClass::Structure);
    assert_eq!(class_of_base("TMobileFactoryUnit", false), DeathClass::Mobile);
    assert_eq!(class_of_base("SeaUnit", false), DeathClass::Sea);
    assert_eq!(class_of_base("TWalkingLandUnit", true), DeathClass::Commander);
}

#[test]
fn nothing_runs_while_nobody_dies() {
    // The renderer only touches deaths when its list is non-empty; a finished run drops out.
    let s = spec([0.7, 0.4, 1.0], DeathClass::Mobile, vec![]);
    let c = ctx(4, layer::LAND, vec![]);
    let mut r = DeathRun::new(&plan(&s, &c), &s, &c);
    let lib = crate::effects::EffectLibrary::default();
    let mut vfx = crate::vfx::VfxSystem::with_backend(false, crate::vfx::PoolBudgets::GPU);
    let ground = |_: f32, _: f32| 0.0;
    for _ in 0..200 {
        r.advance(0.1, &ground, &mut vfx, &lib);
    }
    assert!(!r.alive());
}

fn fa_dir() -> Option<std::path::PathBuf> {
    let d = crate::scd::default_game_dir();
    crate::scd::gamedata_dir(&d).join("units.scd").exists().then_some(d)
}

/// Phase 217 gate: every FA unit's death against FA's own data (the `death-fx parity --check`
/// table), and every FA death emitter loads with a texture.
#[test]
fn death_parity_on_fa_data() {
    let Some(dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let rows = parity::parity(&dir, &["uef", "aeon", "cybran", "seraphim"], None).unwrap();
    assert!(rows.len() > 300, "{} rows", rows.len());
    let red: Vec<String> =
        rows.iter().filter_map(|r| r.verdict.as_ref().map(|v| format!("{}: {v}", r.fa.unit))).collect();
    assert!(red.is_empty(), "{}", red.join("\n"));
    // The class column was measured, not assumed: every class occurs.
    for c in [
        DeathClass::Mobile,
        DeathClass::Structure,
        DeathClass::Air,
        DeathClass::Sea,
        DeathClass::Sub,
        DeathClass::Commander,
    ] {
        assert!(rows.iter().any(|r| r.fa.class == c), "{c:?}");
    }
}

/// 100 deaths at once stay inside the GPU particle budget (no evictions).
#[test]
fn hundred_deaths_stay_in_the_particle_budget_on_fa_data() {
    let Some(dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = crate::skirmish::Catalog::load(&dir).unwrap();
    let living = crate::render_prep::LivingBattlefield::load(Some(&dir), &cat);
    let lib = living.effect_library();
    for n in FA_EMITTERS {
        let em = lib.nuke_emitter(n).unwrap_or_else(|| panic!("{n} not loaded"));
        assert!(em.has_texture, "{n} without texture");
    }
    let mix: Vec<String> = ["UEL0201", "URL0303", "UAL0201", "XSL0303", "UEB1101", "URL0107", "UAL0303", "XSL0201"]
        .map(String::from)
        .to_vec();
    let (peak, evicted, ran) = parity::peak_particles(&living, &mix, 100, 30.0, crate::vfx::PoolBudgets::GPU);
    assert_eq!(ran, 100);
    assert_eq!(evicted, 0, "peak {peak}");
    assert!(peak < crate::vfx::PoolBudgets::GPU.0[0] as usize, "peak {peak}");
}

/// A mesh-less unit reuses its blueprint LOD0 `MeshName` source's mesh for the render
/// asset (UEA0003 ships no mesh; its `MeshName` names UEA0001's), so it gets death FX
/// like its source; units with own art keep it (XRL0403's `MeshName` names xrl0404's
/// mesh, but its own LOD0 wins).
#[test]
fn meshless_unit_reuses_meshname_source_for_its_death_asset() {
    let Some(dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = crate::skirmish::Catalog::load(&dir).unwrap();
    let living = crate::render_prep::LivingBattlefield::load(Some(&dir), &cat);
    let spec = living.death_spec("UEA0003").expect("UEA0003 death asset");
    assert_eq!(spec.bp.class, crate::death_fx::DeathClass::Mobile);
    assert_eq!(spec.bp.size, [1.0, 0.5, 1.0]);
    let audit: std::collections::BTreeMap<String, crate::render_prep::UnitLodAudit> =
        living.lod_audit().into_iter().map(|a| (a.id.clone(), a)).collect();
    // Same mesh as the source: identical LOD0 triangle count.
    assert_eq!(audit["UEA0003"].triangles[0], audit["UEA0001"].triangles[0], "shared mesh");
    // Own art wins over `MeshName`: the Megalith rigs its own LOD0, not xrl0404's.
    let units_scd = crate::scd::gamedata_dir(&dir).join("units.scd");
    let tris = |p: &str| {
        let b = crate::scd::read_scd_matching(&units_scd, |n| n.eq_ignore_ascii_case(p)).unwrap();
        crate::scm::ScmMesh::parse(&b[0].1).unwrap().indices.len() / 3
    };
    let (own, other) = (tris("units/xrl0403/xrl0403_lod0.scm"), tris("units/xrl0404/xrl0404_lod0.scm"));
    assert_ne!(own, other, "meshes must differ for this pin");
    assert_eq!(audit["XRL0403"].triangles[0], own, "Megalith keeps own rig");
}
