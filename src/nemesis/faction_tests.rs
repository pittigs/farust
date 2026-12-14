//! Phase 138 tests: Nemesis for the new factions. The Phase 134 exit harness (cold-start
//! learning runs against a fixed-opening stand-in, `hard` on the same seeds as the
//! control) played with each of the seven factions as the AI's side, on the synthetic
//! seven-faction catalog (synthetic FA rosters + the in-repo content package; no FA data
//! needed).
//!
//! The stand-in is a `hard` AI of the AI's own faction locked to one portfolio plan
//! (`rush`): fixed data opening, fixed macro and timings, so the player model sees one
//! style every game, and a mirror of the faction cancels raw faction strength. Sides
//! alternate by seed (a hard-vs-hard mirror on one fixed side is decided by the start
//! position, Phase 135). The plan was chosen before any Nemesis game was measured, from
//! `hard`-only games on calibration seeds 61000+: `rush` is the only plan against which
//! `hard` of every faction stays inside Phase 134's 4..=11-of-15 band (27-73 %). The
//! Phase 134 scripted stand-in itself cannot be carried over: made faction-generic on
//! this catalog (its build steps through each faction's roster slots, with or without
//! engineers, extra extractors, artillery or bigger waves) it lost 15 of 15 games to
//! `hard` of every faction.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::bandit::{BanditState, Outcome};
use super::robust::robust_model;
use super::*;
use crate::coach::suite::synthetic_map;
use crate::faction::AiReact;
use crate::replay::{NemesisEntry, ReplayRecorder, SessionKind};
use crate::skirmish::{ArmySetup, GameOptions};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

/// The seven factions in the order the exit reports them.
const FACTIONS7: [&str; 7] = ["uef", "cybran", "aeon", "seraphim", "bloom", "rustborn", "lattice"];

/// The stand-in's plan (see the module comment for how it was chosen).
const STAND_PLAN: &str = "rush";

/// Exit seeds: the Phase 134 exit's (`41_000 + run * 1000 + game * 17`).
const EXIT_SEED: u64 = 41_000;

/// Synthetic FA rosters + the content package (Bloom, Lattice, Rustborn), built once.
fn catalog7() -> Catalog {
    static CAT: OnceLock<Catalog> = OnceLock::new();
    CAT.get_or_init(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let m = crate::mods::Mod::load_dir(&dir).expect("content package loads as a mod");
        Catalog::from_roots_with_mods(std::path::Path::new("/nonexistent"), crate::faction::synthetic_fa_roots(), &[m])
            .expect("seven-faction catalog")
    })
    .clone()
}

/// One headless game on the synthetic valley: army 0 the stand-in (`hard` locked to
/// `stand_plan`, same faction), army 1 the AI under test playing `ai_faction`; the
/// stand-in takes the far start on odd seeds.
fn play138(
    seed: u64,
    ai_faction: &str,
    stand_plan: &str,
    opponent: ScriptedAi,
    nemesis: Vec<NemesisEntry>,
) -> (Replay, Option<ArmyId>) {
    let cat = catalog7();
    let map = synthetic_map("SYN_VALLEY");
    let af = cat.faction_index(ai_faction).expect("AI faction");
    let sp = (seed % 2) as usize;
    let setups = vec![
        ArmySetup { name: "StandIn".into(), faction: af, start: map.starts[sp].1, team: 0 },
        ArmySetup { name: "Opponent".into(), faction: af, start: map.starts[1 - sp].1, team: 1 },
    ];
    let header = crate::replay::ReplayHeader {
        map_id: map.map_id.clone(),
        seed,
        setups: setups.clone(),
        options: GameOptions::default(),
        mods: cat.mods.clone(),
        rules: crate::skirmish::RULES_VERSION,
        mission: None,
        build: crate::crash::build_id(),
        mode: None,
        session: SessionKind::Skirmish,
        perspective: Some(0),
        nemesis,
    };
    let mut rec = ReplayRecorder::new(&map.map_id, seed, setups);
    rec.set_session(SessionKind::Skirmish, Some(0));
    let mut world = header.build_world(cat, &map, "phase138 stand-in").unwrap();
    let mut stand = ScriptedAi::with_difficulty(0, Difficulty::Hard).with_plan(stand_plan).expect("stand-in plan");
    let mut opponent = opponent;
    while world.tick() < 18000 && world.result().is_none() {
        let tick = world.tick();
        for (army, ai) in [(0u8, &mut stand), (1u8, &mut opponent)] {
            for cmd in ai.decide(&world) {
                rec.record(tick, army, &cmd);
                world.issue(army, cmd);
            }
        }
        world.step();
        rec.maybe_checkpoint(world.tick(), world.state_hash());
    }
    let winner = match world.result() {
        Some(crate::skirmish::GameResult::Victory(a)) => Some(a),
        _ => None,
    };
    let mut rep = rec.finish(world.tick(), world.state_hash());
    rep.header = header;
    (rep, winner)
}

/// How the AI side learns between games.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Learner {
    /// Plain `hard` of the same faction, no learning (the control).
    Hard,
    /// What ships (Phase 135): the guarded model and the robust bandit pick.
    Nemesis,
}

struct Rec {
    plan: String,
    winner: Option<ArmyId>,
    rep: Replay,
    facts: GameFacts,
}

impl Rec {
    fn won(&self) -> bool {
        self.winner == Some(1)
    }
}

/// The Nemesis setup for the next game from the stand-in's earlier games, exactly as
/// the menu builds it (guarded model, robust pick, no plan before 3 games).
fn nemesis_setup(facts: &[GameFacts], state: &BanditState, seed: u64) -> (ScriptedAi, NemesisEntry, Option<String>) {
    let plans: Vec<String> = crate::skirmish_ai::strategy_names().iter().map(|s| s.to_string()).collect();
    let model = robust_model("StandIn", facts).model;
    let context = super::bandit::context_key(&model);
    let pick_seed = state.pick_seed(&context, seed);
    let (picked, _) = state.pick_robust(&context, &plans, pick_seed).expect("plans exist");
    let plan = if model.games >= 3 { Some(picked) } else { None };
    let ai =
        ScriptedAi::with_difficulty(1, Difficulty::Hard).with_nemesis(model.clone(), plan.clone(), pick_seed).unwrap();
    let entry = NemesisEntry {
        army: 1,
        plan: plan.clone().unwrap_or_default(),
        seed: pick_seed,
        context,
        model: model.to_bytes(),
    };
    (ai, entry, plan)
}

/// One cold-start learning run of `games` games.
fn run138(ai_faction: &'static str, learner: Learner, base_seed: u64, run: u64, games: u64) -> Vec<Rec> {
    let map = synthetic_map("SYN_VALLEY");
    let mut state = BanditState::new("StandIn");
    let mut facts: Vec<GameFacts> = Vec::new();
    let mut out = Vec::new();
    for g in 0..games {
        let seed = base_seed + run * 1000 + g * 17;
        let (ai, entry, plan) = match learner {
            Learner::Hard => (ScriptedAi::with_difficulty(1, Difficulty::Hard), Vec::new(), None),
            Learner::Nemesis => {
                let (ai, entry, plan) = nemesis_setup(&facts, &state, seed);
                (ai, vec![entry], plan)
            }
        };
        let (rep, winner) = play138(seed, ai_faction, STAND_PLAN, ai, entry.clone());
        if let (Some(p), Some(e)) = (&plan, entry.first()) {
            let outcome = match winner {
                Some(1) => Outcome::Win,
                Some(_) => Outcome::Loss,
                None => Outcome::Draw,
            };
            state.record(&e.context, p, outcome);
        }
        let gf = extract_game_facts(&rep, catalog7(), &map, 0).expect("stand-in facts");
        facts.push(gf.clone());
        out.push(Rec { plan: plan.unwrap_or_else(|| "hard".into()), winner, rep, facts: gf });
    }
    out
}

type Runs = Vec<(&'static str, Learner, u64, Vec<Rec>)>;

/// Runs `runs` learning runs of `games` games for each faction and learner on `threads`
/// worker threads (one run per job; results sorted by faction, learner, run).
fn measure138(
    factions: &[&'static str],
    learners: &[Learner],
    base_seed: u64,
    runs: u64,
    games: u64,
    threads: usize,
) -> Runs {
    let mut jobs: Vec<(&'static str, Learner, u64)> = Vec::new();
    for f in factions {
        for l in learners {
            for r in 0..runs {
                jobs.push((f, *l, r));
            }
        }
    }
    let results = std::sync::Mutex::new(Vec::new());
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| {
                while let Some(&(f, l, r)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let recs = run138(f, l, base_seed, r, games);
                    results.lock().unwrap().push((f, l, r, recs));
                }
            });
        }
    });
    let mut out: Runs = results.into_inner().unwrap();
    let key = |f: &str| FACTIONS7.iter().position(|x| *x == f).unwrap_or(99);
    out.sort_by_key(|x| (key(x.0), x.1 == Learner::Nemesis, x.2));
    out
}

fn seq(games: &[Rec]) -> String {
    games
        .iter()
        .map(|r| match r.winner {
            Some(1) => format!("W({})", r.plan),
            Some(_) => format!("L({})", r.plan),
            None => format!("D({})", r.plan),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Wins of `learner` for `faction` over the games `range` of every run, and the count.
fn tally(res: &Runs, faction: &str, learner: Learner, range: std::ops::Range<usize>) -> (usize, usize) {
    let mut w = 0;
    let mut n = 0;
    for (_, _, _, recs) in res.iter().filter(|x| x.0 == faction && x.1 == learner) {
        for g in recs.iter().skip(range.start).take(range.len()) {
            n += 1;
            w += usize::from(g.won());
        }
    }
    (w, n)
}

/// The Phase 134 exit verdict for one faction, pooled over the runs.
struct Verdict {
    faction: &'static str,
    early: (usize, usize),
    late: (usize, usize),
    hard: (usize, usize),
    hard_first7: (usize, usize),
    hard_last8: (usize, usize),
    hard_late: (usize, usize),
}

impl Verdict {
    fn of(res: &Runs, faction: &'static str) -> Self {
        Verdict {
            faction,
            early: tally(res, faction, Learner::Nemesis, 0..3),
            late: tally(res, faction, Learner::Nemesis, 12..15),
            hard: tally(res, faction, Learner::Hard, 0..15),
            hard_first7: tally(res, faction, Learner::Hard, 0..7),
            hard_last8: tally(res, faction, Learner::Hard, 7..15),
            hard_late: tally(res, faction, Learner::Hard, 12..15),
        }
    }

    /// Phase 134's checks, in its integer forms scaled to pooled counts.
    fn checks(&self) -> Vec<(&'static str, bool)> {
        let ((ew, en), (lw, ln), (hw, hn)) = (self.early, self.late, self.hard);
        let ((f7, f7n), (l8, l8n)) = (self.hard_first7, self.hard_last8);
        vec![
            // "hard stays near 50 %" (4..=11 of 15): the stand-in sanity check.
            ("hard near 50%", hw * 15 >= 4 * hn && hw * 15 <= 11 * hn),
            // "hard stays flat": first-7 and last-8 rates within 0.5.
            ("hard flat", f7 * l8n <= l8 * f7n + f7n * l8n / 2 && l8 * f7n <= f7 * l8n + f7n * l8n / 2),
            ("starts <= 50%", ew * 100 <= en * 50),
            ("climbs to >= 80%", lw * 100 >= ln * 80),
            // Late beats flat hard by 4/15 (Phase 134's `+ 20 * late_n / 5` over 15 games).
            ("late beats hard by 4/15", lw * hn * 15 >= hw * ln * 15 + 4 * hn * ln),
        ]
    }

    fn line(&self) -> String {
        let pct = |(w, n): (usize, usize)| if n == 0 { 0.0 } else { 100.0 * w as f64 / n as f64 };
        let failed: Vec<&str> = self.checks().into_iter().filter(|c| !c.1).map(|c| c.0).collect();
        format!(
            "{:<9} nemesis games 1-3 {}/{} ({:.0}%), games 13-15 {}/{} ({:.0}%) | hard {}/{} ({:.0}%), games 13-15 {}/{} ({:.0}%), first7 {}/{} last8 {}/{} | {}",
            self.faction,
            self.early.0,
            self.early.1,
            pct(self.early),
            self.late.0,
            self.late.1,
            pct(self.late),
            self.hard.0,
            self.hard.1,
            pct(self.hard),
            self.hard_late.0,
            self.hard_late.1,
            pct(self.hard_late),
            self.hard_first7.0,
            self.hard_first7.1,
            self.hard_last8.0,
            self.hard_last8.1,
            if failed.is_empty() { "PASS".to_string() } else { format!("FAIL: {}", failed.join(", ")) }
        )
    }
}

/// Every Nemesis game replays to its final hash; the newest game of each run re-plays
/// live from its header alone (the snapshot is the guarded model of the run's earlier
/// games) to the same hash.
fn check_replays(res: &Runs, threads: usize) {
    let jobs: Vec<&Replay> =
        res.iter().filter(|x| x.1 == Learner::Nemesis).flat_map(|x| x.3.iter().map(|g| &g.rep)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| {
                while let Some(rep) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let report =
                        rep.verify(catalog7(), &synthetic_map("SYN_VALLEY")).expect("nemesis game replays to its hash");
                    assert!(report.checkpoints_verified >= 1);
                }
            });
        }
    });
    for (f, _, r, recs) in res.iter().filter(|x| x.1 == Learner::Nemesis) {
        let last = recs.last().expect("games");
        let entry = &last.rep.header.nemesis[0];
        let snapshot = PlayerModel::from_bytes(&entry.model).expect("header model parses");
        let earlier: Vec<GameFacts> = recs[..recs.len() - 1].iter().map(|g| g.facts.clone()).collect();
        assert_eq!(snapshot, robust_model("StandIn", &earlier).model, "{f} run {r}: header holds the guarded model");
        let ai = ScriptedAi::with_difficulty(1, Difficulty::Hard)
            .with_nemesis(snapshot, (!entry.plan.is_empty()).then(|| entry.plan.clone()), entry.seed)
            .unwrap();
        let (again, _) = play138(last.rep.header.seed, f, STAND_PLAN, ai, last.rep.header.nemesis.clone());
        assert_eq!(again.final_hash, last.rep.final_hash, "{f} run {r}: header-only re-play matches");
    }
}

fn env_or<T: std::str::FromStr>(key: &str, default: T) -> T {
    std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Phase 138 exit: Phase 134's exit for each of the seven factions as the AI's side.
/// Per faction: six cold-start 15-game runs of Nemesis (learning between games exactly
/// like the menu) against the `rush` stand-in of its own faction, and `hard` of the same
/// faction on the same 90 seeds as the control. Checks (pooled over the runs, Phase 134's
/// forms): hard near 50 % and flat; Nemesis games 1-3 <= 50 %, games 13-15 >= 80 % and
/// 4/15 above hard. Every Nemesis game replays to its hash, and the newest game of each
/// run re-plays from its header alone.
///
/// About 7 minutes on 14 threads, so it is not part of the default run:
/// `cargo test --release phase138_exit -- --ignored --nocapture` (`FARUST_P138_THREADS`).
///
/// Measured 2026-12-12 (docs/PLAN.md, Phase 138): this test FAILS — the exit holds for
/// Rustborn only. Every replay check passes; against this stand-in `hard` itself already
/// wins over half its games for six factions, so "starts at <= 50 %" cannot hold there,
/// and Bloom (72 %) and Lattice (78 %) stay under 80 % in games 13-15.

#[test]
#[ignore = "slow (~7 min) and FAILS since Phase 138: hard already beats the per-faction stand-in for six factions; see docs/PLAN.md Phase 138"]
fn phase138_exit_nemesis_climbs_for_each_faction() {
    let threads = env_or("FARUST_P138_THREADS", 6usize);
    let t0 = std::time::Instant::now();
    let res = measure138(&FACTIONS7, &[Learner::Hard, Learner::Nemesis], EXIT_SEED, 6, 15, threads);
    for (f, l, r, recs) in &res {
        eprintln!("phase138 {f} {l:?} run {r}: {}", seq(recs));
    }
    let verdicts: Vec<Verdict> = FACTIONS7.iter().map(|f| Verdict::of(&res, f)).collect();
    for v in &verdicts {
        eprintln!("phase138 {}", v.line());
    }
    let t1 = std::time::Instant::now();
    check_replays(&res, threads);
    eprintln!("phase138 timing: games {:?}, replay checks {:?}", t1 - t0, t1.elapsed());
    let failed: Vec<String> = verdicts.iter().filter(|v| v.checks().iter().any(|c| !c.1)).map(|v| v.line()).collect();
    assert!(failed.is_empty(), "Phase 134's exit does not hold for:\n{}", failed.join("\n"));
}

/// Measurement aid: `cargo test --release faction138_probe -- --ignored --nocapture` with
/// `FARUST_P138_FACTIONS=uef,bloom` (default all seven), `FARUST_P138_RUNS` (6),
/// `FARUST_P138_GAMES` (15), `FARUST_P138_SEED` (61000: the calibration seeds),
/// `FARUST_P138_HARD_ONLY=1`, `FARUST_P138_THREADS` (6). The stand-in plan is fixed.
#[test]
#[ignore = "probe: Phase 138 per-faction learning runs"]
fn faction138_probe() {
    let factions: Vec<&'static str> = std::env::var("FARUST_P138_FACTIONS")
        .ok()
        .map(|s| FACTIONS7.iter().copied().filter(|f| s.split(',').any(|x| x.trim() == *f)).collect())
        .unwrap_or_else(|| FACTIONS7.to_vec());
    let learners: &[Learner] = if std::env::var("FARUST_P138_HARD_ONLY").is_ok() {
        &[Learner::Hard]
    } else {
        &[Learner::Hard, Learner::Nemesis]
    };
    let res = measure138(
        &factions,
        learners,
        env_or("FARUST_P138_SEED", 61_000u64),
        env_or("FARUST_P138_RUNS", 6u64),
        env_or("FARUST_P138_GAMES", 15u64),
        env_or("FARUST_P138_THREADS", 6usize),
    );
    for (f, l, r, recs) in &res {
        eprintln!("p138 {f} {l:?} run {r}: {}", seq(recs));
    }
    for f in &factions {
        eprintln!("p138 {}", Verdict::of(&res, f).line());
        eprintln!(
            "p138 {f}: games 4-15 hard {} nemesis {}",
            tally(&res, f, Learner::Hard, 3..15).0,
            tally(&res, f, Learner::Nemesis, 3..15).0
        );
    }
}

/// The player model learns which new-faction mechanics a player uses (always runs):
/// stand-in games of each content faction give exactly that faction's mechanic bit, the
/// model keeps it through its text form (a `mech` line), the bandit context gets its own
/// key, and the composition is read as land (hover drones / amphibious units are not a
/// fleet). An FA player's model has no `mech` line at all, so its bytes are unchanged.
/// A Nemesis of each content faction then plays a full game on that model, the replay
/// verifies, and a re-play from the header alone lands on the same hash.
#[test]
fn phase138_mechanics_are_learned_and_new_faction_nemesis_replays_from_its_header() {
    let map = synthetic_map("SYN_VALLEY");
    let cases: [(&'static str, u8); 4] =
        [("uef", 0), ("bloom", AiReact::BIOMASS), ("rustborn", AiReact::SALVAGE), ("lattice", AiReact::FIELD)];
    std::thread::scope(|s| {
        let hs: Vec<_> = cases
            .iter()
            .map(|&(f, bit)| {
                let map = &map;
                s.spawn(move || {
                    let mut facts = Vec::new();
                    for g in 0..3u64 {
                        let seed = 7_000 + g * 17;
                        let (rep, _) =
                            play138(seed, f, STAND_PLAN, ScriptedAi::with_difficulty(1, Difficulty::Hard), Vec::new());
                        let gf = extract_game_facts(&rep, catalog7(), map, 0).expect("facts");
                        assert_eq!(gf.mech.bits(), bit, "{f} game {g}: mechanics {:?}", gf.mech);
                        facts.push(gf);
                    }
                    let model = robust_model("StandIn", &facts).model;
                    assert_eq!(model.mechanics_used(), bit, "{f}: learned mechanics");
                    let bytes = model.to_bytes();
                    let text = String::from_utf8(bytes.clone()).unwrap();
                    assert_eq!(text.contains("\nmech "), bit != 0, "{f}: mech line only for new-faction mechanics");
                    assert_eq!(PlayerModel::from_bytes(&bytes).unwrap(), model, "{f}: model round-trips");
                    let ctx = super::bandit::context_key(&model);
                    assert_eq!(ctx.ends_with(&format!(":m{bit}")), bit != 0, "{f}: bandit context {ctx}");
                    let land = model.composition.iter().map(|b| b.share_permille[0]).max().unwrap_or(0);
                    let naval = model.composition.iter().map(|b| b.share_permille[2]).max().unwrap_or(0);
                    assert!(land >= 800 && naval == 0, "{f}: composition land {land} naval {naval}");
                    if bit == 0 {
                        return;
                    }
                    let pred = super::predict::Predictor::new(model.clone()).predict(0);
                    assert_eq!(pred.mechanics, bit, "{f}: predicted mechanics");
                    let (ai, entry, plan) = nemesis_setup(&facts, &BanditState::new("StandIn"), 7_100);
                    assert!(plan.is_some(), "{f}: a 3-game model commits to a plan");
                    let (rep, _) = play138(7_100, f, STAND_PLAN, ai, vec![entry]);
                    rep.verify(catalog7(), map).expect("nemesis game replays to its hash");
                    let e = &rep.header.nemesis[0];
                    let ai = ScriptedAi::with_difficulty(1, Difficulty::Hard)
                        .with_nemesis(PlayerModel::from_bytes(&e.model).unwrap(), Some(e.plan.clone()), e.seed)
                        .unwrap();
                    let (again, _) = play138(7_100, f, STAND_PLAN, ai, rep.header.nemesis.clone());
                    assert_eq!(again.final_hash, rep.final_hash, "{f}: header-only re-play");
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
    });
}
