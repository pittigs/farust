//! Phase 155: does the AI play like an opponent? Behaviour measurement, not win rates.
//!
//! `farust ai-report [GAME_DIR] [--maps ..] [--seeds 1-2] [--matchups hard:hard,..]
//! [--factions uef:uef] [--max-ticks N] [--threads N] [--json FILE] [--quick]`
//! plays scripted AI-vs-AI and AI-vs-scripted-human-like (`standin-weak` = a beginner,
//! `standin-strong` = a good player, Phase 82) matches and prints a readable behaviour
//! report: opening / expansion timing, scouting, reaction to raids, T2 / T3 and
//! experimental timing, retreat / regroup counts, commander safety, adjacency and shield
//! use, the counter-battery reaction (`Ai.ReactArty`), and the difficulty ladder against the
//! stand-ins. Each behaviour gets a scripted sanity verdict (PASS / WARN / FAIL with the
//! measured numbers), so a regression in *how* the AI plays is visible even when its win
//! rate does not move.
//!
//! Matches are the deterministic Phase 79 self-play games (same world builder as
//! `faction-balance`): a run is reproducible from its flags, per-game hashes included.
//! The default factions are a UEF mirror on purpose — under rules 26 the FA hard-AI
//! factions are far from even (Cybran ≈ Aeon ≫ Seraphim > UEF; that cross-faction
//! tuning is Phase 127's), and a mirror keeps faction strength out of behaviour numbers.
//! Nothing here is hashed or saved: the watcher only reads the sim.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use crate::ai_tune::{Contestant, parse_seed_list};
use crate::jobs;
use crate::sim::SCALE;
use crate::skirmish::{AdjState, Catalog, GameOptions, GameResult, MapContext, Role, Skirmish};
use crate::skirmish_ai::Behaviour;

/// Ten stock maps for the Phase 155 exit (the five `faction-balance` maps plus five more
/// two-army staples, SCMP_023 Varga Pass included).
pub const DEFAULT_MAPS: &str =
    "SCMP_001,SCMP_002,SCMP_007,SCMP_009,SCMP_012,SCMP_013,SCMP_014,SCMP_016,SCMP_019,SCMP_023";
/// Default matchups: self-play plus the difficulty ladder against the human stand-ins.
pub const DEFAULT_MATCHUPS: &str = "hard:hard,easy:standin-weak,hard:standin-strong";

const TICKS_PER_MIN: u64 = 600;

fn mmss(tick: u64) -> String {
    if tick == 0 {
        return "  never".into();
    }
    let s = tick / 10;
    format!("{:>3}:{:02}", s / 60, s % 60)
}

/// What one side did in one match, watched from outside the sim.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SideReport {
    // First-completion ticks (0 = never in this game).
    pub first_factory: u64,
    pub first_t2_factory: u64,
    pub first_t3_factory: u64,
    pub first_exp: u64,
    pub first_shield: u64,
    /// Extractors held at 3:00 and the most held at once.
    pub mex_at_3min: u32,
    pub mex_peak: u32,
    /// Units completed, by kind (artillery = `INDIRECTFIRE` mobiles; fast = scout class).
    pub mobile_built: u32,
    pub arty_built: u32,
    pub fast_built: u32,
    pub shields_built: u32,
    /// Commander: lowest HP percent seen alive, farthest excursion from the start (m),
    /// death tick (0 = survived) and its distance from the start (m).
    pub acu_min_hp_pct: i64,
    pub acu_max_dist: i64,
    pub acu_death_tick: u64,
    pub acu_death_dist: i64,
    /// At the end: structures with an adjacency bonus / structures total, mass income /s.
    pub adj_end: u32,
    pub structures_end: u32,
    pub income_end: i64,
    /// The AI brain's own decision counters.
    pub behaviour: Behaviour,
}

/// One reported match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchReport {
    pub map: String,
    pub seed: u64,
    pub matchup: String,
    pub winner: Option<u8>,
    pub ticks: u64,
    pub hash: u64,
    pub sides: [SideReport; 2],
}

#[derive(Default)]
struct Watch {
    s: [SideReport; 2],
    seen: BTreeSet<u32>,
    acu: [Option<(i64, i64)>; 2],
    mex3_done: bool,
}

impl Watch {
    fn observe(&mut self, w: &Skirmish, starts: [(i64, i64); 2]) {
        let tick = w.tick();
        if !tick.is_multiple_of(10) {
            return;
        }
        let dist_m = |a: (i64, i64), b: (i64, i64)| -> i64 {
            let (dx, dy) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
            crate::skirmish::isqrt(dx * dx + dy * dy) / SCALE
        };
        let mut mex_now = [0u32; 2];
        let mut acu_now: [Option<(i64, i64)>; 2] = [None, None];
        for u in w.units().filter(|u| u.alive && u.army < 2 && u.drone_of.is_none()) {
            let side = u.army as usize;
            let s = &mut self.s[side];
            if u.role == Role::Extractor {
                mex_now[side] += 1;
            }
            if u.role == Role::Commander {
                acu_now[side] = Some((u.pos.x, u.pos.y));
                let pct = if u.max_hp > 0 { u.hp * 100 / u.max_hp } else { 100 };
                if s.acu_min_hp_pct == 0 || pct < s.acu_min_hp_pct {
                    s.acu_min_hp_pct = pct;
                }
                s.acu_max_dist = s.acu_max_dist.max(dist_m((u.pos.x, u.pos.y), starts[side]));
            }
            // Factory tech is checked every sample: factories upgrade in place (same
            // unit id, higher tier), so a first-sighting check would never see T2/T3.
            if matches!(u.role, Role::Factory | Role::AirFactory | Role::NavalFactory) {
                if s.first_factory == 0 {
                    s.first_factory = tick;
                }
                if u.tier >= 2 && s.first_t2_factory == 0 {
                    s.first_t2_factory = tick;
                }
                if u.tier >= 3 && s.first_t3_factory == 0 {
                    s.first_t3_factory = tick;
                }
            }
            if !self.seen.insert(u.id) {
                continue;
            }
            // First sighting of a completed unit (units under construction count when
            // they first appear alive; close enough at behaviour-report granularity).
            let t = w.catalog().get(&u.type_id);
            match u.role {
                Role::Factory | Role::AirFactory | Role::NavalFactory => {}
                Role::Shield => {
                    s.shields_built += 1;
                    if s.first_shield == 0 {
                        s.first_shield = tick;
                    }
                }
                Role::Mobile | Role::Experimental => {
                    s.mobile_built += 1;
                    if let Some(t) = t {
                        if t.tier >= 4 && s.first_exp == 0 {
                            s.first_exp = tick;
                        }
                        if t.ext.categories.iter().any(|c| c == "INDIRECTFIRE") && t.can_fire_surface() {
                            s.arty_built += 1;
                        }
                        if t.tier == 1 && t.speed_per_tick >= 380 && t.max_hp < 150 * SCALE {
                            s.fast_built += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        for side in 0..2 {
            self.s[side].mex_peak = self.s[side].mex_peak.max(mex_now[side]);
            if self.acu[side].is_some() && acu_now[side].is_none() && self.s[side].acu_death_tick == 0 {
                self.s[side].acu_death_tick = tick;
                self.s[side].acu_death_dist = dist_m(self.acu[side].unwrap(), starts[side]);
            }
            if acu_now[side].is_some() {
                self.acu[side] = acu_now[side];
            }
        }
        if !self.mex3_done && tick >= 3 * TICKS_PER_MIN {
            self.mex3_done = true;
            for (side, s) in self.s.iter_mut().enumerate() {
                s.mex_at_3min = mex_now[side];
            }
        }
    }

    fn finish(&mut self, w: &Skirmish) {
        for u in w.units().filter(|u| u.alive && u.army < 2 && u.role.is_structure()) {
            let s = &mut self.s[u.army as usize];
            s.structures_end += 1;
            if u.adj != AdjState::NEUTRAL {
                s.adj_end += 1;
            }
        }
        for side in 0..2 {
            self.s[side].income_end = w.army(side as u8).map(|a| a.income_mass / 100).unwrap_or(0);
        }
    }
}

/// Plays one match between two contestants and reports both sides (test entry point too).
pub fn play_report_game(mut w: Skirmish, left: &Contestant, right: &Contestant, max_ticks: u64) -> MatchReport {
    let starts = [w.army(0).map(|a| a.start).unwrap_or((0, 0)), w.army(1).map(|a| a.start).unwrap_or((0, 0))];
    let mut a0 = left.ai(0);
    let mut a1 = right.ai(1);
    let mut watch = Watch::default();
    while w.tick() < max_ticks && w.result().is_none() {
        a0.think(&mut w);
        a1.think(&mut w);
        w.step();
        watch.observe(&w, starts);
    }
    watch.finish(&w);
    watch.s[0].behaviour = a0.behaviour();
    watch.s[1].behaviour = a1.behaviour();
    MatchReport {
        map: String::new(),
        seed: w.seed(),
        matchup: format!("{}:{}", left.name, right.name),
        winner: match w.result() {
            Some(GameResult::Victory(a)) => Some(a),
            _ => None,
        },
        ticks: w.tick(),
        hash: w.state_hash(),
        sides: watch.s,
    }
}

// ---------------------------------------------------------------------------
// Sanity checks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Warn,
    Fail,
}

impl Verdict {
    fn name(self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Warn => "WARN",
            Verdict::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub verdict: Verdict,
    pub detail: String,
}

/// Median of the non-zero values (0 = "never"); also returns how many were zero.
fn median_never(vals: &[u64]) -> (Option<u64>, usize) {
    let mut v: Vec<u64> = vals.iter().copied().filter(|x| *x > 0).collect();
    let never = vals.len() - v.len();
    if v.is_empty() {
        return (None, never);
    }
    v.sort_unstable();
    (Some(v[v.len() / 2]), never)
}

fn pct_of(part: usize, whole: usize) -> f64 {
    100.0 * part as f64 / whole.max(1) as f64
}

/// Scripted sanity checks for each Phase 155 behaviour over the `hard` sides of
/// self-play matches, plus the difficulty ladder over all matchups. Thresholds are
/// "plays sensibly" bars, deliberately below good-human play; WARN means the sample is
/// small or the behaviour is present but weak, FAIL means it is effectively absent.
pub fn evaluate(matches: &[MatchReport]) -> Vec<Check> {
    let mut checks = Vec::new();
    // Behaviour checks run on hard-vs-hard sides (the shipping opponent, mirror match).
    let hard: Vec<&SideReport> =
        matches.iter().filter(|m| m.matchup == "hard:hard").flat_map(|m| m.sides.iter()).collect();
    let hard_games: Vec<&MatchReport> = matches.iter().filter(|m| m.matchup == "hard:hard").collect();
    if hard.is_empty() {
        checks.push(Check {
            name: "self-play sample",
            verdict: Verdict::Warn,
            detail: "no hard:hard matches in the run; behaviour checks skipped".into(),
        });
    } else {
        let n = hard.len();
        // 1. Opening: first factory up fast, home extractors taken by 3:00.
        let (med_fac, _) = median_never(&hard.iter().map(|s| s.first_factory).collect::<Vec<_>>());
        let mex3_ok = hard.iter().filter(|s| s.mex_at_3min >= 3).count();
        checks.push(Check {
            name: "opening build order",
            verdict: if med_fac.is_some_and(|t| t <= 900) && pct_of(mex3_ok, n) >= 80.0 {
                Verdict::Pass
            } else if med_fac.is_some_and(|t| t <= 1_800) {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!(
                "median first factory {}, >=3 mex at 3:00 in {mex3_ok}/{n} sides ({:.0} %)",
                mmss(med_fac.unwrap_or(0)),
                pct_of(mex3_ok, n)
            ),
        });
        // 2. Expansion: the AI leaves its home ring.
        let exp_ok = hard.iter().filter(|s| s.mex_peak >= 6).count();
        checks.push(Check {
            name: "expansion",
            verdict: if pct_of(exp_ok, n) >= 70.0 {
                Verdict::Pass
            } else if pct_of(exp_ok, n) >= 40.0 {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!("peak >=6 mex in {exp_ok}/{n} sides ({:.0} %)", pct_of(exp_ok, n)),
        });
        // 3. Scouting: scout-class units get built (and lost scouts still count as scouting).
        let scout_ok = hard.iter().filter(|s| s.fast_built >= 1).count();
        let scouts_lost: u32 = hard.iter().map(|s| s.behaviour.scouts_lost).sum();
        checks.push(Check {
            name: "scouting",
            verdict: if pct_of(scout_ok, n) >= 70.0 {
                Verdict::Pass
            } else if pct_of(scout_ok, n) >= 40.0 {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!(
                "scout-class built in {scout_ok}/{n} sides ({:.0} %), {scouts_lost} scouts lost on task",
                pct_of(scout_ok, n)
            ),
        });
        // 4. Reaction to raids: sides whose opponent attacked or raided should defend.
        let (mut threatened, mut defended) = (0usize, 0usize);
        for m in &hard_games {
            for side in 0..2 {
                let opp = &m.sides[1 - side].behaviour;
                if opp.attacks + opp.raids > 0 {
                    threatened += 1;
                    if m.sides[side].behaviour.defends > 0 {
                        defended += 1;
                    }
                }
            }
        }
        checks.push(Check {
            name: "reaction to raids",
            verdict: if threatened == 0 {
                Verdict::Warn
            } else if pct_of(defended, threatened) >= 50.0 {
                Verdict::Pass
            } else if pct_of(defended, threatened) >= 25.0 {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!(
                "defence entered in {defended}/{threatened} threatened sides ({:.0} %)",
                pct_of(defended, threatened)
            ),
        });
        // 5. Tech: T2 in games that last long enough; T3 / experimentals reported, not gated
        //    (Phase 155 notes matches often end at 19-24 min before experimentals appear).
        let long: Vec<&SideReport> =
            hard_games.iter().filter(|m| m.ticks >= 15 * TICKS_PER_MIN).flat_map(|m| m.sides.iter()).collect();
        let (med_t2, t2_never) = median_never(&long.iter().map(|s| s.first_t2_factory).collect::<Vec<_>>());
        let (med_t3, t3_never) = median_never(&long.iter().map(|s| s.first_t3_factory).collect::<Vec<_>>());
        let (med_exp, exp_never) = median_never(&long.iter().map(|s| s.first_exp).collect::<Vec<_>>());
        checks.push(Check {
            name: "T2 / T3 / experimentals",
            verdict: if long.is_empty() {
                Verdict::Warn
            } else if med_t2.is_some_and(|t| t <= 15 * TICKS_PER_MIN) && t2_never * 2 <= long.len() {
                Verdict::Pass
            } else if med_t2.is_some() {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!(
                "{} sides in >=15 min games: median T2 {} (never {t2_never}), T3 {} (never {t3_never}), \
                 experimental {} (never {exp_never})",
                long.len(),
                mmss(med_t2.unwrap_or(0)),
                mmss(med_t3.unwrap_or(0)),
                mmss(med_exp.unwrap_or(0))
            ),
        });
        // 6. Retreat & regroup: pushes that go wrong should sometimes break off.
        let attacks: u32 = hard.iter().map(|s| s.behaviour.attacks).sum();
        let retreats: u32 = hard.iter().map(|s| s.behaviour.retreats).sum();
        let stalls: u32 = hard.iter().map(|s| s.behaviour.stalls).sum();
        checks.push(Check {
            name: "retreat & regroup",
            verdict: if attacks == 0 {
                Verdict::Fail
            } else if retreats > 0 {
                Verdict::Pass
            } else {
                Verdict::Warn
            },
            detail: format!("{attacks} pushes, {retreats} retreats, {stalls} stalled pushes re-targeted"),
        });
        // 7. Commander safety: ACU deaths far from home are the suicide signal.
        let deaths: Vec<&SideReport> = hard.iter().copied().filter(|s| s.acu_death_tick > 0).collect();
        let away_deaths = deaths.iter().filter(|s| s.acu_death_dist > 120).count();
        let acu_retreats: u32 = hard.iter().map(|s| s.behaviour.acu_retreats).sum();
        checks.push(Check {
            name: "commander safety",
            verdict: if deaths.is_empty() {
                Verdict::Warn
            } else if pct_of(away_deaths, deaths.len()) <= 34.0 {
                Verdict::Pass
            } else if pct_of(away_deaths, deaths.len()) <= 60.0 {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!(
                "{} ACU deaths, {away_deaths} of them >120 m from home ({:.0} %), {acu_retreats} ACU fall-backs",
                deaths.len(),
                pct_of(away_deaths, deaths.len())
            ),
        });
        // 8. Adjacency & shields in developed bases.
        let developed: Vec<&SideReport> =
            hard_games.iter().filter(|m| m.ticks >= 10 * TICKS_PER_MIN).flat_map(|m| m.sides.iter()).collect();
        let adj_ok = developed.iter().filter(|s| s.adj_end >= 1).count();
        let shield_ok = developed.iter().filter(|s| s.shields_built >= 1).count();
        checks.push(Check {
            name: "adjacency & shields",
            verdict: if developed.is_empty() {
                Verdict::Warn
            } else if pct_of(adj_ok, developed.len()) >= 50.0 {
                Verdict::Pass
            } else if adj_ok > 0 {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!(
                "{} sides in >=10 min games: adjacency-buffed structures in {adj_ok} ({:.0} %), \
                 a shield built in {shield_ok} ({:.0} %)",
                developed.len(),
                pct_of(adj_ok, developed.len()),
                pct_of(shield_ok, developed.len())
            ),
        });
        // 9. Counter-battery reaction (Ai.ReactArty): facing real artillery -> own artillery.
        let (mut faced, mut answered) = (0usize, 0usize);
        for m in &hard_games {
            for side in 0..2 {
                if m.sides[side].behaviour.enemy_arty_dps >= 25 {
                    faced += 1;
                    if m.sides[side].arty_built >= 3 {
                        answered += 1;
                    }
                }
            }
        }
        checks.push(Check {
            name: "counter-battery reaction",
            verdict: if faced == 0 {
                Verdict::Warn
            } else if pct_of(answered, faced) >= 50.0 {
                Verdict::Pass
            } else if pct_of(answered, faced) >= 25.0 {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!(
                ">=3 own artillery built in {answered}/{faced} sides that saw >=25 enemy arty DPS ({:.0} %)",
                pct_of(answered, faced)
            ),
        });
    }
    // 10. Difficulty ladder vs the scripted human stand-ins (owner's own win rate per
    //     level is the real measure and is still outstanding; this is the scripted proxy).
    let ladder = |a: &str, b: &str| -> Option<(u32, u32, u32)> {
        let (mut w, mut l, mut d) = (0, 0, 0);
        for m in matches {
            let Some((x, y)) = m.matchup.split_once(':') else { continue };
            let side = if x == a {
                0
            } else if y == a {
                1
            } else {
                continue;
            };
            let other = if side == 0 { y } else { x };
            if other != b {
                continue;
            }
            match m.winner {
                Some(s) if s == side => w += 1,
                Some(_) => l += 1,
                None => d += 1,
            }
        }
        if w + l + d == 0 { None } else { Some((w, l, d)) }
    };
    if let Some((w, l, d)) = ladder("easy", "standin-weak") {
        let pct = pct_of(w as usize, (w + l + d) as usize);
        checks.push(Check {
            name: "ladder: easy loses to a beginner",
            verdict: if pct < 50.0 && l > w { Verdict::Pass } else { Verdict::Warn },
            detail: format!("easy vs standin-weak {w}-{l}-{d} (easy wins {pct:.0} %)"),
        });
    }
    if let Some((w, l, d)) = ladder("hard", "standin-strong") {
        let pct = pct_of(w as usize, (w + l + d) as usize);
        checks.push(Check {
            name: "ladder: hard beats a good player",
            verdict: if pct >= 50.0 && w >= l {
                Verdict::Pass
            } else if pct >= 35.0 {
                Verdict::Warn
            } else {
                Verdict::Fail
            },
            detail: format!("hard vs standin-strong {w}-{l}-{d} (hard wins {pct:.0} %)"),
        });
    }
    checks
}

fn side_json(s: &SideReport) -> String {
    format!(
        "{{\"first_factory\":{},\"first_t2\":{},\"first_t3\":{},\"first_exp\":{},\"first_shield\":{},\
         \"mex_at_3min\":{},\"mex_peak\":{},\"mobile\":{},\"arty\":{},\"fast\":{},\"shields\":{},\
         \"acu_min_hp_pct\":{},\"acu_max_dist\":{},\"acu_death_tick\":{},\"acu_death_dist\":{},\
         \"adj_end\":{},\"structures_end\":{},\"income_end\":{},\
         \"attacks\":{},\"defends\":{},\"retreats\":{},\"raids\":{},\"scouts_lost\":{},\
         \"acu_retreats\":{},\"stalls\":{},\"enemy_arty_dps\":{}}}",
        s.first_factory,
        s.first_t2_factory,
        s.first_t3_factory,
        s.first_exp,
        s.first_shield,
        s.mex_at_3min,
        s.mex_peak,
        s.mobile_built,
        s.arty_built,
        s.fast_built,
        s.shields_built,
        s.acu_min_hp_pct,
        s.acu_max_dist,
        s.acu_death_tick,
        s.acu_death_dist,
        s.adj_end,
        s.structures_end,
        s.income_end,
        s.behaviour.attacks,
        s.behaviour.defends,
        s.behaviour.retreats,
        s.behaviour.raids,
        s.behaviour.scouts_lost,
        s.behaviour.acu_retreats,
        s.behaviour.stalls,
        s.behaviour.enemy_arty_dps,
    )
}

/// Human-readable report (checks first, then the per-match table).
pub fn render(matches: &[MatchReport], checks: &[Check]) -> String {
    let mut out = String::new();
    out.push_str("ai-report: does the AI play like an opponent? (Phase 155)\n");
    out.push_str(&format!("{} match(es); sanity checks:\n", matches.len()));
    let (mut pass, mut warn, mut fail) = (0, 0, 0);
    for c in checks {
        match c.verdict {
            Verdict::Pass => pass += 1,
            Verdict::Warn => warn += 1,
            Verdict::Fail => fail += 1,
        }
        out.push_str(&format!("  [{}] {:<34} {}\n", c.verdict.name(), c.name, c.detail));
    }
    out.push_str(&format!("  SANITY: {pass} pass, {warn} warn, {fail} fail\n"));
    out.push_str("  (owner play check per difficulty level: awaiting owner)\n");
    out.push_str(
        "  T2/T3 = first T2/T3 factory, EXP = first experimental, mex = extractors at 3:00 / peak,\n  \
         A/D/R = attacks / defends / retreats, arty = own artillery built (enemy arty DPS seen),\n  \
         ACU = death tick or min HP %, adj = adjacency-buffed / structures at end\n",
    );
    for m in matches {
        let result = match m.winner {
            Some(0) => "left win ",
            Some(_) => "right win",
            None => "draw/limit",
        };
        out.push_str(&format!(
            "{:<9} seed {:<3} {:<24} {} {} hash {:016x}\n",
            m.map,
            m.seed,
            m.matchup,
            result,
            mmss(m.ticks),
            m.hash
        ));
        for (i, s) in m.sides.iter().enumerate() {
            let acu = if s.acu_death_tick > 0 {
                format!("died {} @{}m", mmss(s.acu_death_tick), s.acu_death_dist)
            } else {
                format!("min {}% hp", s.acu_min_hp_pct)
            };
            out.push_str(&format!(
                "  a{i}: fac {} T2 {} T3 {} EXP {} | mex {}/{} | built {} (arty {}, fast {}) | \
                 A/D/R {}/{}/{} raids {} stalls {} | ACU {} (retreats {}) | shield {} x{} | adj {}/{} | \
                 arty-seen {} dps | inc {} m/s\n",
                mmss(s.first_factory),
                mmss(s.first_t2_factory),
                mmss(s.first_t3_factory),
                mmss(s.first_exp),
                s.mex_at_3min,
                s.mex_peak,
                s.mobile_built,
                s.arty_built,
                s.fast_built,
                s.behaviour.attacks,
                s.behaviour.defends,
                s.behaviour.retreats,
                s.behaviour.raids,
                s.behaviour.stalls,
                acu,
                s.behaviour.acu_retreats,
                mmss(s.first_shield),
                s.shields_built,
                s.adj_end,
                s.structures_end,
                s.behaviour.enemy_arty_dps,
                s.income_end,
            ));
        }
    }
    out
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i).map(String::as_str).ok_or_else(|| format!("{flag} needs a value"))
}

/// `farust ai-report ...`
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps = DEFAULT_MAPS.to_string();
    let mut seeds = "1".to_string();
    let mut matchups_s = DEFAULT_MATCHUPS.to_string();
    let mut factions_s = "uef:uef".to_string();
    let mut max_ticks = 18_000u64;
    let mut threads = jobs::default_thread_count();
    let mut json: Option<PathBuf> = None;
    let mut quick = false;
    let mut i = 2;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--maps" => maps = value(args, &mut i, a)?.into(),
            "--seeds" => seeds = value(args, &mut i, a)?.into(),
            "--matchups" => matchups_s = value(args, &mut i, a)?.into(),
            "--factions" => factions_s = value(args, &mut i, a)?.into(),
            "--max-ticks" => max_ticks = value(args, &mut i, a)?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => threads = value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1),
            "--json" => json = Some(value(args, &mut i, a)?.into()),
            "--quick" => quick = true,
            "--mod" | "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for ai-report")),
            p => {
                if game_dir.is_some() {
                    return Err(format!("unexpected argument '{p}'"));
                }
                game_dir = Some(PathBuf::from(p));
            }
        }
        i += 1;
    }
    if quick {
        if maps == DEFAULT_MAPS {
            maps = "SCMP_013,SCMP_019,SCMP_023".into();
        }
        if max_ticks == 18_000 {
            max_ticks = 9_000;
        }
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir)?;
    let (fa, fb) = factions_s.split_once(':').ok_or("--factions expects A:B")?;
    let factions = (
        catalog.faction_index(fa).ok_or_else(|| format!("unknown faction '{fa}'"))?,
        catalog.faction_index(fb).ok_or_else(|| format!("unknown faction '{fb}'"))?,
    );
    let seed_list = parse_seed_list(&seeds)?;
    let mut map_ctx = Vec::new();
    for id in maps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        map_ctx.push(MapContext::load(&game_dir, id)?);
    }
    if map_ctx.is_empty() {
        return Err("--maps lists no maps".into());
    }
    let mut matchups: Vec<(Contestant, Contestant)> = Vec::new();
    for pair in matchups_s.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (a, b) = pair.split_once(':').ok_or_else(|| format!("--matchups entry '{pair}' expects A:B"))?;
        matchups.push((Contestant::parse(a)?, Contestant::parse(b)?));
    }
    if matchups.is_empty() {
        return Err("--matchups lists no matchups".into());
    }
    // Spec order is the report order: map, seed, matchup.
    let mut specs: Vec<(usize, u64, usize)> = Vec::new();
    for map in 0..map_ctx.len() {
        for &seed in &seed_list {
            for mu in 0..matchups.len() {
                specs.push((map, seed, mu));
            }
        }
    }
    println!(
        "ai-report: {} games | maps {maps} | seeds {seeds} | matchups {matchups_s} | factions {factions_s} | \
         max {max_ticks} ticks | {threads} threads",
        specs.len()
    );
    let t0 = Instant::now();
    let reports: Vec<MatchReport> = jobs::par_map_ordered(&specs, threads, |_, &(map, seed, mu)| {
        let (left, right) = &matchups[mu];
        let w = Skirmish::on_map(catalog.clone(), &map_ctx[map], &[(0, factions.0), (1, factions.1)], seed)?
            .with_options(options);
        let mut r = play_report_game(w, left, right, max_ticks);
        r.map = map_ctx[map].map_id.clone();
        Ok(r)
    })
    .into_iter()
    .collect::<Result<_, String>>()?;
    let checks = evaluate(&reports);
    print!("{}", render(&reports, &checks));
    println!("ai-report: {} games in {:.1}s", reports.len(), t0.elapsed().as_secs_f64());
    if let Some(path) = json {
        let mut rows = Vec::new();
        for m in &reports {
            rows.push(format!(
                "{{\"map\":\"{}\",\"seed\":{},\"matchup\":\"{}\",\"winner\":{},\"ticks\":{},\"hash\":\"{:016x}\",\"sides\":[{},{}]}}",
                m.map,
                m.seed,
                m.matchup,
                m.winner.map(|w| w.to_string()).unwrap_or_else(|| "null".into()),
                m.ticks,
                m.hash,
                side_json(&m.sides[0]),
                side_json(&m.sides[1]),
            ));
        }
        let check_rows: Vec<String> = checks
            .iter()
            .map(|c| {
                format!(
                    "{{\"name\":\"{}\",\"verdict\":\"{}\",\"detail\":\"{}\"}}",
                    c.name,
                    c.verdict.name(),
                    c.detail.replace('\\', "\\\\").replace('"', "\\\"")
                )
            })
            .collect();
        let doc = format!("{{\"matches\":[{}],\"checks\":[{}]}}\n", rows.join(","), check_rows.join(","));
        std::fs::write(&path, doc).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("ai-report: json written to {}", path.display());
    }
    let _ = std::io::stdout().flush();
    Ok(())
}

// ---------------------------------------------------------------------------
// Phase 131: strategy-portfolio measurement (`farust ai-plans`)
// ---------------------------------------------------------------------------

/// One template's measured signature and score against current `hard`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanSignature {
    pub faction: String,
    pub plan: String,
    pub games: usize,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
    /// Wins + half the draws, in percent (the Phase 131 exit bar is 40 %).
    pub score_pct: f64,
    pub med_t2: Option<u64>,
    pub med_t3: Option<u64>,
    pub mex_at_3min: f64,
    pub arty_share_pct: f64,
    pub fast_share_pct: f64,
    pub raids_per_game: f64,
    pub attacks_per_game: f64,
    /// Distinct from the `hard` sides of the same games (timings or composition).
    pub distinct: bool,
}

fn share_pct(part: u32, whole: u32) -> f64 {
    100.0 * part as f64 / whole.max(1) as f64
}

/// Signature of the plan sides in `games` (each entry pairs a match with the side the
/// plan played; the other side is current `hard`).
pub fn plan_signature(faction: &str, plan: &str, games: &[(MatchReport, usize)]) -> PlanSignature {
    let (mut wins, mut losses, mut draws) = (0, 0, 0);
    let (mut t2, mut t3, mut ht2) = (Vec::new(), Vec::new(), Vec::new());
    let (mut mex3, mut hmex3) = (0f64, 0f64);
    let (mut mob, mut arty, mut fast, mut hmob, mut harty, mut hfast) = (0, 0, 0, 0, 0, 0);
    let (mut raids, mut attacks, mut hraids, mut hattacks) = (0f64, 0f64, 0f64, 0f64);
    for (m, side) in games {
        let (s, h) = (&m.sides[*side], &m.sides[1 - side]);
        match m.winner {
            Some(w) if w as usize == *side => wins += 1,
            Some(_) => losses += 1,
            None => draws += 1,
        }
        t2.push(s.first_t2_factory);
        t3.push(s.first_t3_factory);
        ht2.push(h.first_t2_factory);
        mex3 += s.mex_at_3min as f64;
        hmex3 += h.mex_at_3min as f64;
        mob += s.mobile_built;
        arty += s.arty_built;
        fast += s.fast_built;
        hmob += h.mobile_built;
        harty += h.arty_built;
        hfast += h.fast_built;
        raids += s.behaviour.raids as f64;
        attacks += s.behaviour.attacks as f64;
        hraids += h.behaviour.raids as f64;
        hattacks += h.behaviour.attacks as f64;
    }
    let n = games.len().max(1) as f64;
    let (med_t2, _) = median_never(&t2);
    let (med_ht2, _) = median_never(&ht2);
    let (arty_share, harty_share) = (share_pct(arty, mob), share_pct(harty, hmob));
    let (fast_share, hfast_share) = (share_pct(fast, mob), share_pct(hfast, hmob));
    let distinct = !games.is_empty()
        && (med_t2.zip(med_ht2).is_some_and(|(a, b)| a.abs_diff(b) >= TICKS_PER_MIN)
            || (arty_share - harty_share).abs() >= 8.0
            || (fast_share - hfast_share).abs() >= 8.0
            || (raids - hraids).abs() / n >= 1.5
            || (attacks - hattacks).abs() / n >= 1.0
            || (mex3 - hmex3).abs() / n >= 0.75);
    PlanSignature {
        faction: faction.into(),
        plan: plan.into(),
        games: games.len(),
        wins,
        losses,
        draws,
        score_pct: 100.0 * (wins as f64 + 0.5 * draws as f64) / n,
        med_t2,
        med_t3: median_never(&t3).0,
        mex_at_3min: mex3 / n,
        arty_share_pct: arty_share,
        fast_share_pct: fast_share,
        raids_per_game: raids / n,
        attacks_per_game: attacks / n,
        distinct,
    }
}

/// `farust ai-plans ...` — the Phase 131 exit tool: `--list` prints the portfolio;
/// otherwise every template plays `--games` faction-mirror games against current
/// `hard` (sides swapped every other game) and its signature + score are printed.
pub fn cmd_plans(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps = DEFAULT_MAPS.to_string();
    let mut games = 100usize;
    let mut max_ticks = 18_000u64;
    let mut threads = jobs::default_thread_count();
    let mut json: Option<PathBuf> = None;
    let mut list = false;
    let mut only: Option<Vec<String>> = None;
    let mut i = 2;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--maps" => maps = value(args, &mut i, a)?.into(),
            "--games" => games = value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --games")?.max(1),
            "--max-ticks" => max_ticks = value(args, &mut i, a)?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => threads = value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1),
            "--json" => json = Some(value(args, &mut i, a)?.into()),
            "--plans" => {
                only = Some(value(args, &mut i, a)?.split(',').map(|s| s.trim().to_ascii_lowercase()).collect())
            }
            "--list" => list = true,
            "--mod" | "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for ai-plans")),
            p => {
                if game_dir.is_some() {
                    return Err(format!("unexpected argument '{p}'"));
                }
                game_dir = Some(PathBuf::from(p));
            }
        }
        i += 1;
    }
    let portfolio = crate::skirmish_ai::strategy_portfolio();
    let templates: Vec<&crate::skirmish_ai::StrategyTemplate> = portfolio
        .iter()
        .filter(|t| {
            only.as_ref().is_none_or(|o| o.contains(&t.name) || o.contains(&format!("{}:{}", t.faction, t.name)))
        })
        .collect();
    if templates.is_empty() {
        return Err("ai-plans: no templates match --plans".into());
    }
    if list {
        let hard = crate::skirmish_ai::Profile::of(crate::skirmish_ai::Difficulty::Hard);
        println!("ai-plans: {} strategy templates (Phase 131 portfolio, knobs over tuned hard)", templates.len());
        for f in crate::skirmish_ai::PORTFOLIO_FACTIONS {
            println!("  {f}: {} templates", templates.iter().filter(|t| t.faction == f).count());
        }
        for t in &templates {
            let diff: Vec<String> = crate::skirmish_ai::Profile::KNOBS
                .iter()
                .filter(|k| t.profile.knob(k) != hard.knob(k))
                .map(|k| format!("{k}={}", t.profile.knob(k).unwrap_or(0)))
                .collect();
            println!("  {:<9} {:<15} {}", t.faction, t.name, diff.join(" "));
        }
        return Ok(());
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir)?;
    let mut map_ctx = Vec::new();
    for id in maps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        map_ctx.push(MapContext::load(&game_dir, id)?);
    }
    if map_ctx.is_empty() {
        return Err("--maps lists no maps".into());
    }
    let hard = Contestant::parse("hard")?;
    let plans: Vec<Contestant> =
        templates.iter().map(|t| Contestant::parse(&format!("plan/{}", t.name))).collect::<Result<_, _>>()?;
    let faction_idx: Vec<usize> = templates
        .iter()
        .map(|t| catalog.faction_index(&t.faction).ok_or_else(|| format!("unknown faction '{}'", t.faction)))
        .collect::<Result<_, _>>()?;
    // Specs: (template, game) — map and seed cycle, sides swap every other game.
    let specs: Vec<(usize, usize)> = (0..templates.len()).flat_map(|t| (0..games).map(move |g| (t, g))).collect();
    println!(
        "ai-plans: {} templates x {games} games vs hard | maps {maps} | max {max_ticks} ticks | {threads} threads",
        templates.len()
    );
    let t0 = Instant::now();
    let reports: Vec<(usize, MatchReport, usize)> = jobs::par_map_ordered(&specs, threads, |_, &(t, g)| {
        let map = g % map_ctx.len();
        let seed = 1 + (g / map_ctx.len()) as u64;
        let f = faction_idx[t];
        let w = Skirmish::on_map(catalog.clone(), &map_ctx[map], &[(0, f), (1, f)], seed)?.with_options(options);
        let (left, right, side) = if g % 2 == 0 { (&plans[t], &hard, 0usize) } else { (&hard, &plans[t], 1usize) };
        let mut r = play_report_game(w, left, right, max_ticks);
        r.map = map_ctx[map].map_id.clone();
        Ok((t, r, side))
    })
    .into_iter()
    .collect::<Result<_, String>>()?;
    let mut sigs = Vec::new();
    for (t, tpl) in templates.iter().enumerate() {
        let mine: Vec<(MatchReport, usize)> =
            reports.iter().filter(|(x, _, _)| *x == t).map(|(_, r, s)| (r.clone(), *s)).collect();
        sigs.push(plan_signature(&tpl.faction, &tpl.name, &mine));
    }
    println!("ai-plans: strategy portfolio vs current hard (Phase 131; exit bar: score >= 40 %, distinct signature)");
    let (mut pass, mut fail) = (0, 0);
    for s in &sigs {
        let ok = s.score_pct >= 40.0 && s.distinct;
        if ok {
            pass += 1;
        } else {
            fail += 1;
        }
        println!(
            "  [{}] {:<9} {:<15} {} games {}-{}-{} score {:>5.1} % | T2 {} T3 {} mex@3 {:.1} | arty {:>4.0} % fast {:>4.0} % | raids/g {:.1} attacks/g {:.1}{}",
            if ok { "PASS" } else { "FAIL" },
            s.faction,
            s.plan,
            s.games,
            s.wins,
            s.losses,
            s.draws,
            s.score_pct,
            mmss(s.med_t2.unwrap_or(0)),
            mmss(s.med_t3.unwrap_or(0)),
            s.mex_at_3min,
            s.arty_share_pct,
            s.fast_share_pct,
            s.raids_per_game,
            s.attacks_per_game,
            if s.distinct { "" } else { " | signature NOT distinct from hard" },
        );
    }
    println!("ai-plans: {pass} pass, {fail} fail of {} templates", sigs.len());
    println!("ai-plans: {} games in {:.1}s", reports.len(), t0.elapsed().as_secs_f64());
    if let Some(path) = json {
        let rows: Vec<String> = sigs
            .iter()
            .map(|s| {
                format!(
                    "{{\"faction\":\"{}\",\"plan\":\"{}\",\"games\":{},\"wins\":{},\"losses\":{},\"draws\":{},\
                     \"score_pct\":{:.1},\"med_t2\":{},\"med_t3\":{},\"mex_at_3min\":{:.2},\"arty_share_pct\":{:.1},\
                     \"fast_share_pct\":{:.1},\"raids_per_game\":{:.2},\"attacks_per_game\":{:.2},\"distinct\":{}}}",
                    s.faction,
                    s.plan,
                    s.games,
                    s.wins,
                    s.losses,
                    s.draws,
                    s.score_pct,
                    s.med_t2.map_or("null".into(), |v| v.to_string()),
                    s.med_t3.map_or("null".into(), |v| v.to_string()),
                    s.mex_at_3min,
                    s.arty_share_pct,
                    s.fast_share_pct,
                    s.raids_per_game,
                    s.attacks_per_game,
                    s.distinct,
                )
            })
            .collect();
        std::fs::write(&path, format!("{{\"plans\":[{}]}}\n", rows.join(",")))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        println!("ai-plans: json written to {}", path.display());
    }
    let _ = std::io::stdout().flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::tests::test_world;
    use crate::skirmish_ai::Difficulty;

    fn side() -> SideReport {
        SideReport {
            first_factory: 300,
            first_t2_factory: 6_000,
            mex_at_3min: 4,
            mex_peak: 8,
            mobile_built: 40,
            arty_built: 5,
            fast_built: 2,
            shields_built: 1,
            first_shield: 7_000,
            acu_min_hp_pct: 60,
            adj_end: 3,
            structures_end: 20,
            behaviour: Behaviour {
                attacks: 3,
                defends: 2,
                retreats: 1,
                raids: 1,
                enemy_arty_dps: 60,
                ..Behaviour::default()
            },
            ..SideReport::default()
        }
    }

    #[test]
    fn plan_signature_scores_from_the_plan_side_and_detects_distinctness() {
        // Phase 131: the plan side techs a minute later and builds far more artillery
        // than the hard side; a win and a draw score 75 %.
        let mut plan_side = side();
        plan_side.first_t2_factory += TICKS_PER_MIN;
        plan_side.arty_built = 20;
        plan_side.behaviour.raids = 6;
        let win = MatchReport {
            map: "TEST".into(),
            seed: 1,
            matchup: "plan/rush:hard".into(),
            winner: Some(1),
            ticks: 9_000,
            hash: 1,
            sides: [side(), plan_side],
        };
        let mut draw = win.clone();
        draw.winner = None;
        draw.sides = [plan_side, side()];
        let sig = plan_signature("uef", "rush", &[(win, 1), (draw, 0)]);
        assert_eq!((sig.wins, sig.losses, sig.draws), (1, 0, 1));
        assert_eq!(sig.score_pct, 75.0);
        assert!(sig.distinct, "later T2 + artillery share + raids differ from hard");
        // Identical sides are, by construction, not a distinct signature.
        let mirror = MatchReport { winner: Some(0), sides: [side(), side()], ..plan_signature_game() };
        assert!(!plan_signature("uef", "rush", &[(mirror, 0)]).distinct);
    }

    fn plan_signature_game() -> MatchReport {
        MatchReport {
            map: "TEST".into(),
            seed: 1,
            matchup: "plan/rush:hard".into(),
            winner: None,
            ticks: 9_000,
            hash: 1,
            sides: [side(), side()],
        }
    }

    #[test]
    fn median_ignores_never_and_counts_it() {
        assert_eq!(median_never(&[0, 100, 300, 200]), (Some(200), 1));
        assert_eq!(median_never(&[0, 0]), (None, 2));
        assert_eq!(median_never(&[]), (None, 0));
    }

    #[test]
    fn evaluate_passes_a_sensible_side_and_fails_a_passive_one() {
        let good = MatchReport {
            map: "TEST".into(),
            seed: 1,
            matchup: "hard:hard".into(),
            winner: Some(0),
            ticks: 20 * TICKS_PER_MIN,
            hash: 1,
            sides: [side(), side()],
        };
        let checks = evaluate(std::slice::from_ref(&good));
        let by_name = |n: &str| checks.iter().find(|c| c.name == n).unwrap_or_else(|| panic!("{n} in {checks:?}"));
        assert_eq!(by_name("opening build order").verdict, Verdict::Pass);
        assert_eq!(by_name("expansion").verdict, Verdict::Pass);
        assert_eq!(by_name("scouting").verdict, Verdict::Pass);
        assert_eq!(by_name("reaction to raids").verdict, Verdict::Pass);
        assert_eq!(by_name("retreat & regroup").verdict, Verdict::Pass);
        assert_eq!(by_name("counter-battery reaction").verdict, Verdict::Pass);

        let mut passive = good.clone();
        passive.sides = [SideReport::default(), SideReport::default()];
        let checks = evaluate(std::slice::from_ref(&passive));
        let by_name = |n: &str| checks.iter().find(|c| c.name == n).unwrap_or_else(|| panic!("{n} in {checks:?}"));
        assert_eq!(by_name("opening build order").verdict, Verdict::Fail);
        assert_eq!(by_name("expansion").verdict, Verdict::Fail);
        assert_eq!(by_name("scouting").verdict, Verdict::Fail);
        assert_eq!(by_name("retreat & regroup").verdict, Verdict::Fail);
    }

    #[test]
    fn ladder_reads_matchup_winners_from_either_side() {
        let mk = |matchup: &str, winner: Option<u8>| MatchReport {
            map: "T".into(),
            seed: 1,
            matchup: matchup.into(),
            winner,
            ticks: 100,
            hash: 0,
            sides: [SideReport::default(); 2],
        };
        let matches = vec![
            mk("easy:standin-weak", Some(1)),
            mk("standin-weak:easy", Some(0)),
            mk("hard:standin-strong", Some(0)),
            mk("standin-strong:hard", Some(1)),
        ];
        let checks = evaluate(&matches);
        assert!(checks.iter().any(|c| c.name.starts_with("ladder: easy") && c.verdict == Verdict::Pass), "{checks:?}");
        assert!(checks.iter().any(|c| c.name.starts_with("ladder: hard") && c.verdict == Verdict::Pass), "{checks:?}");
    }

    /// Debug trace (not a test of record): hard AI on one FA map, printing mex geometry
    /// and engineer orders. `TRACE_MAP=SCMP_023 cargo test ai_trace -- --ignored --nocapture`.
    #[test]
    #[ignore = "probe: hard-AI debug trace on one FA map"]
    fn ai_trace() {
        use crate::skirmish::{Catalog, MapContext};
        use crate::skirmish_ai::ScriptedAi;
        let game_dir = crate::scd::default_game_dir();
        let cat = Catalog::load(&game_dir).unwrap();
        let map_id = std::env::var("TRACE_MAP").unwrap_or_else(|_| "SCMP_023".into());
        let map = MapContext::load(&game_dir, &map_id).unwrap();
        let diff: Difficulty = std::env::var("TRACE_AI").unwrap_or_else(|_| "hard".into()).parse().unwrap();
        let facs: Vec<usize> = std::env::var("TRACE_FACTIONS")
            .unwrap_or_else(|_| "uef,uef".into())
            .split(',')
            .map(|k| cat.faction_index(k.trim()).unwrap())
            .collect();
        let seed: u64 = std::env::var("TRACE_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
        let until: u64 = std::env::var("TRACE_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(2_400);
        let mut w = Skirmish::on_map(cat, &map, &[(0, facs[0]), (1, facs[1 % facs.len()])], seed).unwrap();
        let start = w.army(0).unwrap().start;
        eprintln!("start0 {start:?}; mass points by distance (m):");
        let mut pts: Vec<(i64, usize, (i64, i64))> = w
            .mass_points()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let (dx, dy) = ((m.0 - start.0) as i128, (m.1 - start.1) as i128);
                (crate::skirmish::isqrt(dx * dx + dy * dy) / SCALE, i, *m)
            })
            .collect();
        pts.sort();
        for (d, i, m) in &pts {
            eprintln!("  mex {i} at ({}, {}) dist {d} m", m.0 / SCALE, m.1 / SCALE);
        }
        let mut ais = [ScriptedAi::with_difficulty(0, diff), ScriptedAi::with_difficulty(1, diff)];
        let who: u8 = std::env::var("TRACE_ARMY").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        while w.tick() < until && w.result().is_none() {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            if w.tick().is_multiple_of(300) {
                let a = w.army(who).unwrap();
                let fac_busy = w
                    .units()
                    .filter(|u| {
                        u.alive
                            && u.army == who
                            && u.role.is_factory()
                            && (u.build.is_some() || !u.production.is_empty())
                    })
                    .count();
                let fac_all = w.units().filter(|u| u.alive && u.army == who && u.role.is_factory()).count();
                let mex = w.units().filter(|u| u.alive && u.army == who && u.role == Role::Extractor).count();
                eprintln!(
                    "t{} mass {}/{} (+{}/s) energy {} (+{}/s) fac {}/{} mex {} units {} ai: {}",
                    w.tick(),
                    a.mass / SCALE,
                    a.mass_cap / SCALE,
                    a.income_mass / 100,
                    a.energy / SCALE,
                    a.income_energy / 100,
                    fac_busy,
                    fac_all,
                    mex,
                    w.units().filter(|u| u.alive && u.army == who).count(),
                    ais[who as usize].army_status(&w)
                );
                for u in
                    w.units().filter(|u| u.alive && u.army == who && matches!(u.role, Role::Engineer | Role::Commander))
                {
                    eprintln!(
                        "  {} {} at ({}, {}) orders {:?} build {:?}",
                        u.type_id,
                        u.id,
                        u.pos.x / SCALE,
                        u.pos.y / SCALE,
                        u.orders.front(),
                        u.build.as_ref().map(|b| &b.unit_type)
                    );
                }
            }
        }
    }

    /// Phase 155 exit on FA data (skipped without it): the hard AI is not trapped on
    /// Varga Pass (SCMP_023 — before the fix both sides sat at one extractor and
    /// 3 mass/s for 15 minutes), it techs to T2, and on Winter Duel its single raider
    /// actually raids (before the fix the raid-group minimum could never be met).
    #[test]
    fn phase155_hard_plays_varga_pass_and_winter_duel_on_fa_data() {
        use crate::skirmish::{Catalog, MapContext};
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(cat) = Catalog::load(&game_dir) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let hard = Contestant::level(Difficulty::Hard);
        for (map_id, what) in [("SCMP_023", "Varga Pass"), ("SCMP_013", "Winter Duel")] {
            let Ok(map) = MapContext::load(&game_dir, map_id) else {
                return crate::test_support::skip::skip_no_fa();
            };
            let w = Skirmish::on_map(cat.clone(), &map, &[(0, 0), (1, 0)], 1).unwrap();
            // 20 min: on the merged tree Varga's second side techs at ~15:02.
            let r = play_report_game(w, &hard, &hard, 12_000);
            for (i, s) in r.sides.iter().enumerate() {
                // Phase 206: a side beaten before the end (no structure left) is judged by its
                // expansion alone — its end income only says how long it lasted. On Winter
                // Duel side 0 wins before 20 minutes under rules 42 (side 1 had 21 m/s left)
                // and rules 43 (1 m/s left; peak 8 extractors).
                // Rules 55 (SEB-143): pushes with a spotter break bases sooner; on Varga Pass
                // side 0 (14 extractors at its peak) is razed to its last structure by 20:00.
                let beaten = s.structures_end <= 1;
                assert!(
                    s.mex_peak >= 6 && (beaten || s.income_end >= 10),
                    "{what} side {i} expanded (mex peak {}, income {} m/s): {s:?}",
                    s.mex_peak,
                    s.income_end
                );
                assert!(s.first_t2_factory > 0, "{what} side {i} teched to T2: {s:?}");
            }
            if map_id == "SCMP_013" {
                let raids: u32 = r.sides.iter().map(|s| s.behaviour.raids).sum();
                assert!(raids >= 1, "hard raided on {what}: {:?}", r.sides);
            }
        }
    }

    /// End to end on the synthetic catalog: two hard AIs build, expand and fight, and the
    /// watcher sees it (deterministic: the same seed reports the same hash twice).
    #[test]
    fn report_game_observes_a_real_match_deterministically() {
        let hard = Contestant::level(Difficulty::Hard);
        let normal = Contestant::level(Difficulty::Normal);
        let a = play_report_game(test_world(4242), &hard, &normal, 6_000);
        let b = play_report_game(test_world(4242), &hard, &normal, 6_000);
        assert_eq!(a.hash, b.hash);
        assert_eq!(a.sides, b.sides);
        assert!(a.sides[0].first_factory > 0, "hard side built a factory: {:?}", a.sides[0]);
        assert!(a.sides[0].mobile_built > 0, "hard side built units: {:?}", a.sides[0]);
        assert!(a.sides[0].mex_peak >= 1, "hard side held a mex: {:?}", a.sides[0]);
        let text = render(std::slice::from_ref(&a), &evaluate(std::slice::from_ref(&a)));
        assert!(text.contains("SANITY:"), "{text}");
        assert!(text.contains("awaiting owner"), "{text}");
    }
}
