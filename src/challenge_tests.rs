//! Phase 104 tests: challenge DSL lines, medals and progress, replay v9 session header,
//! achievement definitions and ledger, and the exit checks — every built-in challenge's scripted
//! solution reaches gold with a verifying replay (FA data), and achievements recomputed from
//! replays match the live counters (synthetic data, 1 thread and 4 threads).

use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::achievements::{self as ach, GameFacts, Ledger, Tracker};
use crate::jobs::WorkerPool;
use crate::mission::{ArmyStat, Cmp, Cond};
use crate::pathfinding::PathGrid;
use crate::replay::ReplayRecorder;
use crate::skirmish::{ArmySetup, GameOptions};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const U: i64 = SCALE;
const MAP_ID: &str = "CHAL_SYNTH";

/// Flat 512 × 512 synthetic map with four corner starts and mass around them.
fn synth_map() -> MapContext {
    let mut m = crate::mission::test_map_context(MAP_ID);
    m.size = (512 * U, 512 * U);
    m.grid = PathGrid::new(128, 128, 4 * U);
    m.naval_grid = PathGrid::new(128, 128, 4 * U);
    m.amphib_grid = PathGrid::new(128, 128, 4 * U);
    m.scmap.map_width = 512.0;
    m.scmap.map_height = 512.0;
    let corners = [(60i64, 60i64), (450, 450), (60, 450), (450, 60)];
    m.starts = corners.iter().enumerate().map(|(i, &(x, z))| (format!("ARMY_{}", i + 1), (x * U, z * U))).collect();
    let mut mass = Vec::new();
    for (bx, by) in corners {
        for (dx, dy) in [(-18i64, -10i64), (18, -10), (-12, 20), (14, 22), (30, 0), (-30, 4)] {
            mass.push(((bx + dx).clamp(4, 508) * U, (by + dy).clamp(4, 508) * U));
        }
    }
    m.mass_points = mass;
    m
}

fn synth_catalog() -> Catalog {
    Catalog::from_roots_with_mods(Path::new("/nonexistent"), crate::faction::tests::synthetic_fa_roots(), &[]).unwrap()
}

const SYNTH_CHALLENGE: &str = "\
mission \"Synthetic Duel\"
map CHAL_SYNTH
victory sandbox
challenge synth_duel micro
briefing \"Destroy the enemy Commander.\"
score time
medal bronze 30:00
medal silver 20:00
medal gold 10:00
army 0 faction uef human
army 1 faction cybran ai none
when dead commander 1 do win 0
when dead commander 0 do lose 0
";

// ---------------------------------------------------------------------------
// DSL
// ---------------------------------------------------------------------------

#[test]
fn builtin_challenges_parse_with_distinct_ids_categories_and_factions() {
    let all = builtin();
    assert_eq!(all.len(), 18);
    let ids: std::collections::BTreeSet<&str> = all.iter().map(|c| c.id()).collect();
    assert_eq!(ids.len(), 18, "ids are unique");
    let cats: std::collections::BTreeSet<&str> = all.iter().map(|c| c.category()).collect();
    for c in ["defence", "eco", "build", "micro", "air", "reclaim", "naval", "experimental", "tutorial"] {
        assert!(cats.contains(c), "category {c} covered");
    }
    let factions: std::collections::BTreeSet<&str> = all.iter().map(|c| c.faction()).collect();
    assert_eq!(factions.len(), 7, "all four FA + three original factions: {factions:?}");
    for c in &all {
        assert!(!c.summary().is_empty() && !c.title().is_empty(), "{}", c.id());
        assert!(crate::challenge_solutions::solver(c.id()).is_some(), "{} has a solution", c.id());
        assert!(c.mission.objectives.iter().any(|o| o.primary), "{} has an objective", c.id());
        for t in MedalTier::ALL {
            assert!(c.threshold_text(t).starts_with(if c.metric().lower_is_better() { "<=" } else { ">=" }));
        }
        assert_eq!(find(c.id()).map(|f| f.mission.source), Some(c.mission.source.clone()));
    }
}

#[test]
fn challenge_lines_are_validated_with_line_numbers() {
    let m = Mission::parse(SYNTH_CHALLENGE).unwrap();
    let d = m.challenge.unwrap();
    assert_eq!((d.id.as_str(), d.category.as_str(), d.metric), ("synth_duel", "micro", ScoreMetric::Time));
    assert_eq!(d.medals, [1800, 1200, 600]);
    let bad = |from: &str, to: &str| Mission::parse(&SYNTH_CHALLENGE.replace(from, to)).unwrap_err();
    assert!(bad("challenge synth_duel micro", "challenge synth_duel cooking").contains("category"));
    assert!(bad("challenge synth_duel micro", "challenge Synth micro").contains("lower-case"));
    assert!(bad("score time", "score style").contains("line 6"));
    assert!(bad("medal gold 10:00", "medal gold 25:00").contains("harder"));
    assert!(bad("medal silver 20:00\n", "").contains("medal silver"));
    assert!(bad("challenge synth_duel micro\n", "").contains("challenge ID CATEGORY"));
    // Not a challenge: no lines at all.
    let plain = Mission::parse(crate::mission::TUTORIAL).unwrap();
    assert!(plain.challenge.is_none());
    assert!(Challenge::from_source(crate::mission::TUTORIAL).is_err());
}

#[test]
fn army_stat_conditions_parse_and_test_the_army() {
    let src = SYNTH_CHALLENGE.replace(
        "when dead commander 1 do win 0",
        "when income 0 mass >= 1 and stored 0 energy > 0 and kills 0 >= 0 and lost 0 == 0 and built 0 < 5 do win 0",
    );
    let m = Mission::parse(&src).unwrap();
    let Cond::All(parts) = &m.triggers[0].cond else { panic!("{:?}", m.triggers[0].cond) };
    assert_eq!(parts[0], Cond::Stat { army: 0, stat: ArmyStat::MassIncome, cmp: Cmp::Ge, n: 1 });
    assert_eq!(parts[1], Cond::Stat { army: 0, stat: ArmyStat::Energy, cmp: Cmp::Gt, n: 0 });
    assert!(matches!(parts[4], Cond::Stat { stat: ArmyStat::Built, cmp: Cmp::Lt, n: 5, .. }));
    assert!(Mission::parse(&SYNTH_CHALLENGE.replace("dead commander 1", "income 0 gold >= 3")).is_err());
    assert!(Mission::parse(&SYNTH_CHALLENGE.replace("dead commander 1", "kills 0 >= 3 4")).is_err());
    // The Commander's income makes it true after the first step; the mission then wins.
    let map = synth_map();
    let mut w = crate::mission::build_world(&m, synth_catalog(), &map, 1).unwrap();
    assert_eq!(ArmyStat::Lost.value(&w, 0), 0);
    for _ in 0..20 {
        w.step();
    }
    assert!(ArmyStat::MassIncome.value(&w, 0) >= 1);
    assert_eq!(w.result(), Some(GameResult::Victory(0)));
}

#[test]
fn medals_need_a_win_and_follow_the_metric_direction() {
    let ch = Challenge::from_source(SYNTH_CHALLENGE).unwrap();
    assert_eq!(ch.medal_for(false, 1), None);
    assert_eq!(ch.medal_for(true, 600), Some(MedalTier::Gold));
    assert_eq!(ch.medal_for(true, 601), Some(MedalTier::Silver));
    assert_eq!(ch.medal_for(true, 1800), Some(MedalTier::Bronze));
    assert_eq!(ch.medal_for(true, 1801), None);
    let kills = Challenge::from_source(
        &SYNTH_CHALLENGE
            .replace("score time", "score kills")
            .replace("bronze 30:00", "bronze 5")
            .replace("silver 20:00", "silver 10")
            .replace("gold 10:00", "gold 20"),
    )
    .unwrap();
    assert_eq!(kills.medal_for(true, 25), Some(MedalTier::Gold));
    assert_eq!(kills.medal_for(true, 9), Some(MedalTier::Bronze));
    assert_eq!(kills.threshold_text(MedalTier::Silver), ">= 10 kills");
    assert_eq!(ch.threshold_text(MedalTier::Gold), "<= 10:00");
}

#[test]
fn progress_keeps_the_best_medal_and_score_per_challenge() {
    let ch = Challenge::from_source(SYNTH_CHALLENGE).unwrap();
    let mut p = Progress::default();
    assert!(!p.record(&ch, false, 100));
    assert!(p.record(&ch, true, 1500));
    assert_eq!(p.best("synth_duel").unwrap().medal, Some(MedalTier::Bronze));
    assert!(p.record(&ch, true, 500));
    assert!(!p.record(&ch, true, 900), "a slower win improves nothing");
    let b = p.best("synth_duel").unwrap().clone();
    assert_eq!((b.medal, b.score, b.attempts, b.wins), (Some(MedalTier::Gold), Some(500), 4, 3));
    let back = Progress::parse(&p.to_text());
    assert_eq!(back, p);
    assert_eq!(back.count_at_least(MedalTier::Gold), 1);
    // Tolerant parse.
    let junk = Progress::parse("[x]\nmedal = platinum\nscore = abc\nattempts = 2\nnoise\n");
    assert_eq!(junk.best("x").unwrap(), &Best { attempts: 2, ..Best::default() });
    assert_eq!(profile_file_stem("Ash / Birch"), "Ash___Birch");
    assert_eq!(profile_file_stem("  "), "player");
}

#[test]
fn replay_v9_carries_session_and_perspective_and_old_headers_default() {
    let setups =
        (0..2).map(|i| ArmySetup { name: format!("A{i}"), faction: 0, start: (0, 0), team: i }).collect::<Vec<_>>();
    let mut rec = ReplayRecorder::new("X", 1, setups);
    rec.set_session(SessionKind::Challenge, Some(1));
    let r = rec.finish(10, 7);
    let bytes = r.to_bytes();
    let back = Replay::from_bytes(&bytes).unwrap();
    assert_eq!((back.header.session, back.header.perspective), (SessionKind::Challenge, Some(1)));
    // A v8 file (no session bytes) still reads, as Unknown / no perspective.
    let mut v8 = r.clone();
    v8.header.session = SessionKind::Unknown;
    v8.header.perspective = None;
    let mut b8 = v8.to_bytes();
    b8[8..12].copy_from_slice(&8u32.to_le_bytes());
    // Header v11 stream carries the economy-rank option byte right after the share
    // condition; a v8 file does not (offset: magic + version + map + seed + setups
    // + victory + cap + share).
    let eco_pos = 8 + 4 + 5 + 8 + 4 + 2 * (4 + 2 + 4 + 8 + 8 + 1) + 1 + 4 + 1;
    // Header v12 adds the two income-multiplier bytes after it (Phase 277).
    b8.drain(eco_pos..eco_pos + 3);
    // Header v10 stream ends: session + perspective + nemesis count before
    // the command count; a v8 file has none of the three (6 bytes here).
    let pos = b8.len() - (4 + 4 + 8 + 8) - 6;
    b8.drain(pos..pos + 6);
    let back8 = Replay::from_bytes(&b8).unwrap();
    assert_eq!((back8.header.session, back8.header.perspective), (SessionKind::Unknown, None));
    assert!(back8.header.nemesis.is_empty());
    // Out-of-range perspective / unknown kind are refused.
    let mut bad = bytes.clone();
    let p = bad.len() - (4 + 4 + 8 + 8) - 4 - 1; // perspective byte (nemesis count follows it)
    bad[p] = 5;
    assert!(Replay::from_bytes(&bad).unwrap_err().contains("perspective"));
    bad[p - 1] = 9;
    assert!(Replay::from_bytes(&bad).is_err());
    assert_eq!(SessionKind::for_mission(Some(SYNTH_CHALLENGE)), SessionKind::Challenge);
    assert_eq!(SessionKind::for_mission(Some(crate::mission::TUTORIAL)), SessionKind::Campaign);
    assert_eq!(SessionKind::for_mission(None), SessionKind::Skirmish);
}

// ---------------------------------------------------------------------------
// Achievement definitions and ledger
// ---------------------------------------------------------------------------

#[test]
fn builtin_achievements_parse_span_every_kind_and_map_to_steam_names() {
    let defs = ach::definitions();
    assert!(defs.len() >= 30, "{}", defs.len());
    let mut steam: Vec<String> = defs.iter().map(|d| d.steam_name()).collect();
    steam.sort();
    steam.dedup();
    assert_eq!(steam.len(), defs.len(), "steam names are 1:1");
    for k in [SessionKind::Challenge, SessionKind::Campaign, SessionKind::Skirmish, SessionKind::Multiplayer] {
        assert!(defs.iter().filter(|d| d.kinds.contains(&k)).count() >= 5, "{k:?}");
    }
    assert!(defs.iter().filter(|d| d.kinds.is_empty()).count() >= 8, "lifetime stats");
    assert!(defs.iter().all(|d| d.steam_name().starts_with("ACH_") && !d.name.is_empty()));
}

#[test]
fn achievement_files_report_errors_by_line() {
    let e = |t: &str| ach::parse_defs(t).unwrap_err();
    assert!(e("achievement a \"A\" \"d\" sum gold >= 1").contains("unknown statistic"));
    assert!(e("\nachievement a \"A\" \"d\" kind arena games >= 1").contains("line 2"));
    assert!(e("achievement a \"A\" \"d\" games > 1").contains(">= N"));
    assert!(e("achievement a \"A\" \"d\" games >= 0").contains(">= 1"));
    assert!(e("achievement a \"A\" \"d\" games >= 1\nachievement a \"B\" \"d\" games >= 1").contains("duplicate"));
    assert!(e("achievement A \"A\" \"d\" games >= 1").contains("bad id"));
    assert!(e("achievement a \"A\" \"d\" distinct colour >= 1").contains("unknown field"));
    assert!(e("trophy a").contains("unknown statement"));
    let d = ach::parse_defs(
        "achievement a \"A\" \"d\" kind skirmish,campaign if won == 1 and seconds < 600 best kills >= 3",
    )
    .unwrap();
    assert_eq!(d[0].kinds, [SessionKind::Skirmish, SessionKind::Campaign]);
    assert_eq!(d[0].when.len(), 2);
    assert_eq!(d[0].aggregate, ach::Aggregate::Best("kills".into()));
}

fn facts(kind: SessionKind, key: &str, faction: &str, stats: &[(&str, i64)]) -> GameFacts {
    GameFacts {
        kind,
        key: key.into(),
        map: format!("MAP_{key}"),
        faction: faction.into(),
        stats: stats.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
    }
}

#[test]
fn ledger_counts_each_replay_once_unlocks_and_roundtrips() {
    let defs = ach::definitions();
    let mut l = Ledger::default();
    let g1 = facts(
        SessionKind::Skirmish,
        "SCMP_001",
        "uef",
        &[("finished", 1), ("won", 1), ("kills", 40), ("seconds", 500)],
    );
    let new = l.record("aa", g1.clone(), &defs);
    for id in ["skirmish_win", "first_blood", "skirmish_blitz"] {
        assert!(new.contains(&id.to_string()), "{id} in {new:?}");
    }
    assert!(l.record("aa", g1, &defs).is_empty(), "the same replay counts once");
    let g2 = facts(SessionKind::Skirmish, "SCMP_002", "aeon", &[("won", 1), ("kills", 70)]);
    let new2 = l.record("bb", g2, &defs);
    assert_eq!(new2, ["kills_100"]);
    let p = ach::progress(&defs, &l.facts());
    let get = |id: &str| p.iter().find(|x| x.id == id).unwrap().clone();
    assert_eq!((get("skirmish_factions").value, get("skirmish_maps").value), (2, 2));
    assert_eq!(get("kills_1000").permille(), 110);
    let back = Ledger::parse(&l.to_text());
    assert_eq!(back, l);
    assert_eq!(Ledger::parse("game x kind=bogus won=1 nonsense=3\ngarbage\n").games.len(), 1);
}

// ---------------------------------------------------------------------------
// Exit: live counters == replay recompute (synthetic data, no FA install needed)
// ---------------------------------------------------------------------------

struct LiveGame {
    replay: Replay,
    facts: GameFacts,
    hash: u64,
}

/// Plays `w` with the given AIs, recording a replay and tracking army `me` live.
fn play_live(mut w: Skirmish, kind: SessionKind, me: ArmyId, mut ais: Vec<ScriptedAi>, cap: u64) -> LiveGame {
    let mut rec = ReplayRecorder::for_world(MAP_ID, &w);
    rec.set_session(kind, Some(me));
    let mut t = Tracker::new(me, kind);
    t.observe(&w);
    while w.tick() < cap && w.result().is_none() {
        let tick = w.tick();
        for ai in &mut ais {
            for c in ai.decide(&w) {
                rec.record(tick, ai.army, &c);
                t.command(ai.army, &c);
                w.issue(ai.army, c);
            }
        }
        w.step();
        rec.maybe_checkpoint(w.tick(), w.state_hash());
        t.observe(&w);
    }
    LiveGame { replay: rec.finish(w.tick(), w.state_hash()), facts: t.finish(&w, MAP_ID), hash: w.state_hash() }
}

fn skirmish_world(armies: &[(usize, usize, u8)], seed: u64, threads: usize) -> Skirmish {
    let map = synth_map();
    let setups = armies
        .iter()
        .map(|&(spot, faction, team)| ArmySetup {
            name: map.starts[spot].0.clone(),
            faction,
            start: map.starts[spot].1,
            team,
        })
        .collect();
    let mut w =
        crate::game_mode::build_world(synth_catalog(), &map, setups, seed, GameOptions::default(), None).unwrap();
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    w
}

fn mission_world(src: &str, threads: usize) -> (Skirmish, Vec<ScriptedAi>) {
    let m = Mission::parse(src).unwrap();
    let mut w = crate::mission::build_world(&m, synth_catalog(), &synth_map(), 5).unwrap();
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    // The human army is played by a hard AI; army 1 by a normal one.
    let ais =
        vec![ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Normal)];
    (w, ais)
}

fn live_games(threads: usize) -> Vec<LiveGame> {
    let hard = |a: ArmyId| ScriptedAi::with_difficulty(a, Difficulty::Hard);
    let campaign = SYNTH_CHALLENGE
        .lines()
        .filter(|l| !l.starts_with("challenge") && !l.starts_with("score") && !l.starts_with("medal"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\ndifficulty hard\n";
    let (cw, cais) = mission_world(SYNTH_CHALLENGE, threads);
    let (mw, mais) = mission_world(&campaign, threads);
    vec![
        play_live(
            skirmish_world(&[(0, 0, 0), (1, 2, 1)], 11, threads),
            SessionKind::Skirmish,
            0,
            vec![hard(0), hard(1)],
            9_500,
        ),
        play_live(
            skirmish_world(&[(0, 1, 0), (2, 3, 0), (1, 0, 1), (3, 2, 1)], 12, threads),
            SessionKind::Multiplayer,
            2,
            vec![hard(0), hard(1), hard(2), hard(3)],
            4_000,
        ),
        play_live(cw, SessionKind::Challenge, 0, cais, 9_000),
        play_live(mw, SessionKind::Campaign, 0, mais, 3_000),
    ]
}

#[test]
fn phase104_exit_achievements_recomputed_from_replays_match_live_counters() {
    let defs = ach::definitions();
    let map = synth_map();
    let live = live_games(1);
    let mut live_ledger = Ledger::default();
    for g in &live {
        live_ledger.record(&ach::replay_digest(&g.replay), g.facts.clone(), &defs);
    }
    assert_eq!(live_ledger.games.len(), 4);
    // What the live game writes to disk reads back as the same games (keys with spaces too).
    assert_eq!(Ledger::parse(&live_ledger.to_text()), live_ledger);
    assert_eq!(live[3].facts.key, "Synthetic_Duel");
    // The games produced real counters (not an all-zero comparison).
    let total = |s: &str| live.iter().map(|g| g.facts.stat(s)).sum::<i64>();
    assert!(total("kills") > 0 && total("commands") > 100 && total("built") > 10, "{:?}", live[0].facts);
    assert_eq!(
        live.iter().map(|g| g.facts.kind).collect::<Vec<_>>(),
        [SessionKind::Skirmish, SessionKind::Multiplayer, SessionKind::Challenge, SessionKind::Campaign]
    );
    assert_eq!(live[2].facts.key, "synth_duel");
    assert_eq!(live[3].facts.stat("difficulty"), 3);
    for threads in [1usize, 4] {
        let pool = (threads > 1).then(|| Arc::new(WorkerPool::new(threads)));
        let mut re = Ledger::default();
        for g in &live {
            // Through the file codec, as `farust achievements recompute` reads them.
            let rep = Replay::from_bytes(&g.replay.to_bytes()).unwrap();
            let f = ach::facts_from_replay(&rep, synth_catalog(), &map, None, pool.clone()).unwrap();
            assert_eq!(f, g.facts, "{threads} thread(s): {:?}", g.facts.kind);
            re.record(&ach::replay_digest(&rep), f, &defs);
        }
        assert_eq!(re, live_ledger, "{threads} thread(s)");
        assert_eq!(ach::progress(&defs, &re.facts()), ach::progress(&defs, &live_ledger.facts()));
    }
    // A live run on four sim threads is the same game.
    let live4 = live_games(4);
    for (a, b) in live.iter().zip(&live4) {
        assert_eq!((a.hash, &a.facts), (b.hash, &b.facts));
    }
}

#[test]
fn tampered_and_other_rules_replays_are_refused() {
    let map = synth_map();
    let g = play_live(
        skirmish_world(&[(0, 0, 0), (1, 2, 1)], 3, 1),
        SessionKind::Skirmish,
        0,
        vec![ScriptedAi::with_difficulty(0, Difficulty::Hard), ScriptedAi::with_difficulty(1, Difficulty::Hard)],
        1_500,
    );
    assert!(ach::facts_from_replay(&g.replay, synth_catalog(), &map, None, None).is_ok());
    // A command dropped: the checkpoints no longer match.
    let mut t = g.replay.clone();
    let i = t.commands.iter().position(|c| c.army == 0 && matches!(c.command, Command::Build { .. })).unwrap();
    t.commands.remove(i);
    let e = ach::facts_from_replay(&t, synth_catalog(), &map, None, None).unwrap_err();
    assert!(e.contains("desync") || e.contains("mismatch"), "{e}");
    // A forged final hash.
    let mut f = g.replay.clone();
    f.final_hash ^= 1;
    assert!(ach::facts_from_replay(&f, synth_catalog(), &map, None, None).unwrap_err().contains("mismatch"));
    // Older sim rules: refused with the Phase 96 legacy explanation.
    let mut old = g.replay.clone();
    old.header.rules = crate::skirmish::RULES_VERSION - 1;
    let e = ach::facts_from_replay(&old, synth_catalog(), &map, None, None).unwrap_err();
    assert!(e.contains("legacy"), "{e}");
    // No perspective: an explicit army is needed.
    let mut anon = g.replay.clone();
    anon.header.perspective = None;
    assert!(ach::facts_from_replay(&anon, synth_catalog(), &map, None, None).unwrap_err().contains("--army"));
    assert!(ach::facts_from_replay(&anon, synth_catalog(), &map, Some(1), None).is_ok());
    assert!(ach::facts_from_replay(&anon, synth_catalog(), &map, Some(7), None).is_err());
}

#[test]
fn challenge_runs_verify_and_score_from_the_replay_on_synthetic_data() {
    let ch = Challenge::from_source(SYNTH_CHALLENGE).unwrap();
    let map = synth_map();
    let r = run(&ch, synth_catalog(), &map, &Player::Ai("hard".into()), 1, 12_000, &mut |_| {}).unwrap();
    assert_eq!(r.replay.header.session, SessionKind::Challenge);
    assert_eq!(r.replay.header.perspective, Some(0));
    let (_, won, s, m) = verify_replay(&r.replay, synth_catalog(), &map).unwrap();
    assert_eq!((won, s, m), (r.won, r.score, r.medal));
    let idle = run(&ch, synth_catalog(), &map, &Player::Idle, 1, 600, &mut |_| {}).unwrap();
    assert!(!idle.won && idle.medal.is_none());
    assert!(run(&ch, synth_catalog(), &map, &Player::Solution, 1, 10, &mut |_| {}).is_err(), "no solution for synth");
    let tr = ch.tracker(&idle.world);
    assert_eq!((tr.score, tr.finished, tr.medal), (60, false, None));
    assert_eq!(tr.on_track, Some(MedalTier::Gold));
}

// ---------------------------------------------------------------------------
// Exit: every built-in challenge's scripted solution reaches gold (FA data)
// ---------------------------------------------------------------------------

#[test]
fn phase104_exit_every_solution_reaches_gold() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        eprintln!("skipping phase104_exit_every_solution_reaches_gold: no FA install (set FA_PATH)");
        return;
    }
    let defs = ach::definitions();
    let mut live = Ledger::default();
    let mut re = Ledger::default();
    for ch in builtin() {
        let (catalog, map) = load_data(&ch, &game_dir).unwrap();
        let mut t = Tracker::new(ch.human(), SessionKind::Challenge);
        let r =
            run(&ch, catalog.clone(), &map, &Player::Solution, 1, MAX_CHALLENGE_TICKS, &mut |w| t.observe(w)).unwrap();
        for c in &r.replay.commands {
            t.command(c.army, &c.command);
        }
        assert_eq!(r.medal, Some(MedalTier::Gold), "{}: score {}", ch.id(), format_score(ch.metric(), r.score));
        let rep = Replay::from_bytes(&r.replay.to_bytes()).unwrap();
        let (_, won, s, m) = verify_replay(&rep, catalog.clone(), &map).unwrap();
        assert_eq!((won, s, m), (true, r.score, Some(MedalTier::Gold)), "{}", ch.id());
        let facts = t.finish(&r.world, &map.map_id);
        assert_eq!(facts.stat("medal"), 3);
        live.record(&ach::replay_digest(&rep), facts.clone(), &defs);
        let pool = Some(Arc::new(WorkerPool::new(4)));
        let f4 = ach::facts_from_replay(&rep, catalog.clone(), &map, None, pool).unwrap();
        assert_eq!(f4, facts, "{}: recomputed on 4 threads", ch.id());
        re.record(&ach::replay_digest(&rep), f4, &defs);
        let r4 = run(&ch, catalog, &map, &Player::Solution, 4, MAX_CHALLENGE_TICKS, &mut |_| {}).unwrap();
        assert_eq!((r4.world.tick(), r4.world.state_hash()), (r.world.tick(), r.world.state_hash()), "{}", ch.id());
    }
    assert_eq!(live, re);
    let p = ach::progress(&defs, &live.facts());
    assert!(p.iter().find(|x| x.id == "challenge_gold_all").unwrap().unlocked());
}

/// Phase 128 exit: each of the three original factions has its own playable tutorial challenge
/// that completes headless to Gold under its scripted solver, verifies identically from replay
/// on 1 and 4 threads, and fails when idle.
#[test]
fn phase128_faction_tutorial_challenges_complete_and_verify() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        eprintln!("skipping phase128_faction_tutorial_challenges_complete_and_verify: no FA install");
        return;
    }
    for (id, faction) in [("bloom_roots", "bloom"), ("rustborn_salvage", "rustborn"), ("lattice_network", "lattice")] {
        let ch = find(id).unwrap_or_else(|| panic!("missing tutorial challenge '{id}'"));
        assert_eq!(ch.category(), "tutorial");
        assert_eq!(ch.faction(), faction);
        assert!(ch.needs_content_pack());
        let (catalog, map) = load_data(&ch, &game_dir).unwrap();
        let r = run(&ch, catalog.clone(), &map, &Player::Solution, 1, MAX_CHALLENGE_TICKS, &mut |_| {}).unwrap();
        assert!(r.won, "{id}: scripted solver did not win (tick {})", r.world.tick());
        assert_eq!(
            r.medal,
            Some(MedalTier::Gold),
            "{id}: expected Gold, got {:?} with score {}",
            r.medal,
            format_score(ch.metric(), r.score)
        );
        let rep = Replay::from_bytes(&r.replay.to_bytes()).unwrap();
        let (_, won, s, m) = verify_replay(&rep, catalog.clone(), &map).unwrap();
        assert_eq!((won, s, m), (true, r.score, Some(MedalTier::Gold)), "{id}: replay verification");
        let r4 = run(&ch, catalog.clone(), &map, &Player::Solution, 4, MAX_CHALLENGE_TICKS, &mut |_| {}).unwrap();
        assert_eq!(
            (r4.world.tick(), r4.world.state_hash()),
            (r.world.tick(), r.world.state_hash()),
            "{id}: 4-thread determinism"
        );
        let idle = run(&ch, catalog, &map, &Player::Idle, 1, 600, &mut |_| {}).unwrap();
        assert!(!idle.won && idle.medal.is_none(), "{id}: idle player must not win");
    }
}
