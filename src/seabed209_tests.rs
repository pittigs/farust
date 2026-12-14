//! Phase 209: seabed walkers (`RULEUMT_Amphibious`) are drawn on the terrain under the water,
//! floating amphibians (`RULEUMT_AmphibiousFloating`) on the surface. Render only: no FA
//! install needed (synthetic catalog, map and meshes).

use crate::camera::OrbitCamera;
use crate::flowfield::NavDomain;
use crate::play::{PlaySession, UnitMeshCache, sample_terrain_y, seabed_drop};
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, MotionKind, Role, Skirmish, UnitId, UnitType};

/// Terrain height of the synthetic map: 20 m (dry) for `x < 64`, sloping down to 4 m at
/// `x = 128` and flat beyond, under water at 10 m.
fn shore_scmap() -> crate::scmap::ScMap {
    let mut sm = crate::pick_tests::flat_scmap();
    // 16 x 16 cells over 256 m: one heightmap sample per 16 m.
    let stride = sm.heightmap_width as usize + 1;
    for z in 0..stride {
        for x in 0..stride {
            let wx = x as f32 * 16.0;
            let h = if wx <= 64.0 {
                20.0
            } else if wx >= 128.0 {
                4.0
            } else {
                20.0 - 16.0 * (wx - 64.0) / 64.0
            };
            sm.heightmap[z * stride + x] = (h / sm.height_scale).round() as u16;
        }
    }
    sm
}

/// `RT` as a seabed walker (`seabed`) or a floating amphibian.
fn amphibious(seabed: bool) -> UnitType {
    let mut t = crate::skirmish::tests::test_catalog().types["RT"].clone();
    t.id = if seabed { "RSEABED".into() } else { "RFLOAT".into() };
    t.domain = NavDomain::Amphibious;
    t.motion.motion_kind = MotionKind::Amphibious;
    t.motion.seabed = seabed;
    t
}

fn world() -> Skirmish {
    let mut cat = crate::skirmish::tests::test_catalog();
    for t in [amphibious(true), amphibious(false)] {
        cat.types.insert(t.id.clone(), t);
    }
    Skirmish::new(
        cat,
        crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        vec![],
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (240 * SCALE, 240 * SCALE), team: 1 },
        ],
        209,
    )
    .unwrap()
}

/// Drawn origin height of `id` after two real render frames (the game's frame builder).
fn drawn_y(sess: &PlaySession, sm: &crate::scmap::ScMap, meshes: &UnitMeshCache, id: UnitId) -> f32 {
    let u = sess.world.unit(id).unwrap();
    let v = sess.interp.borrow().unit_visual(u);
    let mut cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 16.0 / 9.0);
    cam.target = [v.xz[0], 10.0, v.xz[1]];
    cam.distance = 50.0;
    for _ in 0..2 {
        let _ = crate::play::build_skirmish_render_frame(sess, sm, meshes, &cam);
    }
    let (lift, pos, _) = meshes.living.unit_render_pose_override(u, v, meshes.living.frame_time());
    assert!(pos.is_none(), "unit {id} is carried");
    sample_terrain_y(sm, v.xz[0], v.xz[1]) + lift
}

#[test]
fn seabed_drop_follows_the_shore_and_is_zero_on_land() {
    let sm = shore_scmap();
    // Dry land and the waterline: no drop.
    assert_eq!(seabed_drop(&sm, 40.0, 100.0), 0.0);
    // Terrain meets the 10 m water at x = 104 (20 - 16 * 40 / 64).
    assert!(seabed_drop(&sm, 103.0, 100.0).abs() < 1e-4);
    // Down the slope the drop grows smoothly (no step) to the 6 m depth.
    let mut prev = 0.0f32;
    for i in 0..=48 {
        let x = 104.0 + i as f32 * 0.5;
        let d = seabed_drop(&sm, x, 100.0);
        assert!(d <= prev + 1e-4 && prev - d < 0.2, "x {x}: drop {d} after {prev}");
        prev = d;
    }
    assert!((seabed_drop(&sm, 200.0, 100.0) + 6.0).abs() < 1e-3);
}

#[test]
fn seabed_walker_is_drawn_on_the_bed_and_a_floater_on_the_surface() {
    let sm = shore_scmap();
    let mut w = world();
    let walker = w.spawn_unit(0, "RSEABED", (180 * SCALE, 100 * SCALE)).unwrap();
    let floater = w.spawn_unit(0, "RFLOAT", (180 * SCALE, 140 * SCALE)).unwrap();
    let dry = w.spawn_unit(0, "RSEABED", (40 * SCALE, 100 * SCALE)).unwrap();
    let mut sess = PlaySession::new(w, 0, false, 1);
    sess.selected.clear();
    for _ in 0..4 {
        sess.interp.borrow_mut().capture_before_step(&sess.world);
        sess.world.step();
    }
    let meshes = UnitMeshCache::load(None, sess.world.catalog());
    let y = drawn_y(&sess, &sm, &meshes, walker);
    assert!((y - 4.0).abs() < 0.05, "seabed walker drawn at {y}, bed at 4");
    let y = drawn_y(&sess, &sm, &meshes, floater);
    assert!((y - 10.0).abs() < 0.05, "floating amphibian drawn at {y}, surface at 10");
    let y = drawn_y(&sess, &sm, &meshes, dry);
    assert!((y - 20.0).abs() < 0.05, "seabed walker on land drawn at {y}, ground at 20");
    // Picking aims at the drawn unit: the pick centre of the walker is under the water.
    let u = sess.world.unit(walker).unwrap();
    let c = crate::controls::unit_pick_center(&sess, &sm, u);
    assert!(c[1] < 10.0 - 0.5, "pick centre {c:?} not on the bed");
    let u = sess.world.unit(floater).unwrap();
    assert!(crate::controls::unit_pick_center(&sess, &sm, u)[1] > 10.0);
}

#[test]
fn seabed_walker_walks_down_the_shore_without_a_pop() {
    let sm = shore_scmap();
    let mut w = world();
    let walker = w.spawn_unit(0, "RSEABED", (90 * SCALE, 100 * SCALE)).unwrap();
    w.issue(0, crate::skirmish::Command::Move { units: vec![walker], x: 170 * SCALE, y: 100 * SCALE, queue: false });
    let mut sess = PlaySession::new(w, 0, false, 1);
    sess.selected.clear();
    let meshes = UnitMeshCache::load(None, sess.world.catalog());
    let (mut prev, mut max_step, mut min_y) = (None::<f32>, 0.0f32, f32::MAX);
    for _ in 0..240 {
        sess.interp.borrow_mut().capture_before_step(&sess.world);
        sess.world.step();
        let y = drawn_y(&sess, &sm, &meshes, walker);
        if let Some(p) = prev {
            max_step = max_step.max((y - p).abs());
        }
        prev = Some(y);
        min_y = min_y.min(y);
    }
    let u = sess.world.unit(walker).unwrap();
    assert!(u.pos.x > 130 * SCALE, "walker did not reach deep water: x {}", u.pos.x);
    assert!(min_y < 4.5, "walker never reached the bed: lowest {min_y}");
    // One sim tick moves the walker ~0.3 m along a 1:4 slope: never a jump to the surface.
    assert!(max_step < 0.5, "drawn height jumped {max_step} m in one tick");
}

#[test]
fn motion_type_sets_the_seabed_flag() {
    let src = |mt: &str| {
        format!(
            "UnitBlueprint {{ Categories = {{'MOBILE','LAND'}}, Defense = {{ MaxHealth = 100 }}, \
             Physics = {{ MotionType = '{mt}', MaxSpeed = 3 }} }}"
        )
    };
    let ty =
        |mt: &str| UnitType::from_blueprint("X", Role::Mobile, &crate::blueprint::parse_blueprint(&src(mt)).unwrap());
    let walker = ty("RULEUMT_Amphibious");
    let floater = ty("RULEUMT_AmphibiousFloating");
    // Both stay one sim class (the sim is unchanged); only the render flag differs.
    assert_eq!(walker.motion.motion_kind, MotionKind::Amphibious);
    assert_eq!(floater.motion.motion_kind, MotionKind::Amphibious);
    assert!(walker.motion.seabed);
    assert!(!floater.motion.seabed);
    for mt in ["RULEUMT_Land", "RULEUMT_Hover", "RULEUMT_Water", "RULEUMT_SurfacingSub"] {
        assert!(!ty(mt).motion.seabed, "{mt}");
    }
}

#[test]
fn seabed_bubbles_come_from_movement_effects_seabed() {
    let info = |fx: &str| {
        let src = format!(
            "UnitBlueprint {{ Display = {{ MovementEffects = {{ Land = {{ Effects = {{ {{ Bones = {{'Torso'}}, \
             Type = 'GroundKickup01' }} }} }}, {fx} }} }}, Physics = {{ MotionType = 'RULEUMT_Amphibious' }} }}"
        );
        crate::scene::parse_unit_display_info(&crate::blueprint::parse_blueprint(&src).unwrap())
    };
    // The ACUs' entry (bubbles at the hull bones).
    assert!(info("Seabed = { Effects = { { Bones = {'Torso'}, Type = 'UnderWater01' } } }").seabed_bubbles);
    // The Fatboy's `Shoreline01` is not the bubble trail; no `Seabed` entry (Monkeylord): none.
    assert!(!info("Seabed = { Effects = { { Bones = {'UEL0401'}, Type = 'Shoreline01' } } }").seabed_bubbles);
    assert!(!info("Water = { Effects = { { Bones = {'Torso'}, Type = 'UnderWater01' } } }").seabed_bubbles);
}

/// Phase 209 on the real data: FA's `RULEUMT_Amphibious` units walk on the seabed, the
/// `RULEUMT_AmphibiousFloating` and hover ones do not.
#[test]
fn phase209_fa_seabed_walkers_from_the_install() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        eprintln!("skipping phase209_fa_seabed_walkers_from_the_install: no FA install (set FA_PATH)");
        return;
    }
    let cat = crate::skirmish::Catalog::load_with_mods(&game_dir, &[]).unwrap();
    let seabed = |id: &str| cat.types.get(id).unwrap_or_else(|| panic!("{id} missing")).motion.seabed;
    for id in ["URL0402", "UEL0001", "UAL0001", "URL0001", "XSL0001", "URL0301", "URL0203", "XRL0403", "UEL0401"] {
        assert!(seabed(id), "{id} should walk on the seabed");
    }
    for id in ["URL0105", "UEL0105", "XEL0209", "UEL0203", "UAL0201", "XSL0203", "UES0203"] {
        assert!(!seabed(id), "{id} should not walk on the seabed");
    }
    let n = cat.types.values().filter(|t| t.motion.seabed).count();
    assert_eq!(n, 17, "FA seabed walkers");
}
