//! Rules 52 (SEB-134 / SEB-55): smooth ground movement. A unit follows a thinned path (no
//! stop-and-turn at every cell step) and keeps its speed through shallow corners. These tests
//! measure the speed profile and the heading changes along a diagonal, around a wall and through
//! staggered walls, and check that no step ever lands on a blocked cell.

use super::tests::test_catalog;
use super::*;

/// Per-tick health of one moving unit.
#[derive(Debug, Default, Clone)]
pub(super) struct Smooth {
    pub ticks: u64,
    /// Ticks (before the final approach) with speed below half of max speed.
    pub slow: u64,
    /// Ticks whose heading changed by more than 5° (87 mrad).
    pub jerks: u64,
    /// Ticks the step direction reversed (> 90° against the previous step).
    pub reversals: u64,
    /// Ticks the unit stood on a blocked cell of its grid.
    pub on_blocked: u64,
    pub arrived: bool,
    pub travelled: i64,
}

pub(super) fn measure(w: &mut Skirmish, id: UnitId, goal: (i64, i64), max_ticks: u32) -> Smooth {
    let mut m = Smooth::default();
    let max = w.unit(id).unwrap().speed;
    let mut last = w.unit(id).map(|u| (u.pos.x, u.pos.y)).unwrap();
    let mut last_step = (0i64, 0i64);
    let mut last_head: Option<i64> = None;
    if std::env::var("SMOOTH_TRACE").is_ok() {
        let u = w.unit(id).unwrap();
        eprintln!(
            "max {} turn {} accel {} brake {}",
            u.speed, u.motion.turn_rate_mrad, u.motion.accel_per_tick, u.motion.brake_per_tick
        );
    }
    for _ in 0..max_ticks {
        w.step();
        let u = w.unit(id).unwrap();
        let p = (u.pos.x, u.pos.y);
        let step = (p.0 - last.0, p.1 - last.1);
        m.travelled += isqrt(dist_sq(last, p));
        // Only the cruise counts: the first ticks (acceleration) and the last metres
        // (braking into the stop) are meant to be slow.
        let cruise = m.ticks > 40 && dist_sq(p, goal) > (30 * SCALE as i128) * (30 * SCALE as i128);
        if cruise && u.cur_speed * 2 < max {
            m.slow += 1;
        }
        if let Some(h) = last_head
            && cruise
            && combat::wrap_mrad(u.heading_mrad - h).abs() > 87
        {
            m.jerks += 1;
        }
        if cruise && (step.0 * last_step.0 + step.1 * last_step.1) < 0 {
            m.reversals += 1;
        }
        let g = w.layer_grid(Skirmish::unit_layer(u).unwrap());
        let c = g.world_to_cell(p.0, p.1);
        if g.is_blocked(c.0, c.1) {
            m.on_blocked += 1;
        }
        if std::env::var("SMOOTH_TRACE").is_ok() && m.ticks % 10 == 0 {
            eprintln!("t{} pos ({},{}) v {} head {}", m.ticks, p.0 / SCALE, p.1 / SCALE, u.cur_speed, u.heading_mrad);
        }
        last_head = Some(u.heading_mrad);
        last_step = step;
        last = p;
        m.ticks += 1;
        if p == goal && u.orders.is_empty() {
            m.arrived = true;
            break;
        }
    }
    m
}

fn world_with_walls(walls: &[(u32, u32, u32, u32)]) -> Skirmish {
    let mut grid = PathGrid::new(64, 64, 4 * SCALE);
    for &(x0, z0, x1, z1) in walls {
        for z in z0..z1 {
            for x in x0..x1 {
                grid.set_blocked(x, z, true);
            }
        }
    }
    let mut w = Skirmish::new(
        test_catalog(),
        grid.clone(),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        52,
    )
    .unwrap();
    w.set_domain_grids(grid.clone(), grid, Vec::new());
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    w
}

/// Rules 51 values of the same three runs (recorded before the change; `slow` = cruise ticks
/// below half speed, `jerks` = ticks turning more than 5°).
///   diagonal : 486 ticks, 188.6 m, slow  0, jerks   5
///   corner   : 1098 ticks, 428.7 m, slow 12, jerks  30
///   staggered: 1498 ticks, 562.9 m, slow 72, jerks 115
fn run(walls: &[(u32, u32, u32, u32)], from: (i64, i64), goal: (i64, i64), ticks: u32) -> Smooth {
    let mut w = world_with_walls(walls);
    let id = w.spawn_unit(0, "RT", (from.0 * SCALE, from.1 * SCALE)).unwrap();
    let goal = (goal.0 * SCALE, goal.1 * SCALE);
    w.issue(0, Command::Move { units: vec![id], x: goal.0, y: goal.1, queue: false });
    measure(&mut w, id, goal, ticks)
}

fn staggered() -> Vec<(u32, u32, u32, u32)> {
    (0..6u32)
        .map(|i| (8 + 8 * i, if i % 2 == 0 { 0 } else { 24 }, 10 + 8 * i, if i % 2 == 0 { 40 } else { 64 }))
        .collect()
}

#[test]
fn a_diagonal_over_open_ground_is_one_straight_leg() {
    let m = run(&[], (20, 20), (180, 90), 3000);
    assert!(m.arrived, "{m:?}");
    assert_eq!(m.slow, 0, "{m:?}");
    assert_eq!(m.jerks, 0, "no heading changes after the first turn: {m:?}");
    assert_eq!(m.reversals, 0, "{m:?}");
    // The straight line is 174.4 m; the octile staircase it replaces was 188.6 m.
    assert!(m.travelled < 176_000, "{m:?}");
    assert!(m.ticks < 460, "{m:?}");
}

#[test]
fn a_wall_end_costs_two_rounded_corners_not_a_stop_at_every_cell() {
    let m = run(&[(30, 0, 34, 50)], (20, 20), (200, 40), 3000);
    assert!(m.arrived, "{m:?}");
    assert_eq!(m.slow, 0, "never below half speed in the cruise (rules 51: 12): {m:?}");
    assert!(m.jerks <= 20, "rules 51: 30 turning ticks: {m:?}");
    assert_eq!(m.on_blocked, 0, "{m:?}");
    assert!(m.ticks < 1050, "rules 51: 1098: {m:?}");
}

#[test]
fn staggered_walls_keep_the_speed_and_never_touch_a_blocked_cell() {
    let m = run(&staggered(), (10, 100), (240, 100), 4000);
    assert!(m.arrived, "{m:?}");
    assert!(m.slow <= 10, "rules 51: 72 ticks below half speed: {m:?}");
    assert!(m.jerks <= 95, "rules 51: 115 turning ticks: {m:?}");
    assert_eq!(m.on_blocked, 0, "{m:?}");
    assert_eq!(m.reversals, 0, "{m:?}");
    assert!(m.ticks < 1400, "rules 51: 1498: {m:?}");
}

#[test]
fn string_pulled_paths_stay_on_open_cells() {
    // A maze of staggered walls: every leg of every pulled path is a clear strip.
    let walls = staggered();
    let mut grid = PathGrid::new(64, 64, 4 * SCALE);
    for &(x0, z0, x1, z1) in &walls {
        for z in z0..z1 {
            for x in x0..x1 {
                grid.set_blocked(x, z, true);
            }
        }
    }
    let hier = std::sync::Arc::new(crate::hpath::NavHierarchy::build(&grid));
    for k in 0..40i64 {
        let req = PathRequest {
            id: 0,
            start: (4 * SCALE + (k % 5) * SCALE, 100 * SCALE + k * 2 * SCALE),
            goal: (240 * SCALE, (20 + 5 * k) * SCALE),
        };
        let res = crate::hpath::find_path(&grid, &hier, &req);
        assert!(res.found);
        let mut from = req.start;
        for &wp in &res.waypoints {
            assert!(formation::line_clear(&grid, from, wp), "leg {from:?} -> {wp:?} crosses a blocked cell");
            from = wp;
        }
        assert!(res.waypoints.len() < 24, "{} waypoints", res.waypoints.len());
    }
}
