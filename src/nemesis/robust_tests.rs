//! Phase 135 tests: scripted stand-ins that switch strategy, mirror the AI, or bait its
//! predictions, and the exit measurement against them.

use super::super::*;
use super::*;
use crate::coach::suite::synthetic_map;
use crate::nemesis::bandit::{BanditState, Outcome};
use crate::replay::{NemesisEntry, ReplayRecorder, SessionKind};
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, ArmySetup, Command, GameOptions};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

/// Where a stand-in sends its tank waves (synthetic valley: stand-in at (50, 50), the AI
/// at (206, 206), mid mass points at (112, 112) and (144, 144)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Aim {
    /// Every wave at the enemy base.
    Base,
    /// Odd waves at the far mid expansion, even waves at the base.
    ExpFirst,
    /// Every wave at the mid expansions (far one, then near one, alternating).
    Expansions,
    /// First wave into open field, then the base.
    FieldFirst,
}

/// One scripted playing style: opening, macro and wave plan.
#[derive(Clone, Copy, Debug)]
struct Style {
    name: &'static str,
    opening: &'static [&'static str],
    wave: usize,
    extra_pd: usize,
    mex_extra: usize,
    /// Every Nth produced batch is artillery (0 = never).
    arty_every: usize,
    aim: Aim,
    /// Phase 228: no wave leaves before this tick; the first wave is everything idle then
    /// (a timed push). 0 = waves as soon as they are full.
    hold_until: u64,
    /// Phase 228: tick the first factory is upgraded to T2 (`RF2`); T2 factories then
    /// produce `RT2`. `u64::MAX` = never.
    t2_at: u64,
}

/// The Phase 134 fixed-opening stand-in's style (base pushes behind a forward PD).
const PUSH: Style = Style {
    name: "push",
    opening: &["RP", "RF", "RM", "RP", "RM", "RPD"],
    wave: 6,
    extra_pd: 3,
    mex_extra: 0,
    arty_every: 0,
    aim: Aim::Base,
    hold_until: 0,
    t2_at: u64::MAX,
};

/// Phase 228: the stand-in habit the Phase 134 / 135 climb tests learn against since
/// rules 39 — the timed push. Same opening and macro as [`PUSH`], but every fourth factory
/// batch is artillery, the whole army stays home until 05:00 (tick 3 000) and then leaves
/// at once, and later waves are ten strong. The exploitable pattern is the fixed attack
/// time after a passive five minutes: a model of a few games predicts when and where the
/// push lands, and a plan that strikes first or waits for it at home wins. Plain `hard`
/// does not learn that and wins about half: 44 / 90 over six 15-game runs on the Phase
/// 134 seeds (rules 39, `robust135_probe` with `FARUST_PROBE135=fixed`). Search and the
/// configs that missed: docs/PLAN.md, Phase 228.
const TIMED_PUSH: Style = Style { name: "timed-push", wave: 10, arty_every: 4, hold_until: 3_000, ..PUSH };

/// One game of the timed-push stand-in (army 0) against `opponent` (army 1) on the
/// synthetic valley; the Phase 134 exit test's game.
pub(crate) fn play_timed_push(seed: u64, opponent: ScriptedAi, nemesis: Vec<NemesisEntry>) -> (Replay, Option<ArmyId>) {
    play135(seed, Standin::Script(TIMED_PUSH), opponent, nemesis)
}

/// A stand-in army: a scripted style, or an AI (the mirror stand-in).
enum Standin {
    Script(Style),
    Ai(Box<ScriptedAi>),
}

/// Plays one headless game on the synthetic valley: army 0 is the stand-in, army 1 the
/// AI under test. Returns the replay (header carries `nemesis`) and the winner.
fn play135(seed: u64, standin: Standin, opponent: ScriptedAi, nemesis: Vec<NemesisEntry>) -> (Replay, Option<ArmyId>) {
    let cat = crate::skirmish::tests::test_catalog();
    let map = synthetic_map("SYN_VALLEY");
    // The AI stand-in plays the AI's own faction, so the mirror is a true mirror; it
    // takes the far start on odd seeds (a hard-vs-hard mirror on one fixed side is decided
    // by the start position alone: the (50, 50) side won every game we measured).
    let (stand_faction, stand_pos) = match &standin {
        Standin::Ai(_) => (1, (seed % 2) as usize),
        Standin::Script(_) => (0, 0),
    };
    let setups = vec![
        ArmySetup { name: "StandIn".into(), faction: stand_faction, start: map.starts[stand_pos].1, team: 0 },
        ArmySetup { name: "Opponent".into(), faction: 1, start: map.starts[1 - stand_pos].1, team: 1 },
    ];
    let header = crate::replay::ReplayHeader {
        map_id: map.map_id.clone(),
        seed,
        setups: setups.clone(),
        options: GameOptions::default(),
        mods: vec![],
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
    let mut world = header.build_world(cat, &map, "phase135 stand-in").unwrap();
    let mut opponent = opponent;
    let start = map.starts[stand_pos].1;
    let enemy_start = map.starts[1 - stand_pos].1;
    let mut mass_points: Vec<(i64, i64)> = map.mass_points.clone();
    mass_points.sort_by_key(|p| (p.0 - start.0).pow(2) + (p.1 - start.1).pow(2));
    let offsets = [(40, 0), (-40, 0), (0, 40), (0, -40), (40, 28), (-40, -28), (28, 40), (-28, -40)];
    let (style, mut stand_ai) = match standin {
        Standin::Script(s) => (Some(s), None),
        Standin::Ai(ai) => (None, Some(ai)),
    };
    let acu = world.commander_of(0).unwrap().id;
    let mut issued = false;
    let mut expanded = false;
    let mut produced = 0usize;
    let mut waves_sent = 0usize;
    let mut t2_issued = false;
    while world.tick() < 18000 && world.result().is_none() {
        let tick = world.tick();
        if let Some(ai) = stand_ai.as_mut() {
            for cmd in ai.decide(&world) {
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            }
        }
        if let Some(st) = style {
            let mut send = |world: &mut crate::skirmish::Skirmish, cmd: Command| {
                rec.record(tick, 0, &cmd);
                world.issue(0, cmd);
            };
            if !issued {
                issued = true;
                let (mut mass_i, mut off_i) = (0usize, 0usize);
                for (i, ty) in st.opening.iter().enumerate() {
                    let (x, y) = if *ty == "RM" {
                        let p = mass_points[mass_i % mass_points.len()];
                        mass_i += 1;
                        p
                    } else if *ty == "RPD" {
                        (start.0 + 28 * SCALE, start.1 + 28 * SCALE)
                    } else {
                        let o = offsets[off_i % offsets.len()];
                        off_i += 1;
                        (start.0 + o.0 * SCALE, start.1 + o.1 * SCALE)
                    };
                    send(&mut world, Command::Build { builder: acu, unit_type: ty.to_string(), x, y, queue: i > 0 });
                }
            }
            if !expanded && tick > 30 && world.commander_of(0).is_some_and(|a| a.orders.is_empty() && a.build.is_none())
            {
                expanded = true;
                let used_mex = st.opening.iter().filter(|t| **t == "RM").count();
                let mut queue: Vec<(String, (i64, i64))> =
                    vec![("RF".into(), (start.0 + 40 * SCALE, start.1 + 28 * SCALE))];
                for p in mass_points.iter().skip(used_mex).take(st.mex_extra) {
                    queue.push(("RM".into(), *p));
                }
                queue.push(("RP".into(), (start.0 - 40 * SCALE, start.1 - 28 * SCALE)));
                queue.push(("RRAD".into(), (start.0 + 28 * SCALE, start.1 + 40 * SCALE)));
                for i in 0..st.extra_pd {
                    let o = offsets[(2 + i) % offsets.len()];
                    queue.push(("RPD".into(), (start.0 + o.0 * SCALE, start.1 + o.1 * SCALE)));
                }
                for (ty, (x, y)) in queue {
                    send(&mut world, Command::Build { builder: acu, unit_type: ty, x, y, queue: true });
                }
            }
            let opening_done =
                world.units().filter(|u| u.alive && u.army == 0 && u.role.is_structure()).count() >= st.opening.len();
            // Phase 228 tech-up: the first T1 factory upgrades once, at a fixed time.
            if !t2_issued
                && tick >= st.t2_at
                && tick.is_multiple_of(30)
                && let Some(fid) =
                    world.units().filter(|u| u.alive && u.army == 0 && u.type_id == "RF").map(|u| u.id).min()
            {
                t2_issued = true;
                send(&mut world, Command::Upgrade { unit: fid, target_type: "RF2".into() });
            }
            if opening_done && tick > 0 && tick.is_multiple_of(30) {
                for (fid, t2) in world
                    .units()
                    .filter(|u| {
                        u.alive
                            && u.army == 0
                            && u.role.is_factory()
                            && u.production.len() < 4
                            && (st.t2_at == u64::MAX || u.orders.is_empty())
                    })
                    .map(|u| (u.id, u.type_id == "RF2"))
                    .collect::<Vec<_>>()
                {
                    produced += 1;
                    let ty = if t2 {
                        "RT2"
                    } else if st.arty_every > 0 && produced.is_multiple_of(st.arty_every) {
                        "RA"
                    } else {
                        "RT"
                    };
                    send(&mut world, Command::Produce { factory: fid, unit_type: ty.into(), count: 4 });
                }
                let tanks: Vec<UnitId> = world
                    .units()
                    .filter(|u| {
                        u.alive
                            && u.army == 0
                            && (u.type_id == "RT" || u.type_id == "RA" || u.type_id == "RT2")
                            && u.orders.is_empty()
                    })
                    .map(|u| u.id)
                    .collect();
                let full = tanks.len() >= if waves_sent == 0 { st.wave + 1 } else { st.wave };
                let ready = if st.hold_until == 0 {
                    full
                } else if waves_sent == 0 {
                    tick >= st.hold_until && !tanks.is_empty()
                } else {
                    full
                };
                if ready {
                    waves_sent += 1;
                    let far_mid = (144 * SCALE, 144 * SCALE);
                    let near_mid = (112 * SCALE, 112 * SCALE);
                    let (x, y) = match st.aim {
                        Aim::Base => enemy_start,
                        Aim::ExpFirst if !waves_sent.is_multiple_of(2) => far_mid,
                        Aim::ExpFirst => enemy_start,
                        Aim::Expansions if !waves_sent.is_multiple_of(2) => far_mid,
                        Aim::Expansions => near_mid,
                        Aim::FieldFirst if waves_sent == 1 => (110 * SCALE, 180 * SCALE),
                        Aim::FieldFirst => enemy_start,
                    };
                    send(&mut world, Command::AttackMove { units: tanks, x, y, queue: false });
                }
            }
        }
        for cmd in opponent.decide(&world) {
            rec.record(tick, 1, &cmd);
            world.issue(1, cmd);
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

/// Candidate styles for the switching / baiting stand-ins (named so a sweep can pick them).
fn style_by_name(name: &str) -> Option<Style> {
    let s = match name {
        "push" => PUSH,
        "timed-push" => TIMED_PUSH,
        "push-exp" => Style { name: "push-exp", aim: Aim::ExpFirst, ..PUSH },
        "push-mid" => Style { name: "push-mid", aim: Aim::Expansions, ..PUSH },
        "push-field" => Style { name: "push-field", aim: Aim::FieldFirst, ..PUSH },
        "eco" => Style {
            name: "eco",
            opening: &["RM", "RM", "RP", "RF", "RP", "RF"],
            wave: 7,
            extra_pd: 1,
            mex_extra: 0,
            arty_every: 0,
            aim: Aim::Base,
            hold_until: 0,
            t2_at: u64::MAX,
        },
        "eco-exp" => Style { name: "eco-exp", aim: Aim::ExpFirst, ..style_by_name("eco")? },
        "arty" => Style {
            name: "arty",
            opening: &["RF", "RP", "RM", "RF", "RM", "RP"],
            wave: 6,
            extra_pd: 1,
            mex_extra: 0,
            arty_every: 3,
            aim: Aim::Base,
            hold_until: 0,
            t2_at: u64::MAX,
        },
        "arty-exp" => Style { name: "arty-exp", aim: Aim::ExpFirst, ..style_by_name("arty")? },
        "rush" => Style {
            name: "rush",
            opening: &["RF", "RP", "RM", "RM", "RF"],
            wave: 5,
            extra_pd: 0,
            mex_extra: 0,
            arty_every: 0,
            aim: Aim::Base,
            hold_until: 0,
            t2_at: u64::MAX,
        },
        _ => {
            // `base~w6~pd1~a5~mex1~exp`: a named style with knobs changed.
            let mut parts = name.split('~');
            let mut st = style_by_name(parts.next()?).filter(|_| name.contains('~'))?;
            for p in parts {
                let num = |k: &str| p.strip_prefix(k).and_then(|v| v.parse::<usize>().ok());
                if let Some(v) = num("w") {
                    st.wave = v;
                } else if let Some(v) = num("pd") {
                    st.extra_pd = v;
                } else if let Some(v) = num("mex") {
                    st.mex_extra = v;
                } else if let Some(v) = num("a") {
                    st.arty_every = v;
                } else if let Some(v) = num("h") {
                    st.hold_until = v as u64;
                } else if let Some(v) = num("t") {
                    st.t2_at = v as u64;
                } else {
                    st.aim = match p {
                        "base" => Aim::Base,
                        "exp" => Aim::ExpFirst,
                        "mid" => Aim::Expansions,
                        "field" => Aim::FieldFirst,
                        _ => return None,
                    };
                }
            }
            st.name = Box::leak(name.to_string().into_boxed_str());
            st
        }
    };
    Some(s)
}

/// Style sweep for the Phase 135 stand-ins (`cargo test --release style135_sweep --
/// --ignored --nocapture`, style names from `FARUST_SWEEP135`, comma-separated): plain
/// `hard` against each style over 15 seeds.
#[test]
#[ignore = "probe: plain hard against named stand-in styles"]
fn style135_sweep() {
    let spec = std::env::var("FARUST_SWEEP135").unwrap_or_else(|_| "push,push-exp,eco,arty".into());
    let names: Vec<String> = spec.split(',').map(|s| s.trim().to_string()).collect();
    let hs: Vec<_> = names
        .into_iter()
        .map(|n| {
            std::thread::spawn(move || {
                let st = style_by_name(&n).unwrap_or_else(|| panic!("unknown style {n}"));
                let r: Vec<(Option<ArmyId>, u64)> = (0..15u64)
                    .map(|g| {
                        let (rep, w) = play135(
                            51_000 + g * 17,
                            Standin::Script(st),
                            ScriptedAi::with_difficulty(1, Difficulty::Hard),
                            Vec::new(),
                        );
                        (w, rep.final_tick)
                    })
                    .collect();
                (n, r)
            })
        })
        .collect();
    for h in hs {
        let (n, r) = h.join().unwrap();
        let wins = r.iter().filter(|(w, _)| *w == Some(1)).count();
        let draws = r.iter().filter(|(w, _)| w.is_none()).count();
        let mean = r.iter().map(|(_, t)| *t).sum::<u64>() / r.len() as u64;
        eprintln!("sweep135 {n}: hard {wins}/15 (draws {draws}) mean ticks {mean}");
    }
}

// ---------------------------------------------------------------------------
// Learning runs
// ---------------------------------------------------------------------------

/// How the AI side learns between games.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Learner {
    /// Plain `hard`, no learning (the control).
    Hard,
    /// The Phase 134 procedure: model from every game, plain Thompson bandit.
    Plain,
    /// Phase 135: the robust guard (window, style change, trust) and the robust pick.
    Robust,
}

/// How the stand-in picks its style for the next game.
#[derive(Clone, Debug)]
enum Policy {
    /// Keeps a style until it loses `patience` games in a row, then moves to the next.
    Switching { styles: Vec<Style>, patience: usize },
    /// Always the same opening; aims its waves away from the target the AI's model
    /// predicts (it knows the model the AI gets).
    Baiting { honest: Style, bait: Style },
    /// Plays the plan the AI played last game (as an AI).
    Mirror,
}

struct GameRec {
    style: String,
    plan: String,
    winner: Option<ArmyId>,
    rep: Replay,
    /// The stand-in's facts from this game (what the learner learned from).
    facts: GameFacts,
}

/// One cold-start learning run of `games` games against the stand-in `policy`.
fn learning_run(base_seed: u64, run: u64, policy: Policy, learner: Learner, games: usize) -> Vec<GameRec> {
    let plans: Vec<String> = crate::skirmish_ai::strategy_names().iter().map(|s| s.to_string()).collect();
    let map = synthetic_map("SYN_VALLEY");
    let mut state = BanditState::new("StandIn");
    let mut facts: Vec<GameFacts> = Vec::new();
    let mut out: Vec<GameRec> = Vec::new();
    let mut style_i = 0usize;
    let mut losing_streak = 0usize;
    for g in 0..games as u64 {
        let seed = base_seed + run * 1000 + g * 17;
        // The model the AI side gets (the baiting stand-in knows it, worst case).
        let (model, note) = if learner == Learner::Robust {
            let rm = robust_model("StandIn", &facts);
            let note = format!(
                "{}{}{}{}",
                if rm.style_change_at.is_some() { "!" } else { "" },
                if rm.target_flattened { "t" } else { "" },
                if rm.timing_flattened { "a" } else { "" },
                rm.model.games
            );
            (rm.model, note)
        } else {
            (build_model("StandIn", &facts), String::new())
        };
        // The AI side.
        let (ai, entry, plan) = match learner {
            Learner::Hard => (ScriptedAi::with_difficulty(1, Difficulty::Hard), Vec::new(), None),
            Learner::Plain | Learner::Robust => {
                let context = crate::nemesis::bandit::context_key(&model);
                let pick_seed = state.pick_seed(&context, seed);
                let (picked, _) = if learner == Learner::Robust {
                    state.pick_robust(&context, &plans, pick_seed)
                } else {
                    state.pick(&context, &plans, pick_seed)
                }
                .expect("plans exist");
                let plan = if model.games >= 3 { Some(picked) } else { None };
                let ai = ScriptedAi::with_difficulty(1, Difficulty::Hard)
                    .with_nemesis(model.clone(), plan.clone(), pick_seed)
                    .unwrap();
                let entry = NemesisEntry {
                    army: 1,
                    plan: plan.clone().unwrap_or_default(),
                    seed: pick_seed,
                    context: context.clone(),
                    model: model.to_bytes(),
                };
                (ai, vec![entry], plan)
            }
        };
        // The stand-in side.
        let (standin, style_name) = match &policy {
            Policy::Switching { styles, .. } => {
                let st = styles[style_i % styles.len()];
                (Standin::Script(st), st.name.to_string())
            }
            Policy::Baiting { honest, bait } => {
                // Bait once the model predicts a base attack with confidence: the AI would
                // pre-position at its base, so the waves go elsewhere.
                let pred = crate::nemesis::predict::Predictor::new(model.clone()).predict(0);
                let st = if model.games >= 3
                    && pred.attack_target_class == ATTACK_TARGET_BASE
                    && pred.attack_target_permille >= 400
                {
                    *bait
                } else {
                    *honest
                };
                (Standin::Script(st), st.name.to_string())
            }
            Policy::Mirror => {
                let last =
                    out.last().map(|r| r.plan.split(':').next().unwrap_or("hard").to_string()).filter(|p| p != "hard");
                let ai = ScriptedAi::with_difficulty(0, Difficulty::Hard)
                    .with_nemesis(build_model("Mirror", &[]), last.clone(), seed ^ 0x5EED)
                    .unwrap();
                (Standin::Ai(Box::new(ai)), format!("mirror:{}", last.unwrap_or_else(|| "hard".into())))
            }
        };
        let (rep, winner) = play135(seed, standin, ai, entry.clone());
        if let (Some(p), Some(e)) = (&plan, entry.first()) {
            state.record(
                &e.context,
                p,
                match winner {
                    Some(1) => Outcome::Win,
                    Some(_) => Outcome::Loss,
                    None => Outcome::Draw,
                },
            );
        }
        if let Policy::Switching { patience, .. } = &policy {
            if winner == Some(1) {
                losing_streak += 1;
                if losing_streak >= *patience {
                    style_i += 1;
                    losing_streak = 0;
                }
            } else {
                losing_streak = 0;
            }
        }
        let game_facts =
            extract_game_facts(&rep, crate::skirmish::tests::test_catalog(), &map, 0).expect("stand-in facts");
        facts.push(game_facts.clone());
        out.push(GameRec {
            facts: game_facts,
            style: style_name,
            plan: format!(
                "{}{}",
                plan.unwrap_or_else(|| "hard".to_string()),
                if note.is_empty() { String::new() } else { format!(":{note}") }
            ),
            winner,
            rep,
        });
    }
    out
}

fn seq(games: &[GameRec]) -> String {
    games
        .iter()
        .map(|r| {
            let c = match r.winner {
                Some(1) => 'W',
                Some(_) => 'L',
                None => 'D',
            };
            format!("{c}[{}|{}]", r.style, r.plan)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn wins(games: &[GameRec]) -> usize {
    games.iter().filter(|r| r.winner == Some(1)).count()
}

/// Runs `runs` learning runs of each learner against `policy` in parallel (one thread per
/// run) and prints every sequence; returns (learner, per-run records).
fn measure(
    base_seed: u64,
    policy: &Policy,
    learners: &[Learner],
    runs: u64,
    games: usize,
) -> Vec<(Learner, Vec<Vec<GameRec>>)> {
    let mut handles = Vec::new();
    for &l in learners {
        for r in 0..runs {
            let p = policy.clone();
            handles.push((l, std::thread::spawn(move || learning_run(base_seed, r, p, l, games))));
        }
    }
    let mut out: Vec<(Learner, Vec<Vec<GameRec>>)> = learners.iter().map(|l| (*l, Vec::new())).collect();
    for (l, h) in handles {
        let recs = h.join().unwrap();
        out.iter_mut().find(|(x, _)| *x == l).unwrap().1.push(recs);
    }
    for (l, rs) in &out {
        let total: usize = rs.iter().map(|r| wins(r)).sum();
        let n: usize = rs.iter().map(Vec::len).sum();
        for (i, r) in rs.iter().enumerate() {
            eprintln!("phase135 {l:?} run {i}: {}", seq(r));
        }
        eprintln!("phase135 {l:?}: {total}/{n}");
    }
    out
}

/// Measurement aid (`cargo test --release robust135_probe -- --ignored --nocapture`,
/// `FARUST_PROBE135=switch|bait|mirror`, `FARUST_PROBE135_RUNS`, `FARUST_PROBE135_GAMES`).
#[test]
#[ignore = "probe: Phase 135 learners against a stand-in policy"]
fn robust135_probe() {
    let which = std::env::var("FARUST_PROBE135").unwrap_or_else(|_| "switch".into());
    let runs: u64 = std::env::var("FARUST_PROBE135_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let games: usize = std::env::var("FARUST_PROBE135_GAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(15);
    let styles: Vec<Style> = std::env::var("FARUST_PROBE135_STYLES")
        .unwrap_or_else(|_| "push,eco,arty".into())
        .split(',')
        .map(|n| style_by_name(n.trim()).expect("style"))
        .collect();
    let policy = match which.as_str() {
        "bait" => Policy::Baiting { honest: styles[0], bait: styles[1] },
        "mirror" => Policy::Mirror,
        "fixed" => Policy::Switching { styles, patience: usize::MAX },
        _ => Policy::Switching { styles, patience: 2 },
    };
    let base: u64 = std::env::var("FARUST_PROBE135_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(51_000);
    measure(base, &policy, &[Learner::Hard, Learner::Plain, Learner::Robust], runs, games);
}

// ---------------------------------------------------------------------------
// Unit tests of the guard
// ---------------------------------------------------------------------------

/// Facts for one game: an opening, a first-attack target class and tick.
fn game(digest: &str, opening: &[&str], target: u8, attack_tick: Option<u64>) -> GameFacts {
    GameFacts {
        digest: digest.to_string(),
        faction_key: "red".to_string(),
        map_id: "SYN_VALLEY".to_string(),
        duration_ticks: 6000,
        opening: opening.iter().map(|s| s.to_string()).collect(),
        opening_types: vec![],
        bucket_values: vec![[100, 0, 0, 10]; MAX_BUCKETS],
        bucket_samples: vec![10; MAX_BUCKETS],
        role_counts: BTreeMap::new(),
        first_attack_tick: attack_tick,
        first_attack_size: 500,
        first_attack_target: target,
        first_attack_pos: Some((0, 0)),
        first_attack_cmd_tick: attack_tick,
        attack_commands: 5,
        enemy_half_value_sum: 1000,
        army_value_sum: 4000,
        first_t2_tick: None,
        first_t3_tick: None,
        first_experimental_tick: None,
        first_air_factory_tick: None,
        first_naval_factory_tick: None,
        first_aa_tick: None,
        total_lost_mass: 0,
        home_lost_mass: 0,
        field_lost_mass: 0,
        extractor_lost_mass: 0,
        extractor_lost_count: 0,
        undefended_extractor_lost: 0,
        engineer_lost_mass: 0,
        engineer_lost_count: 0,
        worst_window_mass: 0,
        worst_window_tick: 0,
        loss_by_band: [0; 4],
        mech: MechFacts::default(),
    }
}

const OPEN_A: &[&str] = &["generator", "factory", "extractor", "generator", "extractor", "point_defense"];
const OPEN_B: &[&str] = &["extractor", "extractor", "generator", "factory", "generator", "factory"];

fn games(prefix: &str, n: usize, opening: &[&str], target: u8, tick: u64) -> Vec<GameFacts> {
    (0..n).map(|i| game(&format!("{prefix}{i:02}"), opening, target, Some(tick))).collect()
}

#[test]
fn off_style_flags_a_new_opening_target_or_timing() {
    let old = games("a", 5, OPEN_A, ATTACK_TARGET_BASE, 2400);
    let refs: Vec<&GameFacts> = old.iter().collect();
    assert!(!off_style(&game("x", OPEN_A, ATTACK_TARGET_BASE, Some(2500)), &refs), "same style");
    assert!(off_style(&game("x", OPEN_B, ATTACK_TARGET_BASE, Some(2400)), &refs), "new opening");
    assert!(off_style(&game("x", OPEN_A, ATTACK_TARGET_EXPANSION, Some(2400)), &refs), "new target");
    assert!(off_style(&game("x", OPEN_A, ATTACK_TARGET_BASE, Some(4500)), &refs), "two bins later");
    assert!(!off_style(&game("x", OPEN_A, ATTACK_TARGET_BASE, Some(2800)), &refs), "one bin is noise");
    // A player without a clear target habit has no "new" target.
    let mut mixed = games("m", 2, OPEN_A, ATTACK_TARGET_BASE, 2400);
    mixed.extend(games("n", 2, OPEN_A, ATTACK_TARGET_EXPANSION, 2400));
    let mixed_refs: Vec<&GameFacts> = mixed.iter().collect();
    assert!(!off_style(&game("x", OPEN_A, ATTACK_TARGET_FIELD, Some(2400)), &mixed_refs));
}

#[test]
fn window_decays_old_games_and_restarts_at_a_style_change() {
    // Decay: only the newest WINDOW_GAMES games are kept.
    let long = games("a", 20, OPEN_A, ATTACK_TARGET_BASE, 2400);
    assert_eq!(select_window(&long), (20 - WINDOW_GAMES, None));
    // Ten games of A, then three of B: the window restarts at B.
    let mut switched = games("a", 10, OPEN_A, ATTACK_TARGET_BASE, 2400);
    switched.extend(games("b", 3, OPEN_B, ATTACK_TARGET_EXPANSION, 1600));
    assert_eq!(select_window(&switched), (10, Some(10)));
    let rm = robust_model("P", &switched);
    assert_eq!((rm.model.games, rm.style_change_at), (3, Some(10)));
    assert_eq!(rm.model.attack_target_counts, [0, 3, 0], "the model only knows the new style");
    // Two games of B are not yet a change (could be an experiment).
    assert_eq!(select_window(&switched[..12]), (0, None));
    // Alternating styles are a mixed style, not a change: the model keeps both.
    let alternating: Vec<GameFacts> = (0..12)
        .map(|i| {
            if i % 2 == 0 {
                game(&format!("g{i:02}"), OPEN_A, ATTACK_TARGET_BASE, Some(2400))
            } else {
                game(&format!("g{i:02}"), OPEN_B, ATTACK_TARGET_EXPANSION, Some(1600))
            }
        })
        .collect();
    assert_eq!(select_window(&alternating), (0, None));
}

/// The adaptive baiter of the unit tests: the same opening every game; it knows the model
/// the AI gets and attacks wherever that model does not confidently predict (the base
/// when nothing is predicted). Returns the facts and, per baited game, whether the AI's
/// counters were sent the wrong way.
fn adaptive_bait(model_for: &dyn Fn(&[GameFacts]) -> PlayerModel, games_n: usize) -> (Vec<GameFacts>, Vec<bool>) {
    let mut facts = games("h", 4, OPEN_A, ATTACK_TARGET_BASE, 2400);
    let mut fooled = Vec::new();
    for i in 0..games_n {
        let pred = crate::nemesis::predict::Predictor::new(model_for(&facts)).predict(0);
        let confident = pred.attack_target_permille >= COUNTER_CONFIDENCE;
        let target = if confident && pred.attack_target_class == ATTACK_TARGET_BASE {
            ATTACK_TARGET_EXPANSION
        } else {
            ATTACK_TARGET_BASE
        };
        fooled.push(confident && pred.attack_target_class != target);
        facts.push(game(&format!("x{i:02}"), OPEN_A, target, Some(2400)));
    }
    (facts, fooled)
}

#[test]
fn trust_falls_against_a_baiter_and_the_prediction_is_flattened() {
    // Honest player: same opening, always the base, same time.
    let honest = games("h", 10, OPEN_A, ATTACK_TARGET_BASE, 2400);
    let d = decide("P", &honest);
    assert_eq!((d.target_trust.hits, d.target_trust.scored), (6, 6));
    assert_eq!((d.timing_trust.hits, d.timing_trust.scored), (6, 6));
    let rm = robust_model("P", &honest);
    assert!(!rm.target_flattened && !rm.timing_flattened);
    let pred = crate::nemesis::predict::Predictor::new(rm.model.clone()).predict(0);
    assert!(pred.attack_target_permille >= COUNTER_CONFIDENCE, "counters stay on: {pred:?}");

    // The adaptive baiter against the unguarded model (Phase 134) and against the guard.
    let (_, plain) = adaptive_bait(&|f| build_model("P", f), 24);
    let (facts, guarded) = adaptive_bait(&|f| robust_model("P", f).model, 24);
    let (n_plain, n_guarded) = (plain.iter().filter(|x| **x).count(), guarded.iter().filter(|x| **x).count());
    eprintln!("phase135 adaptive baiter (24 games): unguarded fooled {n_plain}, guarded fooled {n_guarded}");
    assert!(n_plain >= 20, "the unguarded model is baited nearly every game: {n_plain}/24 {plain:?}");
    assert!(n_guarded * 4 <= 24, "the guard is baited in at most a quarter of the games: {n_guarded}/24 {guarded:?}");
    let rm = robust_model("P", &facts);
    assert!(rm.target_trust.permille() <= TRUST_NONE, "{:?}", rm.target_trust);
    assert_eq!(rm.model.games, 15, "flattening keeps the evidence count");
    let mut flat = rm.model.clone();
    flatten_targets(&mut flat);
    let pred = crate::nemesis::predict::Predictor::new(flat).predict(0);
    assert!(pred.attack_target_permille < COUNTER_CONFIDENCE, "flattened prediction: {pred:?}");
}

#[test]
fn middling_trust_is_a_deterministic_mixed_choice() {
    assert_eq!(Trust { hits: 0, scored: 1 }.permille(), 1000, "one miss is no evidence");
    assert_eq!(Trust { hits: 6, scored: 6 }.keep_permille(), 1000);
    assert_eq!(Trust { hits: 5, scored: 6 }.keep_permille(), 1000, "one miss in six keeps it");
    assert_eq!(Trust { hits: 4, scored: 6 }.keep_permille(), 500);
    assert_eq!(Trust { hits: 0, scored: 6 }.keep_permille(), KEEP_FLOOR, "never below the floor");
    // The same history always gives the same model; over many histories with a
    // half-kept prediction both outcomes occur, in roughly the kept share.
    let mut kept = 0;
    let mut mixed = 0;
    for k in 0..200 {
        let mut f = games("h", 4, OPEN_A, ATTACK_TARGET_BASE, 2400);
        // Four hits, two misses among the acted predictions.
        for (i, t) in [1u8, 2, 1, 1, 2, 1].iter().enumerate() {
            f.push(game(&format!("y{k:03}{i}"), OPEN_A, *t, Some(2400)));
        }
        let a = robust_model("P", &f);
        assert_eq!(a.model.to_bytes(), robust_model("P", &f).model.to_bytes(), "deterministic");
        if a.target_trust.keep_permille() == 500 {
            mixed += 1;
            kept += usize::from(!a.target_flattened);
        }
    }
    assert!(mixed >= 50, "{mixed} half-trusted histories");
    assert!(kept * 10 >= mixed * 3 && kept * 10 <= mixed * 7, "kept {kept} of {mixed}");
}

#[test]
fn bandit_decays_old_results_and_keeps_an_exploration_floor() {
    use crate::nemesis::bandit::{EXPLORE_PERMILLE, HISTORY_CAP};
    let plans: Vec<String> = crate::skirmish_ai::strategy_names().iter().map(|s| s.to_string()).collect();
    let ctx = "c0:t1:a3";
    let mut st = BanditState::new("P");
    // Ten old wins for rush, then six recent losses.
    for _ in 0..10 {
        st.record(ctx, "rush", Outcome::Win);
    }
    for _ in 0..6 {
        st.record(ctx, "rush", Outcome::Loss);
    }
    // Plain counts still favour rush 11:7; the decayed posterior has turned.
    assert_eq!(st.stats(ctx, "rush").posterior(), (11, 7));
    let (a, b) = st.decayed_posterior(ctx, "rush");
    assert!(a < b, "recent losses outweigh old wins: ({a}, {b})");
    let count = |pick: &dyn Fn(u64) -> String| (0..1000u64).filter(|s| pick(*s) == "rush").count();
    let plain = count(&|s| st.pick(ctx, &plans, s).unwrap().0);
    let robust = count(&|s| st.pick_robust(ctx, &plans, s).unwrap().0);
    assert!(robust * 2 < plain, "the robust pick drops the faded plan faster ({robust} vs {plain} of 1000)");

    // Exploration floor: even against an overwhelming arm, every plan keeps being tried.
    let mut dom = BanditState::new("P");
    for _ in 0..60 {
        dom.record(ctx, "eco", Outcome::Win);
        dom.record(ctx, "naval", Outcome::Loss);
    }
    let mut picks: BTreeMap<String, usize> = BTreeMap::new();
    for s in 0..4000u64 {
        *picks.entry(dom.pick_robust(ctx, &plans, s).unwrap().0).or_default() += 1;
    }
    let floor = 4000 * EXPLORE_PERMILLE as usize / 1000 / plans.len();
    for p in &plans {
        let n = picks.get(p).copied().unwrap_or(0);
        assert!(n * 2 >= floor, "{p} picked {n} times, floor ~{floor}: {picks:?}");
    }
    let runner_up = picks.iter().filter(|(p, _)| *p != "eco").map(|(_, n)| *n).max().unwrap_or(0);
    assert!(picks["eco"] > 2 * runner_up, "still exploits the winner: {picks:?}");

    // History round-trips, is capped, and old files without it still load and pick.
    let back = BanditState::from_bytes(&dom.to_bytes()).unwrap();
    assert_eq!(back, dom);
    assert_eq!(back.history.len(), 120);
    for _ in 0..HISTORY_CAP {
        dom.record("c1:t1:a1", "rush", Outcome::Draw);
    }
    assert_eq!(dom.history.len(), HISTORY_CAP);
    let old = b"FARNEMB1\nprofile P\narm c0:t1:a3 eco w=40 l=2 d=0\nend\n";
    let legacy = BanditState::from_bytes(old).unwrap();
    assert!(legacy.history.is_empty());
    assert_eq!(legacy.decayed_posterior(ctx, "eco"), (10, 1), "pre-135 counts are scaled to ten games");
    assert_eq!(legacy.pick_robust(ctx, &plans, 7), legacy.pick_robust(ctx, &plans, 7));
}

#[test]
fn recent_replays_are_listed_oldest_first() {
    let dir = std::env::temp_dir().join(format!("farust-nemesis-recent135-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    // Names in the opposite order of their times.
    for (i, name) in ["c.farust-replay", "b.farust-replay", "a.farust-replay"].iter().enumerate() {
        let p = dir.join(name);
        std::fs::write(&p, b"x").unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(base + std::time::Duration::from_secs(60 * i as u64)).unwrap();
    }
    let got: Vec<String> = crate::nemesis::session::recent_replays(&dir)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(got, ["c.farust-replay", "b.farust-replay", "a.farust-replay"]);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Exit measurement
// ---------------------------------------------------------------------------

/// Every Robust game replays to its final hash, and the newest game of each run re-plays
/// live from its header alone: the snapshot is exactly the guarded model of the run's
/// earlier games, and the same AI setup lands on the same hash.
fn check_replays(policy: &Policy, runs: &[Vec<GameRec>]) {
    let mut jobs: Vec<Replay> = runs.iter().flat_map(|r| r.iter().map(|g| g.rep.clone())).collect();
    while !jobs.is_empty() {
        let chunk: Vec<Replay> = jobs.drain(..jobs.len().min(6)).collect();
        let hs: Vec<_> = chunk
            .into_iter()
            .map(|rep| {
                std::thread::spawn(move || {
                    rep.verify(crate::skirmish::tests::test_catalog(), &synthetic_map("SYN_VALLEY"))
                })
            })
            .collect();
        for h in hs {
            let report = h.join().unwrap();
            crate::ai_rule!(report.is_ok(), "nemesis game replays to its final hash: {:?}", report.err());
            crate::ai_rule!(report.unwrap().checkpoints_verified >= 1, "the replay has verified checkpoints");
        }
    }
    for (ri, r) in runs.iter().enumerate() {
        let last = r.last().expect("games");
        let entry = &last.rep.header.nemesis[0];
        let snapshot = PlayerModel::from_bytes(&entry.model).expect("header model parses");
        let earlier: Vec<GameFacts> = r[..r.len() - 1].iter().map(|g| g.facts.clone()).collect();
        crate::ai_rule!(
            snapshot == robust_model("StandIn", &earlier).model,
            "run {ri}: header holds the guarded model"
        );
        let ai = ScriptedAi::with_difficulty(1, Difficulty::Hard)
            .with_nemesis(snapshot, (!entry.plan.is_empty()).then(|| entry.plan.clone()), entry.seed)
            .unwrap();
        let standin = match policy {
            Policy::Mirror => unreachable!("the exit does not use the mirror"),
            _ => Standin::Script(style_by_name(&last.style).expect("scripted style")),
        };
        let (again, _) = play135(last.rep.header.seed, standin, ai, last.rep.header.nemesis.clone());
        crate::ai_rule!(again.final_hash == last.rep.final_hash, "run {ri}: header-only re-play matches");
    }
}

/// Pooled wins per 5-game block over all runs.
fn blocks(runs: &[Vec<GameRec>]) -> Vec<(usize, usize)> {
    let len = runs.iter().map(Vec::len).max().unwrap_or(0);
    (0..len.div_ceil(5))
        .map(|b| {
            let mut w = 0;
            let mut n = 0;
            for r in runs {
                for g in r.iter().skip(b * 5).take(5) {
                    n += 1;
                    w += usize::from(g.winner == Some(1));
                }
            }
            (w, n)
        })
        .collect()
}

/// Phase 135 exit. Cold-start learning runs (model and bandit empty, learning between
/// games from the finished replays exactly like the menu) against two scripted stand-ins,
/// with plain `hard` on the same seeds as the control:
///
/// - **Switching**: three styles (`push`: the Phase 134 stand-in; `eco`: two extractors
///   first and a later, bigger wave; `arty`: a factory opening with every third batch
///   artillery — the one plain `hard` loses most to), moving to the next style whenever it
///   has lost two games in a row. Exit: Nemesis wins >= 55 %.
/// - **Baiting**: always the push opening, so scouting cannot tell; it knows the model
///   the AI gets and, whenever that model confidently predicts a base attack, sends its
///   first wave into the open field instead (`push-field`, the strongest bait measured:
///   plain `hard` wins 0 of 60 against it played every game). Exit: in no 5-game block,
///   and not over all games, is Nemesis's win rate more than 5 points below `hard`'s.
#[test]
fn phase135_exit_switching_and_baiting_stand_ins() {
    const RUNS: u64 = 4;
    const GAMES: usize = 20;
    let switching = Policy::Switching {
        styles: ["push", "eco", "arty~a6~w7"].iter().map(|n| style_by_name(n).unwrap()).collect(),
        patience: 2,
    };
    let baiting = Policy::Baiting { honest: PUSH, bait: style_by_name("push-field").unwrap() };
    let rate = |runs: &[Vec<GameRec>]| -> (usize, usize) {
        (runs.iter().map(|r| wins(r)).sum(), runs.iter().map(Vec::len).sum())
    };

    let t0 = std::time::Instant::now();
    let sw = measure(51_000, &switching, &[Learner::Hard, Learner::Robust], RUNS, GAMES);
    let (sw_hard, sw_nem) = (&sw[0].1, &sw[1].1);
    let (shw, shn) = rate(sw_hard);
    let (snw, snn) = rate(sw_nem);
    eprintln!("phase135 switching: nemesis {snw}/{snn}, hard {shw}/{shn}");

    let bt = measure(51_000, &baiting, &[Learner::Hard, Learner::Robust], RUNS, GAMES);
    let (bt_hard, bt_nem) = (&bt[0].1, &bt[1].1);
    let (bhw, bhn) = rate(bt_hard);
    let (bnw, bnn) = rate(bt_nem);
    let (hb, nb) = (blocks(bt_hard), blocks(bt_nem));
    eprintln!("phase135 baiting: nemesis {bnw}/{bnn}, hard {bhw}/{bhn}; 5-game blocks nemesis {nb:?} hard {hb:?}");
    let baited = bt_nem.iter().flatten().filter(|g| g.style != "push").count();
    eprintln!("phase135 baiting: the stand-in baited in {baited} of {bnn} Nemesis games");

    let t1 = std::time::Instant::now();
    check_replays(&switching, sw_nem);
    check_replays(&baiting, bt_nem);
    eprintln!("phase135 timing: games {:?}, replay checks {:?}", t1 - t0, t1.elapsed());

    // Strength bands (tests/ai-bands.txt).
    crate::ai_bands::rate("phase135.switching_nemesis", snw as i64, snn as i64, "switching: Nemesis win rate");
    // "Never more than 5 points below": Nemesis rate minus hard rate, exactly.
    let minus = |id: &str, (nw, nn): (usize, usize), (hw, hn): (usize, usize), what: String| {
        if nn > 0 && hn > 0 {
            crate::ai_bands::rate(id, (nw * hn) as i64 - (hw * nn) as i64, (nn * hn) as i64, &what);
        }
    };
    minus(
        "phase135.baiting_nemesis_minus_hard",
        (bnw, bnn),
        (bhw, bhn),
        format!("baiting: Nemesis {bnw}/{bnn} minus hard {bhw}/{bhn}"),
    );
    for (i, (n, h)) in nb.iter().zip(&hb).enumerate() {
        minus(
            "phase135.baiting_block_nemesis_minus_hard",
            *n,
            *h,
            format!("baiting block {i}: Nemesis {n:?} minus hard {h:?}"),
        );
    }
}

/// The guard keeps Phase 134's climb: the Phase 134 stand-in (since Phase 228 the timed
/// push, [`TIMED_PUSH`]; same seeds as its exit test), six cold-start 15-game runs with the
/// guarded learner. Strength band: the bars are pinned in `tests/ai-bands.txt`.
#[test]
#[ignore = "owner decision 2026-12-15: known open since the need model (rules 46); a Nemesis pass must make it pass again (sign-off row p250-nemesis-bands)"]
fn phase135_guard_keeps_the_phase134_climb() {
    let fixed = Policy::Switching { styles: vec![TIMED_PUSH], patience: usize::MAX };
    let runs = measure(41_000, &fixed, &[Learner::Robust], 6, 15);
    let runs = &runs[0].1;
    let early: usize = runs.iter().map(|r| r.iter().take(3).filter(|g| g.winner == Some(1)).count()).sum();
    let late: usize = runs.iter().map(|r| r.iter().skip(12).filter(|g| g.winner == Some(1)).count()).sum();
    eprintln!("phase135 guard on the phase134 stand-in: early {early}/18, late {late}/18");
    crate::ai_bands::rate("phase135.guard_early", early as i64, 18, "guarded Nemesis games 1-3");
    crate::ai_bands::rate("phase135.guard_late", late as i64, 18, "guarded Nemesis games 13-15");
}

/// Phase 228 search aid for a new Phase 134 stand-in habit (`cargo test --release
/// habit228_probe -- --ignored --nocapture`, styles from `FARUST_HABIT228`, comma-separated
/// `style_by_name` names). Per style: a model from `FARUST_HABIT228_TRAIN` (6) games of
/// plain `hard` against it, then 15 games on the Phase 134 control seeds for plain `hard`,
/// `hard` with the model and no plan (the counters alone), and every portfolio plan with
/// the model. A learnable habit has `hard` near 50 % and most rows with the model high.
#[test]
#[ignore = "probe: Phase 228 stand-in habit search (hard and every plan with a learned model)"]
fn habit228_probe() {
    let spec = std::env::var("FARUST_HABIT228").unwrap_or_else(|_| "push~a4".into());
    let train: u64 = std::env::var("FARUST_HABIT228_TRAIN").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
    let base: u64 = std::env::var("FARUST_HABIT228_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(41_000);
    let map = synthetic_map("SYN_VALLEY");
    for name in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let st = style_by_name(name).unwrap_or_else(|| panic!("unknown style {name}"));
        let hs: Vec<_> = (0..train)
            .map(|i| {
                std::thread::spawn(move || {
                    let (rep, w) = play135(
                        228_000 + i * 17,
                        Standin::Script(st),
                        ScriptedAi::with_difficulty(1, Difficulty::Hard),
                        Vec::new(),
                    );
                    (rep, w)
                })
            })
            .collect();
        let mut facts = Vec::new();
        let mut train_wins = 0;
        for h in hs {
            let (rep, w) = h.join().unwrap();
            train_wins += usize::from(w == Some(1));
            facts.push(extract_game_facts(&rep, crate::skirmish::tests::test_catalog(), &map, 0).expect("facts"));
        }
        let model = build_model("StandIn", &facts);
        let mut rows: Vec<Option<String>> = vec![None, Some(String::new())];
        rows.extend(crate::skirmish_ai::strategy_names().iter().map(|s| Some(s.to_string())));
        let hs: Vec<_> = rows
            .into_iter()
            .map(|row| {
                let model = model.clone();
                std::thread::spawn(move || {
                    let wins = (0..15u64)
                        .filter(|g| {
                            let seed = base + g * 17;
                            let ai = match &row {
                                None => ScriptedAi::with_difficulty(1, Difficulty::Hard),
                                Some(p) => ScriptedAi::with_difficulty(1, Difficulty::Hard)
                                    .with_nemesis(model.clone(), (!p.is_empty()).then(|| p.clone()), seed ^ 0x228)
                                    .unwrap(),
                            };
                            play135(seed, Standin::Script(st), ai, Vec::new()).1 == Some(1)
                        })
                        .count();
                    let label = match row {
                        None => "hard".to_string(),
                        Some(p) if p.is_empty() => "hard+model".to_string(),
                        Some(p) => p,
                    };
                    (label, wins)
                })
            })
            .collect();
        let cells: Vec<(String, usize)> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        let plan_sum: usize = cells.iter().skip(2).map(|c| c.1).sum();
        let plan_n = 15 * (cells.len() - 2);
        eprintln!(
            "habit228 {name} (train hard {train_wins}/{train}): plans {plan_sum}/{plan_n} = {} % | {}",
            plan_sum * 100 / plan_n.max(1),
            cells.iter().map(|(l, w)| format!("{l} {w}")).collect::<Vec<_>>().join(" | ")
        );
    }
}
