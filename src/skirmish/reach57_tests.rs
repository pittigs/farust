//! Rules 57 (issue #61): large units are found wherever they stand in the spatial grid. The
//! grid files a unit under its centre in 6 m cells, so every search for bodies has to look
//! as far as the largest body reaches. Each test moves the same scene over a whole cell in
//! steps of one metre and expects the same result every time.

use super::tests::{test_catalog, ty};
use super::*;

/// Radius of the large unit: an aircraft carrier (8.5 m).
const BIG: i64 = 8_500;

/// Offsets of the scene: every whole metre of one grid cell on both axes.
fn offsets() -> impl Iterator<Item = (i64, i64)> {
    (0..6).flat_map(|x| (0..6).map(move |y| (x * SCALE, y * SCALE)))
}

/// An open map with an unarmed large mobile unit `BIG` and an unarmed small one `SMALL`.
fn world() -> Skirmish {
    let mut cat = test_catalog();
    for (id, radius, speed) in [("BIG", BIG, 1), ("SMALL", SCALE / 2, 3)] {
        let mut t = ty(id, Role::Mobile, 10_000, speed, 0, 0);
        t.radius = radius;
        cat.types.insert(id.into(), t);
    }
    let mut w = Skirmish::new(
        cat,
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        1,
    )
    .unwrap();
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    w
}

/// A shell of army 0 that flies from `from` to `to` in `ticks`.
fn shell(w: &mut Skirmish, from: (i64, i64), to: (i64, i64), ticks: u32, splash: i64, direct: bool) {
    let id = w.next_projectile_id;
    w.next_projectile_id += 1;
    w.projectiles.insert(
        id,
        Projectile {
            id,
            army: 0,
            start: Vec2 { x: from.0, y: from.1 },
            pos: Vec2 { x: from.0, y: from.1 },
            target: Vec2 { x: to.0, y: to.1 },
            speed: SCALE,
            damage: 100 * SCALE,
            splash_radius: splash,
            arc_height: 0,
            ticks_lived: 0,
            total_ticks: ticks,
            is_overcharge: false,
            is_missile: false,
            is_nuke: false,
            target_air: false,
            direct,
            shooter: 0,
            z: SCALE,
            start_z: SCALE,
            target_z: SCALE,
            stun_ticks: 0,
            stun_radius: 0,
            emp_shield_break: false,
            wreck_mass: 0,
            kind: DamageKind::Normal,
            outer: (0, 0),
            shell: ShellExtra::default(),
            weapon_slot: NO_BP_SLOT,
            drop_alt: 0,
            is_torpedo: false,
        },
    );
}

/// Damage the large unit takes from a shell whose path is given relative to its centre.
fn damage(off: (i64, i64), from: (i64, i64), to: (i64, i64), splash: i64, direct: bool) -> i64 {
    let mut w = world();
    let c = (120 * SCALE + off.0, 120 * SCALE + off.1);
    let big = w.spawn_unit(1, "BIG", c).unwrap();
    w.rebuild_spatial();
    let at = |p: (i64, i64)| (c.0 + p.0, c.1 + p.1);
    shell(&mut w, at(from), at(to), 4, splash, direct);
    for _ in 0..6 {
        w.bench_hold(big, c, None, false);
        w.step();
    }
    assert!(w.projectiles.is_empty());
    let u = w.unit(big).unwrap();
    u.max_hp - u.hp
}

#[test]
fn splash_at_the_edge_of_a_large_unit_hits_wherever_it_stands() {
    // The blast (2 m) ends 0.5 m inside the hull, 10 m from its centre; at 11 m it misses.
    for (side, name) in [((1, 0), "east"), ((-1, 0), "west"), ((0, 1), "south"), ((0, -1), "north")] {
        let p = |d: i64| (side.0 * d * SCALE, side.1 * d * SCALE);
        for off in offsets() {
            assert_eq!(damage(off, p(14), p(10), 2 * SCALE, false), 100 * SCALE, "{name} at {off:?}");
            assert_eq!(damage(off, p(14), p(11), 2 * SCALE, false), 0, "{name} at {off:?}: out of reach");
        }
    }
}

#[test]
fn a_direct_shell_through_the_hull_of_a_large_unit_hits_wherever_it_stands() {
    // A slow shell crosses the hull 8 m beside the centre line (radius 8.5 m), and at 9 m misses.
    for off in offsets() {
        for side in [1, -1] {
            let path = |d: i64| ((-2 * SCALE, side * d * SCALE), (2 * SCALE, side * d * SCALE));
            let (a, b) = path(8);
            assert_eq!(damage(off, a, b, 0, true), 100 * SCALE, "side {side} at {off:?}");
            let (a, b) = path(9);
            assert_eq!(damage(off, a, b, 0, true), 0, "side {side} at {off:?}: beside the hull");
        }
    }
}

#[test]
fn a_small_and_a_large_unit_push_each_other_wherever_they_stand() {
    let push = |off: (i64, i64), d: (i64, i64)| {
        let mut w = world();
        let c = (120 * SCALE + off.0, 120 * SCALE + off.1);
        let p = (c.0 + d.0, c.1 + d.1);
        let big = w.spawn_unit(0, "BIG", c).unwrap();
        let small = w.spawn_unit(0, "SMALL", p).unwrap();
        // Spawning may move a unit to a free spot: this scene is about the overlap.
        for (id, at) in [(big, c), (small, p)] {
            w.units.get_mut(&id).unwrap().pos = Vec2 { x: at.0, y: at.1 };
        }
        w.rebuild_spatial();
        w.step_separation();
        let moved = |id: UnitId, from: (i64, i64)| {
            let u = w.unit(id).unwrap();
            (u.pos.x - from.0, u.pos.y - from.1)
        };
        (moved(big, c), moved(small, p))
    };
    // Centres 9 m apart, bodies (8.5 + 0.5 m, plus half a metre between) overlap by 0.5 m.
    for d in [(9 * SCALE, 0), (-9 * SCALE, 0), (0, 9 * SCALE), (0, -9 * SCALE)] {
        let first = push((0, 0), d);
        assert_ne!(first.0, (0, 0), "the large unit yields");
        assert_ne!(first.1, (0, 0), "the small unit yields");
        for off in offsets() {
            assert_eq!(push(off, d), first, "distance {d:?} at {off:?}");
        }
    }
}
