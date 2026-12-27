//! Phase 98 sim tests: hierarchical pathing, formations, congestion and layer transitions
//! (synthetic worlds, no FA data).

use super::tests::{test_catalog, test_world};
use super::*;

/// 64 × 64 cell (256 m) world with the test catalog on `grid` for every layer.
fn world_on(grid: PathGrid) -> Skirmish {
    let mut w = Skirmish::new(
        test_catalog(),
        grid.clone(),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 246 * SCALE), team: 1 },
        ],
        7,
    )
    .unwrap();
    w.set_domain_grids(grid.clone(), grid, Vec::new());
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    w
}

fn on_blocked(w: &Skirmish, id: UnitId) -> bool {
    let u = w.unit(id).unwrap();
    let g = w.layer_grid(Skirmish::unit_layer(u).unwrap());
    let c = g.world_to_cell(u.pos.x, u.pos.y);
    g.is_blocked(c.0, c.1)
}

#[test]
fn group_move_marches_in_formation_at_the_slowest_members_speed() {
    let mut w = test_world(21);
    // Four fast tanks (4 m/s) and one engineer (2 m/s).
    let mut ids: Vec<UnitId> =
        (0..4).map(|i| w.spawn_unit(0, "RT", ((60 + 3 * i) * SCALE, 60 * SCALE)).unwrap()).collect();
    let eng = w.spawn_unit(0, "RENG", (66 * SCALE, 64 * SCALE)).unwrap();
    ids.push(eng);
    w.issue(0, Command::Move { units: ids.clone(), x: 200 * SCALE, y: 60 * SCALE, queue: false });
    w.step();
    assert!(ids.iter().all(|id| w.unit(*id).unwrap().formation != 0), "one formation");
    let fid = w.unit(ids[0]).unwrap().formation;
    assert!(ids.iter().all(|id| w.unit(*id).unwrap().formation == fid));
    w.run(200);
    // 20 s at the engineer's 2 m/s: nobody ran ahead at 4 m/s (≤ 40 m + slot offsets).
    for id in &ids {
        let x = w.unit(*id).unwrap().pos.x;
        assert!(x < 120 * SCALE, "unit {id} at x = {x} outran the formation");
    }
    // The block keeps its shape: spread along the travel axis stays within a few spacings.
    let xs: Vec<i64> = ids.iter().map(|id| w.unit(*id).unwrap().pos.x).collect();
    assert!(xs.iter().max().unwrap() - xs.iter().min().unwrap() < 12 * SCALE, "{xs:?}");
    w.run(800);
    for id in &ids {
        let u = w.unit(*id).unwrap();
        assert!(u.orders.is_empty(), "unit {id} arrived");
        assert_eq!(u.formation, 0, "membership ends on arrival");
    }
    assert!(w.formations.is_empty(), "formation dissolved");
}

#[test]
fn slots_rank_direct_fire_in_front_of_artillery_and_face_the_travel_direction() {
    let mut w = test_world(22);
    let tanks: Vec<UnitId> =
        (0..3).map(|i| w.spawn_unit(0, "RT", (60 * SCALE, (60 + 3 * i) * SCALE)).unwrap()).collect();
    let arty: Vec<UnitId> =
        (0..3).map(|i| w.spawn_unit(0, "RA", (64 * SCALE, (60 + 3 * i) * SCALE)).unwrap()).collect();
    let all: Vec<UnitId> = tanks.iter().chain(&arty).copied().collect();
    // Travel along +y: the front is further south (+y) than the back.
    w.issue(0, Command::Move { units: all.clone(), x: 62 * SCALE, y: 200 * SCALE, queue: false });
    w.step();
    let slot = |id: UnitId| match w.unit(id).unwrap().orders.front() {
        Some(UnitOrder::Move { x, y }) => (*x, *y),
        o => panic!("{o:?}"),
    };
    let front_y = tanks.iter().map(|&t| slot(t).1).min().unwrap();
    let back_y = arty.iter().map(|&a| slot(a).1).max().unwrap();
    assert!(front_y > back_y, "tanks ({front_y}) ahead of artillery ({back_y})");
}

#[test]
fn attack_move_formation_pauses_while_its_members_fight() {
    let mut w = test_world(23);
    let ids: Vec<UnitId> = (0..6).map(|i| w.spawn_unit(0, "RT", ((60 + 3 * i) * SCALE, 60 * SCALE)).unwrap()).collect();
    // A sturdy enemy point defense right on the route.
    let pd = w.spawn_unit(1, "BPD", (120 * SCALE, 62 * SCALE)).unwrap();
    w.issue(0, Command::AttackMove { units: ids.clone(), x: 220 * SCALE, y: 60 * SCALE, queue: false });
    let mut paused_ticks = 0;
    let mut last_anchor = None;
    for _ in 0..600 {
        w.step();
        let Some(f) = w.formations.values().next() else { break };
        if last_anchor == Some(f.anchor) && w.unit(pd).is_some() {
            paused_ticks += 1;
        }
        last_anchor = Some(f.anchor);
    }
    assert!(paused_ticks > 10, "anchor waited while the group fought ({paused_ticks} ticks)");
    assert!(w.unit(pd).is_none(), "the point defense died");
}

#[test]
fn formation_squeezes_through_a_choke_without_stuck_units_on_1t_and_nt() {
    let cfg = crate::choke_bench::ChokeConfig { units: 60, threads: 3, max_ticks: 1800, ..Default::default() };
    let r = crate::choke_bench::run_choke(&cfg).unwrap();
    assert_eq!(r.stuck, 0, "{r:?}");
    assert_eq!(r.blocked_unit_ticks, 0, "{r:?}");
    assert!(r.ratio().unwrap() <= 1.2, "{r:?}");
    assert_eq!(r.hash_threads, Some(r.hash), "1t == 3t");
}

#[test]
fn land_unit_sent_into_a_lake_stops_on_the_shore_and_ships_stay_afloat() {
    // Lake: cells x 30..50, z 20..44. Land grid blocks it, naval grid is only the lake.
    let mut land = PathGrid::new(64, 64, 4 * SCALE);
    let mut naval = PathGrid::new(64, 64, 4 * SCALE);
    for z in 0..64 {
        for x in 0..64 {
            let lake = (30..50).contains(&x) && (20..44).contains(&z);
            land.set_blocked(x, z, lake);
            naval.set_blocked(x, z, !lake);
        }
    }
    let mut w = world_on(land.clone());
    w.set_domain_grids(naval, land.clone(), Vec::new());
    let tank = w.spawn_unit(0, "RT", (60 * SCALE, 128 * SCALE)).unwrap();
    w.issue(0, Command::Move { units: vec![tank], x: 160 * SCALE, y: 128 * SCALE, queue: false });
    w.step();
    let Some(UnitOrder::Move { x, y }) = w.unit(tank).unwrap().orders.front().cloned() else { panic!() };
    let c = land.world_to_cell(x, y);
    assert!(!land.is_blocked(c.0, c.1), "goal snapped onto the shore: {c:?}");
    assert!(c.0 == 29 || c.0 == 50 || c.1 == 19 || c.1 == 44, "next to the lake: {c:?}");
    for _ in 0..600 {
        w.step();
        assert!(!on_blocked(&w, tank));
    }
    assert!(w.unit(tank).unwrap().orders.is_empty(), "arrived at the shore point");
}

#[test]
fn hover_units_cross_water_with_a_steep_seabed_that_amphibious_walkers_avoid() {
    // Amphibious grid: a steep underwater ridge (x = 32) blocks except at the far north;
    // hover grid: the water surface is open everywhere.
    let land = PathGrid::new(64, 64, 4 * SCALE);
    let mut amph = PathGrid::new(64, 64, 4 * SCALE);
    for z in 4..64 {
        amph.set_blocked(32, z, true);
    }
    let mut w = world_on(land.clone());
    w.set_domain_grids(land.clone(), amph, Vec::new());
    w.set_hover_grid(land);
    let mut cat_hover = w.catalog.types["RT"].clone();
    cat_hover.id = "RHOV".into();
    cat_hover.domain = NavDomain::Amphibious;
    cat_hover.motion = MotionSpec::default_for(NavDomain::Amphibious, cat_hover.speed_per_tick, false);
    cat_hover.motion.motion_kind = MotionKind::Hover;
    let mut cat_amph = cat_hover.clone();
    cat_amph.id = "RAMPH".into();
    cat_amph.motion.motion_kind = MotionKind::Amphibious;
    w.catalog.types.insert("RHOV".into(), cat_hover);
    w.catalog.types.insert("RAMPH".into(), cat_amph);
    let hov = w.spawn_unit(0, "RHOV", (100 * SCALE, 200 * SCALE)).unwrap();
    let amp = w.spawn_unit(0, "RAMPH", (100 * SCALE, 204 * SCALE)).unwrap();
    assert_eq!(Skirmish::unit_layer(w.unit(hov).unwrap()), Some(NavLayer::Hover));
    assert_eq!(Skirmish::unit_layer(w.unit(amp).unwrap()), Some(NavLayer::Amphibious));
    w.issue(0, Command::Move { units: vec![hov], x: 160 * SCALE, y: 200 * SCALE, queue: false });
    w.issue(0, Command::Move { units: vec![amp], x: 160 * SCALE, y: 204 * SCALE, queue: false });
    let mut amp_min_z = i64::MAX;
    for _ in 0..1500 {
        w.step();
        amp_min_z = amp_min_z.min(w.unit(amp).unwrap().pos.y);
        assert!(!on_blocked(&w, amp));
    }
    assert!(w.unit(hov).unwrap().orders.is_empty() && w.unit(amp).unwrap().orders.is_empty());
    assert!(amp_min_z < 16 * SCALE, "the amphibious unit went round the ridge (min z {amp_min_z})");
    assert!(w.tick() > 0);
}

#[test]
fn separation_never_shoves_a_crowd_into_a_cliff() {
    let mut g = PathGrid::new(64, 64, 4 * SCALE);
    for z in 0..64 {
        g.set_blocked(20, z, true);
    }
    let mut w = world_on(g);
    // A tight crowd hugging the cliff face (cells x 19 / 21 are open, 20 blocked).
    let ids: Vec<UnitId> =
        (0..30).map(|i| w.spawn_unit(0, "RT", (78 * SCALE + (i % 3) * 300, (100 + i / 3) * SCALE)).unwrap()).collect();
    w.issue(0, Command::Move { units: ids.clone(), x: 60 * SCALE, y: 110 * SCALE, queue: false });
    for _ in 0..400 {
        w.step();
        for id in &ids {
            assert!(!on_blocked(&w, *id), "unit {id} pushed into the cliff");
        }
    }
}

#[test]
fn factory_roll_offs_spread_around_the_rally_point() {
    let mut w = test_world(24);
    let fac = w.spawn_unit(0, "RF", (120 * SCALE, 120 * SCALE)).unwrap();
    w.armies[0].mass = 10_000 * SCALE;
    w.armies[0].energy = 100_000 * SCALE;
    w.issue(0, Command::Rally { factory: fac, x: 120 * SCALE, y: 160 * SCALE });
    w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 6 });
    let before: Vec<UnitId> = w.units().map(|u| u.id).collect();
    w.run(1200);
    let fresh: Vec<(i64, i64)> =
        w.units().filter(|u| !before.contains(&u.id) && u.role == Role::Mobile).map(|u| (u.pos.x, u.pos.y)).collect();
    assert_eq!(fresh.len(), 6);
    let mut distinct = fresh.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), 6, "every roll-off has its own spot: {fresh:?}");
    for p in &fresh {
        assert!(dist_sq(*p, (120 * SCALE, 160 * SCALE)) <= (8 * SCALE as i128).pow(2), "{p:?} near the rally");
    }
    assert_eq!(Skirmish::rally_spread_slot((0, 0), 0), (0, 0));
    assert_ne!(Skirmish::rally_spread_slot((0, 0), 1), Skirmish::rally_spread_slot((0, 0), 2));
}

#[test]
fn unreachable_attack_target_does_not_walk_through_terrain() {
    // Enemy on a sealed plateau: the attacker stops at the closest reachable cell.
    let mut g = PathGrid::new(64, 64, 4 * SCALE);
    for i in 40..50 {
        g.set_blocked(i, 40, true);
        g.set_blocked(i, 49, true);
        g.set_blocked(40, i, true);
        g.set_blocked(49, i, true);
    }
    let mut w = world_on(g);
    let tank = w.spawn_unit(0, "RT", (60 * SCALE, 60 * SCALE)).unwrap();
    let foe = w.spawn_unit(1, "BM", (178 * SCALE, 178 * SCALE)).unwrap();
    w.issue(0, Command::Attack { units: vec![tank], target: foe, queue: false });
    for _ in 0..800 {
        w.step();
        assert!(!on_blocked(&w, tank), "walked into the plateau wall");
    }
    let u = w.unit(tank).unwrap();
    assert!(dist_sq((u.pos.x, u.pos.y), (178 * SCALE, 178 * SCALE)) < (40 * SCALE as i128).pow(2), "got close");
}

#[test]
fn formation_detour_field_leads_around_the_wall_through_the_gap() {
    // Wall at cell x = 32 with a gap at z = 50..52; formation from the west to the east.
    let mut g = PathGrid::new(64, 64, 4 * SCALE);
    for z in 0..64 {
        if !(50..53).contains(&z) {
            g.set_blocked(32, z, true);
        }
    }
    let mut w = world_on(g.clone());
    let ids: Vec<UnitId> = (0..8)
        .map(|i| w.spawn_unit(0, "RT", ((60 + 3 * (i % 4)) * SCALE, (40 + 3 * (i / 4)) * SCALE)).unwrap())
        .collect();
    w.issue(0, Command::Move { units: ids.clone(), x: 200 * SCALE, y: 40 * SCALE, queue: false });
    w.step();
    let fid = w.unit(ids[0]).unwrap().formation;
    assert_ne!(fid, 0);
    // Walk the shared corridor field from a member's position: it reaches the far side via the gap.
    let mut p = (62 * SCALE, 42 * SCALE);
    let mut via_gap = false;
    for _ in 0..200 {
        let Some(wp) = w.formation_detour(fid, NavLayer::Land, p) else { break };
        if wp == p {
            break;
        }
        assert!(formation::line_clear(&g, p, wp), "field steps stay on open cells");
        p = wp;
        let c = g.world_to_cell(p.0, p.1);
        via_gap |= c.0 == 32;
        if c.0 > 40 {
            break;
        }
    }
    assert!(via_gap && g.world_to_cell(p.0, p.1).0 > 32, "crossed the wall through the gap, ended at {p:?}");
    assert_eq!(w.group_fields.len(), 1, "one shared field per formation and layer");
    // A short hop east of the wall integrates only its corridor: the far west stays out.
    let east: Vec<UnitId> =
        (0..4).map(|i| w.spawn_unit(0, "RT", ((200 + 3 * i) * SCALE, 200 * SCALE)).unwrap()).collect();
    w.issue(0, Command::Move { units: east.clone(), x: 230 * SCALE, y: 230 * SCALE, queue: false });
    w.step();
    let efid = w.unit(east[0]).unwrap().formation;
    assert!(w.formation_detour(efid, NavLayer::Land, (201 * SCALE, 200 * SCALE)).is_some());
    let ff = &w.group_fields[&(efid, NavLayer::Land)];
    assert_eq!(ff.cost[0], u32::MAX, "cell (0, 0) is outside the corridor");
    let integrated = ff.cost.iter().filter(|&&c| c != u32::MAX).count();
    assert!(integrated < 2000, "corridor field integrated {integrated} of 4096 cells");
    w.run(1500);
    assert!(ids.iter().all(|id| w.unit(*id).unwrap().orders.is_empty()), "everyone arrived");
}

/// Hostile coordinates are clamped where commands enter the sim; real orders pass unchanged.
#[test]
fn command_coordinates_are_bounded() {
    use crate::skirmish::{COMMAND_COORD_BOUND, Command};
    let m = Command::FormationMove {
        units: vec![1],
        x: i64::MAX,
        y: i64::MIN,
        facing_mrad: 7,
        spacing: i64::MAX,
        queue: false,
    };
    let Command::FormationMove { x, y, facing_mrad, spacing, .. } = m.bounded() else { unreachable!() };
    assert_eq!((x, y, facing_mrad, spacing), (COMMAND_COORD_BOUND, -COMMAND_COORD_BOUND, 7, COMMAND_COORD_BOUND));
    let real = Command::Move { units: vec![1], x: 81_920_000, y: -5, queue: true };
    assert_eq!(real.clone().bounded(), real);
    let f = Command::Ferry { transports: vec![], from: (i64::MIN, 3), to: (4, i64::MAX), queue: false };
    let Command::Ferry { from, to, .. } = f.bounded() else { unreachable!() };
    assert_eq!((from, to), ((-COMMAND_COORD_BOUND, 3), (4, COMMAND_COORD_BOUND)));
}

/// Distance of formation member `id` from its moving slot this tick (milli), or `None` once it
/// left its formation.
fn slot_lag(w: &Skirmish, id: UnitId) -> Option<i64> {
    let u = w.unit(id)?;
    let f = w.formations.get(&u.formation)?;
    let m = f.members.iter().find(|m| m.id == id)?;
    let g = w.layer_grid(f.layer);
    let (t, _) = f.member_target(m, (u.pos.x, u.pos.y), g);
    Some(isqrt(dist_sq(t, (u.pos.x, u.pos.y))))
}

/// Phase 152 (rules 34), the Phase 151 leftover "Cybran / Bloom formation catch-up drift": a
/// formation marches at its slowest member's speed and its anchor starts far enough forward
/// that nobody begins ahead of its moving slot, so a slowest member that starts behind its slot
/// (here a 3 m/s direct-fire unit at the back of the block, ranked into the front row) had no
/// speed to spare and never closed the gap (rules 33: 17.0 m behind at 3 s, 17.1 m at 30 s).
/// The anchor now paces for it (farust design, see `formation`), so the gap closes, while no
/// member moves faster than 5 % over its top speed in any tick and nobody reverses.
#[test]
fn formation_slowest_member_closes_a_start_lag() {
    let mut w = test_world(21);
    let mut slow = w.catalog.types["RT"].clone();
    slow.id = "RSLOWT".into();
    slow.speed_per_tick = 300;
    slow.motion = MotionSpec::default_for(NavDomain::Land, 300, false);
    w.catalog.types.insert("RSLOWT".into(), slow);
    // The slow tank first (lowest id: front-row slot), behind the three fast ones.
    let s = w.spawn_unit(0, "RSLOWT", (48 * SCALE, 62 * SCALE)).unwrap();
    let mut ids = vec![s];
    for y in [58, 62, 66] {
        ids.push(w.spawn_unit(0, "RT", (60 * SCALE, y * SCALE)).unwrap());
    }
    w.issue(0, Command::Move { units: ids.clone(), x: 200 * SCALE, y: 62 * SCALE, queue: false });
    let pos = |w: &Skirmish, id: UnitId| {
        let u = w.unit(id).unwrap();
        (u.pos.x, u.pos.y)
    };
    let mut prev: Vec<(i64, i64)> = ids.iter().map(|&id| pos(&w, id)).collect();
    let mut prev_step: Vec<Option<(i64, i64)>> = vec![None; ids.len()];
    let (mut early, mut reversals, mut worst_pct) = (0, 0, 0);
    for tick in 1..=300 {
        w.step();
        for (i, &id) in ids.iter().enumerate() {
            let now = pos(&w, id);
            let v = (now.0 - prev[i].0, now.1 - prev[i].1);
            let speed = w.unit(id).unwrap().speed;
            worst_pct = worst_pct.max(isqrt(dist_sq(prev[i], now)) * 100 / speed);
            let moving = v.0.abs() + v.1.abs() > 5;
            if let Some(p) = prev_step[i]
                && moving
                && (v.0 as i128) * (p.0 as i128) + (v.1 as i128) * (p.1 as i128) < 0
            {
                reversals += 1;
            }
            prev_step[i] = if moving { Some(v) } else { None };
            prev[i] = now;
        }
        if tick == 30 {
            early = slot_lag(&w, s).expect("in formation");
        }
    }
    let late = slot_lag(&w, s).expect("still in formation");
    let fast_late: Vec<i64> = ids[1..].iter().filter_map(|&id| slot_lag(&w, id)).collect();
    eprintln!(
        "slow member lag {early} -> {late}; fast {fast_late:?}; peak {worst_pct} % of top speed; reversals {reversals}"
    );
    assert!(early > 8 * SCALE, "starts well behind its slot: {early}");
    assert!(late < SCALE, "the gap closes: {early} -> {late}");
    assert!(fast_late.iter().all(|&l| l < SCALE), "faster members settle: {fast_late:?}");
    assert!(worst_pct <= 105, "a member ran {worst_pct} % of its top speed");
    assert_eq!(reversals, 0, "no member reverses");
}

/// Phase 152 (rules 34): the anchor paces only for members within the block's reach (`depth +
/// 4 spacings`): once the block itself has formed up it marches at full speed, although a
/// straggler of the same speed is still ~80 m behind (it never closes, as before rules 34).
#[test]
fn formation_far_straggler_does_not_slow_the_block() {
    let mut w = test_world(26);
    let mut ids: Vec<UnitId> = (0..4)
        .map(|i| w.spawn_unit(0, "RT", ((100 + 4 * (i % 2)) * SCALE, (120 + 4 * (i / 2)) * SCALE)).unwrap())
        .collect();
    let straggler = w.spawn_unit(0, "RT", (20 * SCALE, 120 * SCALE)).unwrap();
    ids.push(straggler);
    w.issue(0, Command::Move { units: ids.clone(), x: 300 * SCALE, y: 120 * SCALE, queue: false });
    w.run(70);
    let fid = w.unit(ids[0]).unwrap().formation;
    assert_ne!(fid, 0, "moving as a formation");
    let block: Vec<i64> = ids[..4].iter().filter_map(|&id| slot_lag(&w, id)).collect();
    assert!(block.iter().all(|&l| l < SCALE), "the block has formed up: {block:?}");
    let x0 = w.formations[&fid].travelled;
    w.run(50);
    let moved = w.formations[&fid].travelled - x0;
    let speed = w.formations[&fid].speed;
    let behind = slot_lag(&w, straggler).expect("straggler still in formation");
    assert!(behind > 60 * SCALE, "straggler far behind: {behind}");
    // Members a few centimetres behind their slot still pace by `lag / 10`; a straggler inside
    // the reach would hold the block near half speed.
    assert!(moved >= 49 * speed, "anchor held back by the straggler: {moved} in 50 ticks at {speed}/tick");
}

/// Issue #44 (rules 58): a `Move` lays out the compact travel block, an `AttackMove` the wide line.
#[test]
fn attack_move_forms_a_wide_line_and_move_a_compact_block() {
    let sides = |attack: bool| {
        let mut w = test_world(24);
        let units: Vec<UnitId> = (0..30)
            .map(|i| w.spawn_unit(0, "RT", ((40 + 3 * (i % 6)) * SCALE, (80 + 3 * (i / 6)) * SCALE)).unwrap())
            .collect();
        let (x, y) = (180 * SCALE, 86 * SCALE);
        let ids = units.clone();
        w.issue(
            0,
            if attack {
                Command::AttackMove { units: ids, x, y, queue: false }
            } else {
                Command::Move { units: ids, x, y, queue: false }
            },
        );
        w.step();
        let slots: BTreeSet<(i64, i64)> = units
            .iter()
            .map(|&id| match w.unit(id).unwrap().orders.front() {
                Some(UnitOrder::Move { x, y } | UnitOrder::AttackMove { x, y }) => (*x, *y),
                o => panic!("{o:?}"),
            })
            .collect();
        assert_eq!(slots.len(), 30, "one slot each");
        let span = |v: Vec<i64>| (v.iter().max().unwrap() - v.iter().min().unwrap()) / FORMATION_SPACING + 1;
        // Travel is along x: depth, then width.
        (span(slots.iter().map(|s| s.0).collect()), span(slots.iter().map(|s| s.1).collect()))
    };
    assert_eq!(sides(false), (5, 6));
    assert_eq!(sides(true), (3, 10));
}

/// FA data: every kind of unit gets the place its blueprint categories ask for.
#[test]
fn fa_units_get_their_formation_roles() {
    use crate::formation::SlotRole as R;
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let Ok(cat) = Catalog::load_with_mods(&game_dir, &[]) else {
        return crate::test_support::skip::skip_no_fa();
    };
    let mut w = world_on(PathGrid::new(64, 64, 4 * SCALE));
    w.catalog = cat;
    let roles = [
        ("UEL0001", R::Engineer),
        ("UEL0105", R::Engineer),
        ("UEL0201", R::Direct),
        ("UEL0303", R::Direct),
        // Long-ranged guns with direct fire belong in the line (range 34 and 35 m).
        ("XEL0305", R::Direct),
        ("XRL0305", R::Direct),
        ("UEL0101", R::Utility),
        ("UEL0103", R::Artillery),
        ("UEL0111", R::Artillery),
        ("UEL0304", R::Artillery),
        ("UEL0104", R::AntiAir),
        ("UEL0205", R::AntiAir),
        ("UEL0307", R::Shield),
        ("UAL0307", R::Shield),
        ("XSL0307", R::Shield),
        ("URL0306", R::Utility),
        ("URL0402", R::Experimental),
        ("UES0103", R::Frigate),
        ("UES0203", R::Submarine),
        ("UES0201", R::Destroyer),
        ("UES0202", R::Cruiser),
        ("UES0302", R::Battleship),
        ("UAS0303", R::Carrier),
        ("UES0304", R::Auxiliary),
        ("UES0305", R::Auxiliary),
    ];
    let mut wrong = Vec::new();
    for (id, want) in roles {
        let u = w.spawn_unit(0, id, (60 * SCALE, 60 * SCALE)).unwrap_or_else(|| panic!("{id}"));
        let got = w.slot_role(w.unit(u).unwrap());
        if got != want {
            wrong.push((id, got, want));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// Aircraft keep the plain block of Phase 98: unarmed ones (transports, scouts) at the back.
#[test]
fn aircraft_keep_their_ranks_in_a_group_move() {
    let mut w = test_world(25);
    let mut unarmed = w.catalog.types["RAIR"].clone();
    unarmed.id = "RTRANS".into();
    unarmed.weapons.clear();
    w.catalog.types.insert("RTRANS".into(), unarmed);
    // The unarmed ones first: by id alone they would stand in front.
    let mut ids: Vec<UnitId> =
        (0..3).map(|i| w.spawn_unit(0, "RTRANS", (40 * SCALE, (60 + 3 * i) * SCALE)).unwrap()).collect();
    ids.extend((0..3).map(|i| w.spawn_unit(0, "RAIR", (44 * SCALE, (60 + 3 * i) * SCALE)).unwrap()));
    w.issue(0, Command::Move { units: ids.clone(), x: 200 * SCALE, y: 63 * SCALE, queue: false });
    w.step();
    let x: Vec<i64> = ids
        .iter()
        .map(|&id| match w.unit(id).unwrap().orders.front() {
            Some(UnitOrder::Move { x, .. }) => *x,
            o => panic!("{o:?}"),
        })
        .collect();
    assert!(x[3..].iter().min() > x[..3].iter().max(), "armed aircraft in front: {x:?}");
}

/// Ticks until `id` has finished its orders (`None`: not within `max`).
fn ticks_to_finish(w: &mut Skirmish, id: UnitId, max: u32) -> Option<u32> {
    (0..max).find(|_| {
        w.step();
        w.unit(id).unwrap().orders.is_empty()
    })
}

/// #90: crowd separation holds two ships of 1.1 m radius 2.7 m apart, more than the "radius +
/// 1 m" that used to count as arrived, so the second one pushed for good. The positions are those
/// of the stuck ship on SCMP_009 (seed 4, tick 9000).
#[test]
fn a_large_unit_held_off_by_the_one_on_its_goal_has_arrived() {
    let mut w = test_world(90);
    let goal = (128 * SCALE, 128 * SCALE);
    let parked = w.spawn_unit(0, "RT", (goal.0, goal.1 + 149)).unwrap();
    let id = w.spawn_unit(0, "RT", (goal.0 + 107, goal.1 - 2_329)).unwrap();
    let foe = w.spawn_unit(1, "RT", (goal.0 + 40 * SCALE, goal.1)).unwrap();
    for u in [parked, id, foe] {
        w.units.get_mut(&u).unwrap().radius = 1_100;
    }
    w.rebuild_spatial();
    assert!(w.goal_taken(id, goal));
    // The two crowd each other whatever they move on (engineers and tanks at one rally point).
    w.units.get_mut(&parked).unwrap().domain = NavDomain::Amphibious;
    w.rebuild_spatial();
    assert!(w.goal_taken(id, goal));
    // Not from further out, and not for a free goal.
    w.units.get_mut(&id).unwrap().pos.y -= SCALE;
    w.rebuild_spatial();
    assert!(!w.goal_taken(id, goal));
    assert!(!w.goal_taken(id, (goal.0, goal.1 - 20 * SCALE)));
}

/// #90: a unit a few centimetres off its goal that an idle neighbour keeps pushing has arrived
/// (SCMP_009, seed 11, tick 8300: 0.11 m off, for the rest of the game).
#[test]
fn a_unit_on_its_goal_that_a_neighbour_pushes_has_arrived() {
    let mut w = test_world(90);
    let goal = (128 * SCALE, 128 * SCALE);
    let idle = w.spawn_unit(0, "RT", (goal.0 - 500, goal.1 + 630)).unwrap();
    let id = w.spawn_unit(0, "RT", (goal.0 + 92, goal.1 - 65)).unwrap();
    for u in [idle, id] {
        w.units.get_mut(&u).unwrap().radius = 500;
    }
    w.rebuild_spatial();
    assert!(w.goal_taken(id, goal));
    w.units.get_mut(&id).unwrap().pos.x += 500;
    w.rebuild_spatial();
    assert!(!w.goal_taken(id, goal), "not from further than its own radius");
    w.units.get_mut(&id).unwrap().pos.x -= 500;
    w.units.get_mut(&idle).unwrap().pos.x -= 1_500;
    w.rebuild_spatial();
    assert!(!w.goal_taken(id, goal), "nobody touches it");
}

/// #90: six or more units bound for one cell follow a flow field. With a building on that cell
/// they pushed at its edge for good (SCMP_009, seed 17: five tanks for the rest of the game); now
/// they stop at the nearest open cell, as a smaller group always did.
#[test]
fn a_group_bound_for_a_goal_that_was_built_over_arrives_beside_it() {
    let mut w = test_world(90);
    let goal = (130 * SCALE, 130 * SCALE);
    let ids: Vec<UnitId> =
        (0..8).map(|i| w.spawn_unit(0, "RT", ((90 + 3 * i) * SCALE, 100 * SCALE)).unwrap()).collect();
    for &id in &ids {
        // One by one: a common order would give each its own slot.
        w.issue(0, Command::Move { units: vec![id], x: goal.0, y: goal.1, queue: false });
    }
    w.run(30);
    w.spawn_unit(0, "RP", goal).unwrap();
    w.run(900);
    for id in ids {
        let u = w.unit(id).unwrap();
        assert!(u.orders.is_empty(), "{id} still pushes at {:?}: {}", u.pos, w.path_debug(id));
        assert!(dist_sq((u.pos.x, u.pos.y), goal) < (12 * SCALE as i128).pow(2), "{:?}", u.pos);
    }
}

/// #90: two units whose goals lie closer together than they can stand settle instead of pushing
/// each other off for good.
#[test]
fn units_with_overlapping_goals_both_arrive() {
    let mut w = test_world(91);
    let goals = [(128 * SCALE, 128 * SCALE), (128 * SCALE + 350, 128 * SCALE - 700)];
    let ids: Vec<UnitId> = goals.iter().map(|g| w.spawn_unit(0, "RT", (g.0 - 20 * SCALE, g.1)).unwrap()).collect();
    w.step();
    for (id, g) in ids.iter().zip(goals) {
        w.issue(0, Command::Move { units: vec![*id], x: g.0, y: g.1, queue: false });
    }
    for id in ids {
        assert!(ticks_to_finish(&mut w, id, 400).is_some(), "still pushing at {:?}", w.unit(id).unwrap().pos);
    }
}

/// #90: with one member far beyond the goal the block's anchor starts there and comes back. The
/// others used to stand still until it had reached the goal; now they set off at once.
#[test]
fn members_across_the_goal_from_the_anchor_do_not_wait_for_it() {
    let mut w = test_world(92);
    let start = |i: i64| ((20 + 4 * (i % 2)) * SCALE, (120 + 4 * (i / 2)) * SCALE);
    let mut ids: Vec<UnitId> = (0..4).map(|i| w.spawn_unit(0, "RT", start(i)).unwrap()).collect();
    ids.push(w.spawn_unit(0, "RT", (250 * SCALE, 120 * SCALE)).unwrap());
    w.issue(0, Command::Move { units: ids.clone(), x: 150 * SCALE, y: 120 * SCALE, queue: false });
    w.run(60);
    let gone: Vec<i64> = (0..4).map(|i| w.unit(ids[i as usize]).unwrap().pos.x - start(i).0).collect();
    let speed = w.unit(ids[0]).unwrap().speed;
    assert!(gone.iter().all(|&g| g > 40 * speed), "{gone:?} in 60 ticks at {speed}/tick");
    for &id in &ids {
        assert!(ticks_to_finish(&mut w, id, 2_000).is_some(), "{id} arrives");
    }
}
