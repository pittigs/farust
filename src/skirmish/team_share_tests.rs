//! Phase 195: team resource sharing rule tests (synthetic catalog, no game data).

use super::team_share::{SHARE_ENERGY, SHARE_MASS, ShareChangeKind};
use super::tests::test_catalog;
use super::*;

/// Four armies: 0, 1 and 3 on team 0, 2 on team 1. Mission economies give each army a known
/// production and large storage, so the only difference between two worlds is the share.
fn world() -> Skirmish {
    let setups = [
        ArmySetup { name: "A".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "B".into(), faction: 0, start: (80 * SCALE, 40 * SCALE), team: 0 },
        ArmySetup { name: "C".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
        ArmySetup { name: "D".into(), faction: 1, start: (40 * SCALE, 80 * SCALE), team: 0 },
    ];
    let mut w =
        Skirmish::new(test_catalog(), PathGrid::new(64, 64, 4 * SCALE), (256 * SCALE, 256 * SCALE), vec![], &setups, 9)
            .unwrap();
    // [mass/tick, energy/tick, mass cap, energy cap, build rate %] (odd values: rounding).
    w.set_mission_eco(vec![
        [1_337, 20_011, 1_000_000_000, 1_000_000_000, 100],
        [701, 9_999, 1_000_000_000, 1_000_000_000, 100],
        [900, 9_000, 1_000_000_000, 1_000_000_000, 100],
        [333, 3_333, 1_000_000_000, 1_000_000_000, 100],
    ]);
    w
}

fn stocks(w: &Skirmish) -> Vec<(i64, i64)> {
    w.armies().iter().map(|a| (a.mass, a.energy)).collect()
}

#[test]
fn shares_move_exactly_the_percent_of_gross_and_conserve_every_milli_unit() {
    let mut plain = world();
    let mut shared = world();
    shared.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 30 });
    shared.issue(0, Command::SetShare { to: 3, resource: SHARE_MASS, pct: 17 });
    shared.issue(0, Command::SetShare { to: 3, resource: SHARE_ENERGY, pct: 33 });
    shared.issue(1, Command::SetShare { to: 0, resource: SHARE_ENERGY, pct: 9 });
    let mut sent_total = [0i64; 2];
    for _ in 0..200 {
        plain.step();
        shared.step();
        let ts = shared.team_shares();
        // Each flow is floor(gross * pct / 100) (storage never full here).
        for (f, t, r) in [(0, 1, 0), (0, 3, 0), (0, 3, 1), (1, 0, 1)] {
            let g = ts.gross_of(f, r);
            assert!(g > 0);
            assert_eq!(ts.flow_of(f, t, r), g * ts.pct_of(f, t, r) as i64 / 100, "{f}->{t} res {r}");
        }
        for r in 0..2u8 {
            let (out, inn): (i64, i64) =
                (0..4).map(|a| ts.flow_out_in(a, r)).fold((0, 0), |(o, i), (a, b)| (o + a, i + b));
            assert_eq!(out, inn, "what is sent is what is received, res {r}");
            sent_total[r as usize] += out;
        }
        // Per army: the shared world differs from the plain one by exactly the net flow.
        let (p, s) = (stocks(&plain), stocks(&shared));
        let ts = shared.team_shares();
        for a in 0..4u8 {
            let (gm, rm) = ts.totals(a, 0);
            let (ge, re) = ts.totals(a, 1);
            assert_eq!(s[a as usize].0, p[a as usize].0 - gm + rm, "army {a} mass");
            assert_eq!(s[a as usize].1, p[a as usize].1 - ge + re, "army {a} energy");
        }
    }
    assert!(sent_total[0] > 0 && sent_total[1] > 0);
    // The enemy is untouched; net income includes the share.
    assert_eq!(stocks(&plain)[2], stocks(&shared)[2]);
    let ts = shared.team_shares();
    let a0 = shared.army(0).unwrap();
    assert_eq!(a0.income_mass, plain.army(0).unwrap().income_mass - ts.flow_of(0, 1, 0) - ts.flow_of(0, 3, 0));
}

#[test]
fn invalid_shares_are_rejected_and_the_sum_is_clamped_to_100() {
    let mut w = world();
    let rejected0 = w.commands_rejected;
    for (army, cmd) in [
        (0, Command::SetShare { to: 2, resource: 0, pct: 10 }),  // enemy
        (0, Command::SetShare { to: 0, resource: 0, pct: 10 }),  // itself
        (0, Command::SetShare { to: 9, resource: 0, pct: 10 }),  // no such army
        (0, Command::SetShare { to: 1, resource: 2, pct: 10 }),  // no such resource
        (0, Command::SetShare { to: 1, resource: 0, pct: 101 }), // above 100
    ] {
        w.issue(army, cmd);
    }
    w.step();
    assert_eq!(w.commands_rejected - rejected0, 5);
    assert!(w.team_shares().pct.is_empty());
    w.issue(0, Command::SetShare { to: 1, resource: 0, pct: 70 });
    w.issue(0, Command::SetShare { to: 3, resource: 0, pct: 50 });
    w.step();
    let ts = w.team_shares();
    assert_eq!((ts.pct_of(0, 1, 0), ts.pct_of(0, 3, 0)), (70, 30), "clamped to the headroom");
    assert_eq!(ts.total_out(0, 0), 100);
    assert_eq!(w.share_headroom(0, 1, 0), 70);
    // Back to 0 removes the pair.
    w.issue(0, Command::SetShare { to: 1, resource: 0, pct: 0 });
    w.issue(0, Command::SetShare { to: 3, resource: 0, pct: 0 });
    w.step();
    assert!(w.team_shares().pct.is_empty());
    assert_eq!(w.team_shares().log.iter().filter(|c| c.kind == ShareChangeKind::Set).count(), 4);
}

#[test]
fn a_full_receiver_leaves_the_share_with_the_giver() {
    let mut plain = world();
    let mut shared = world();
    for w in [&mut plain, &mut shared] {
        let mut eco = vec![[1_337, 20_011, 1_000_000_000, 1_000_000_000, 100]; 4];
        eco[1] = [701, 9_999, 0, 0, 100]; // army 1 has only its commander's storage
        w.set_mission_eco(eco);
        w.step();
        let cap = w.army(1).unwrap().mass_cap;
        w.armies_mut()[1].mass = cap;
    }
    shared.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 50 });
    for _ in 0..20 {
        plain.step();
        shared.step();
    }
    assert!(shared.army(1).unwrap().mass >= shared.army(1).unwrap().mass_cap - 1, "receiver stays full");
    assert_eq!(shared.team_shares().totals(0, 0).0, 0, "nothing fitted, nothing was sent");
    assert_eq!(stocks(&shared), stocks(&plain), "the giver kept its production");
}

#[test]
fn chains_pass_on_own_production_only() {
    let mut w = world();
    w.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 100 });
    w.issue(1, Command::SetShare { to: 3, resource: SHARE_MASS, pct: 100 });
    w.issue(3, Command::SetShare { to: 0, resource: SHARE_MASS, pct: 100 });
    for _ in 0..30 {
        w.step();
        let ts = w.team_shares();
        for (f, t) in [(0, 1), (1, 3), (3, 0)] {
            assert_eq!(ts.flow_of(f, t, 0), ts.gross_of(f, 0), "{f}->{t}: own gross only, no loop");
        }
    }
}

#[test]
fn limited_room_is_split_by_wanted_flow_not_by_army_order() {
    // Armies 0 and 3 both give 100 % of mass to army 1, which has room for less than either
    // wants: each delivers in proportion to its wanted flow, the rest stays with it.
    let mut w = world();
    let mut eco = vec![[1_000, 1_000, 1_000_000_000, 1_000_000_000, 100]; 4];
    eco[1] = [0, 0, 0, 0, 100];
    w.set_mission_eco(eco);
    w.step();
    w.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 100 });
    w.issue(3, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 100 });
    w.step();
    for _ in 0..3 {
        let cap = w.army(1).unwrap().mass_cap;
        w.armies_mut()[1].mass = cap - 700; // room 700 < 2 × 1 000 (+ commander output)
        w.step();
        let ts = w.team_shares();
        let (a, b) = (ts.flow_of(0, 1, 0), ts.flow_of(3, 1, 0));
        assert!(a > 0 && a + b <= 700, "{a} + {b}");
        assert_eq!(ts.gross_of(0, 0) == ts.gross_of(3, 0), a == b, "equal wants deliver equally");
    }
}

#[test]
fn shares_with_a_defeated_ally_are_cleared_and_logged() {
    let mut w = world();
    w.issue(0, Command::SetShare { to: 1, resource: SHARE_ENERGY, pct: 25 });
    w.issue(1, Command::SetShare { to: 0, resource: SHARE_MASS, pct: 25 });
    w.step();
    assert_eq!(w.team_shares().pct.len(), 2);
    w.armies_mut()[1].defeated = true;
    w.step();
    let ts = w.team_shares();
    assert!(ts.pct.is_empty(), "{:?}", ts.pct);
    assert_eq!(ts.log.iter().filter(|c| c.kind == ShareChangeKind::Cleared && c.pct == 0).count(), 2);
    assert!(ts.flow.is_empty());
}

#[test]
fn no_share_hashes_and_plays_like_never_sharing() {
    let mut plain = world();
    let mut toggled = world();
    // Set and cleared within one tick: no flow, nothing in the hash.
    toggled.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 40 });
    toggled.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 0 });
    for _ in 0..50 {
        plain.step();
        toggled.step();
    }
    assert_eq!(plain.state_hash(), toggled.state_hash());
    // A live share is part of the hash.
    toggled.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 0 });
    toggled.issue(1, Command::SetShare { to: 0, resource: SHARE_MASS, pct: 1 });
    plain.step();
    toggled.step();
    assert_ne!(plain.state_hash(), toggled.state_hash());
}

#[test]
fn stores_never_go_negative_under_heavy_spending() {
    // Commanders building with every share at its maximum: no army ever goes into debt.
    let mut w = world();
    w.set_mission_eco(vec![[50, 500, 1_000_000_000, 1_000_000_000, 100]; 4]);
    for (f, t) in [(0, 1), (1, 3), (3, 0)] {
        w.issue(f, Command::SetShare { to: t, resource: SHARE_MASS, pct: 100 });
        w.issue(f, Command::SetShare { to: t, resource: SHARE_ENERGY, pct: 100 });
    }
    for a in [0u8, 1, 3] {
        let acu = w.commander_of(a).unwrap().id;
        let p = w.army(a).unwrap().start;
        w.issue(a, Command::Build { builder: acu, unit_type: "RF".into(), x: p.0 + 12 * SCALE, y: p.1, queue: false });
    }
    for _ in 0..400 {
        w.step();
        assert!(w.armies().iter().all(|a| a.mass >= 0 && a.energy >= 0));
    }
}

/// The end-of-match score rows report each army's given / received totals (whole units),
/// straight from the sim's counters, and flag only the armies that shared.
#[test]
fn score_rows_report_given_and_received() {
    let mut w = world();
    w.issue(0, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 50 });
    w.issue(3, Command::SetShare { to: 0, resource: SHARE_ENERGY, pct: 20 });
    for _ in 0..200 {
        w.step();
    }
    let rows = crate::stats::ScoreSampler::default().rows(&w);
    let ts = w.team_shares();
    for r in &rows {
        let (gm, rm) = ts.totals(r.army, SHARE_MASS);
        let (ge, re) = ts.totals(r.army, SHARE_ENERGY);
        assert_eq!(r.shared_given, [gm / SCALE, ge / SCALE]);
        assert_eq!(r.shared_received, [rm / SCALE, re / SCALE]);
    }
    assert!(rows[0].shared_given[0] > 0 && rows[0].shared_received[1] > 0);
    assert!(rows[1].shared_received[0] > 0 && rows[3].shared_given[1] > 0);
    assert!(!rows[2].shared_any(), "the enemy neither gave nor received");
    // Conservation over the whole match.
    let sum = |f: fn(&crate::stats::ScoreRow) -> [i64; 2]| rows.iter().map(|r| f(r)[0] + f(r)[1]).sum::<i64>();
    let (gm, rm) = (ts.given.iter().map(|g| g[0]).sum::<i64>(), ts.received.iter().map(|g| g[0]).sum::<i64>());
    assert_eq!(gm, rm);
    assert!(sum(|r| r.shared_given) > 0 && sum(|r| r.shared_received) > 0);
}

// ---------------------------------------------------------------------------
// Phase 260: one-off gifts and asks.
// ---------------------------------------------------------------------------

use super::team_share::AskChangeKind;

#[test]
fn a_gift_moves_stored_resources_now_and_conserves_them() {
    let mut plain = world();
    let mut gifted = world();
    for w in [&mut plain, &mut gifted] {
        for _ in 0..20 {
            w.step();
        }
    }
    let before = stocks(&gifted);
    gifted.issue(0, Command::Gift { to: 1, mass: 5_000, energy: 70_000 });
    plain.step();
    gifted.step();
    let (p, g) = (stocks(&plain), stocks(&gifted));
    assert_eq!((p[0].0 - g[0].0, p[0].1 - g[0].1), (5_000, 70_000), "the giver lost exactly the gift");
    assert_eq!((g[1].0 - p[1].0, g[1].1 - p[1].1), (5_000, 70_000), "the ally got exactly the gift");
    assert_eq!((p[3], p[2]), (g[3], g[2]), "nobody else changed");
    let ts = gifted.team_shares();
    assert_eq!(ts.gifts.len(), 1);
    assert_eq!(ts.gifts[0].amount, [5_000, 70_000]);
    assert_eq!((ts.totals(0, 0).0, ts.totals(1, 1).1), (5_000, 70_000), "gifts count as given / received");
    // More than is stored: clamped to the stock.
    let stock0 = gifted.army(0).unwrap().mass;
    assert!(stock0 > 0 && before[0].0 > 0);
    gifted.issue(0, Command::Gift { to: 3, mass: i64::MAX / 4, energy: 0 });
    gifted.step();
    assert_eq!(gifted.team_shares().gifts[1].amount[0], stock0, "everything stored, nothing more");
    assert!(gifted.army(0).unwrap().mass >= 0);
}

#[test]
fn invalid_gifts_are_rejected_and_a_full_ally_keeps_nothing_extra() {
    let mut w = world();
    for _ in 0..10 {
        w.step();
    }
    let rejected0 = w.commands_rejected;
    for cmd in [
        Command::Gift { to: 2, mass: 100, energy: 0 },  // enemy
        Command::Gift { to: 0, mass: 100, energy: 0 },  // itself
        Command::Gift { to: 9, mass: 100, energy: 0 },  // no such army
        Command::Gift { to: 1, mass: -100, energy: 0 }, // negative
        Command::Gift { to: 1, mass: 0, energy: 0 },    // nothing
    ] {
        w.issue(0, cmd);
    }
    w.step();
    assert_eq!(w.commands_rejected - rejected0, 5);
    assert!(w.team_shares().gifts.is_empty());
    // The receiver has room for 300 only: 300 move, the rest stays with the giver.
    let cap = w.army(1).unwrap().mass_cap;
    w.armies_mut()[1].mass = cap - 300;
    let m0 = w.army(0).unwrap().mass;
    w.apply_gift(0, 1, [1_000, 0]);
    assert_eq!(w.army(1).unwrap().mass, cap);
    assert_eq!(w.army(0).unwrap().mass, m0 - 300);
}

#[test]
fn an_ask_is_answered_by_gifts_and_shares_and_hashed_only_while_open() {
    let mut plain = world();
    let mut asked = world();
    for w in [&mut plain, &mut asked] {
        for _ in 0..10 {
            w.step();
        }
    }
    asked.issue(1, Command::Ask { resource: SHARE_MASS, amount: 8_000 });
    plain.step();
    asked.step();
    let a = *asked.team_shares().ask_of(1, SHARE_MASS).expect("open");
    assert_eq!((a.amount, a.got), (8_000, 0));
    assert_ne!(plain.state_hash(), asked.state_hash(), "an open ask is part of the state");
    // A gift of 5 000 and a share flow fill it; then it closes as answered.
    asked.issue(0, Command::Gift { to: 1, mass: 5_000, energy: 0 });
    asked.issue(3, Command::SetShare { to: 1, resource: SHARE_MASS, pct: 100 });
    let mut closed = false;
    for _ in 0..40 {
        asked.step();
        if asked.team_shares().ask_of(1, SHARE_MASS).is_none() {
            closed = true;
            break;
        }
        assert!(asked.team_shares().ask_of(1, SHARE_MASS).unwrap().got >= 5_000);
    }
    assert!(closed);
    let log = &asked.team_shares().ask_log;
    assert_eq!(log.iter().map(|c| c.kind).collect::<Vec<_>>(), vec![AskChangeKind::Open, AskChangeKind::Answered]);
    assert!(log[1].amount >= 8_000);
    // Withdraw, reject, clear on defeat.
    let rejected0 = asked.commands_rejected;
    asked.issue(2, Command::Ask { resource: SHARE_MASS, amount: 1_000 }); // army 2 has no ally
    asked.issue(0, Command::Ask { resource: 2, amount: 1_000 });
    asked.issue(0, Command::Ask { resource: SHARE_ENERGY, amount: -1 });
    asked.step();
    assert_eq!(asked.commands_rejected - rejected0, 3);
    asked.issue(0, Command::Ask { resource: SHARE_ENERGY, amount: 2_000 });
    asked.issue(3, Command::Ask { resource: SHARE_MASS, amount: 2_000 });
    asked.step();
    asked.issue(0, Command::Ask { resource: SHARE_ENERGY, amount: 0 });
    asked.armies_mut()[3].defeated = true;
    asked.step();
    let ts = asked.team_shares();
    assert!(ts.asks.is_empty(), "{:?}", ts.asks);
    let tail: Vec<_> = ts.ask_log.iter().rev().take(2).map(|c| c.kind).collect();
    assert!(tail.contains(&AskChangeKind::Withdrawn) && tail.contains(&AskChangeKind::Cleared), "{tail:?}");
}

#[test]
fn a_withdrawn_ask_leaves_the_game_as_if_never_asked() {
    let mut plain = world();
    let mut toggled = world();
    toggled.issue(0, Command::Ask { resource: SHARE_ENERGY, amount: 4_000 });
    toggled.issue(0, Command::Ask { resource: SHARE_ENERGY, amount: 0 });
    for _ in 0..30 {
        plain.step();
        toggled.step();
    }
    assert_eq!(plain.state_hash(), toggled.state_hash());
}
