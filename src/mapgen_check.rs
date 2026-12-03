//! Phase 102 exit harness: `farust mapgen-check --seeds 1-100 --sizes 5,10,20`.
//!
//! For every (seed, size) it generates a map (player count and style cycle with the seed so all
//! of 2–8 players and every style are covered), runs `map-lint` (0 errors required), measures
//! fairness from the written files — per spawn, the mass points, hydrocarbons and prop reclaim
//! mass (real `ReclaimMassMax` values from `env.scd`) within the reach radius (half the smallest
//! spawn distance); the largest relative spread per category must stay under the tolerance — and
//! plays hard-vs-hard AI on every spawn (two teams on team maps, else free for all) up to a tick
//! cap. "Completes" = the game ends (victory or the cap) without a panic, and a second run of the
//! same game on a 2-thread sim pool ends on the same state hash (no desync).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::mapgen::{self, Spec, Style};
use crate::skirmish::{ArmySetup, Catalog, GameResult, MapContext, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const FACTIONS: [&str; 4] = ["uef", "aeon", "cybran", "seraphim"];

#[derive(Debug, Clone, Default)]
pub struct Fairness {
    pub reach: f64,
    /// Per spawn: (mass points, hydrocarbons, reclaim mass).
    pub per_spawn: Vec<(usize, usize, f64)>,
    /// Relative spread `(max - min) / max` per category (0 when the category is empty).
    pub delta: [f64; 3],
}

impl Fairness {
    pub fn worst(&self) -> f64 {
        self.delta.iter().copied().fold(0.0, f64::max)
    }
}

/// Fairness of a loaded map (see the module docs).
pub fn fairness(ctx: &MapContext) -> Fairness {
    let s = crate::sim::SCALE as f64;
    let spawns: Vec<(f64, f64)> = ctx.starts.iter().map(|(_, p)| (p.0 as f64 / s, p.1 as f64 / s)).collect();
    let reach = mapgen::reach_radius(&spawns);
    let within = |p: (i64, i64), sp: (f64, f64)| ((p.0 as f64 / s - sp.0).hypot(p.1 as f64 / s - sp.1)) <= reach;
    let per_spawn: Vec<(usize, usize, f64)> = spawns
        .iter()
        .map(|&sp| {
            (
                ctx.mass_points.iter().filter(|&&p| within(p, sp)).count(),
                ctx.hydro_points.iter().filter(|&&p| within(p, sp)).count(),
                ctx.props.iter().filter(|p| within(p.pos, sp)).map(|p| p.mass as f64 / s).sum(),
            )
        })
        .collect();
    let spread = |v: Vec<f64>| -> f64 {
        let max = v.iter().copied().fold(f64::MIN, f64::max);
        let min = v.iter().copied().fold(f64::MAX, f64::min);
        if max <= 0.0 { 0.0 } else { (max - min) / max }
    };
    let delta = [
        spread(per_spawn.iter().map(|x| x.0 as f64).collect()),
        spread(per_spawn.iter().map(|x| x.1 as f64).collect()),
        spread(per_spawn.iter().map(|x| x.2).collect()),
    ];
    Fairness { reach, per_spawn, delta }
}

/// Spec of check case `(seed, size)`: players cycle 2..=8 with the seed, the style with the
/// seed and size.
pub fn case_spec(seed: u64, size: u32) -> Result<Spec, String> {
    let players = 2 + ((seed.wrapping_sub(1)) % 7) as u8;
    let mut s = Spec::new(seed, size, players)?;
    let size_idx = mapgen::SIZES.iter().position(|&x| x == s.size).unwrap_or(0) as u64;
    s.style = Style::ALL[((seed.wrapping_sub(1) / 7 + size_idx) % Style::ALL.len() as u64) as usize];
    Ok(s)
}

#[derive(Debug, Clone)]
pub struct AiOutcome {
    /// Winning team (`None` = draw or the tick cap).
    pub winner_team: Option<u8>,
    pub ticks: u64,
    pub hash: String,
    /// The pooled re-run ended on the same hash (`None` = not checked).
    pub replay_ok: Option<bool>,
}

/// Hard AI on every spawn of `map` until a result or `max_ticks`.
pub fn ai_game(
    catalog: &Catalog,
    map: &MapContext,
    teams: u8,
    seed: u64,
    max_ticks: u64,
    pool: Option<std::sync::Arc<crate::jobs::WorkerPool>>,
) -> Result<(Option<u8>, u64, String), String> {
    let n = map.starts.len();
    let setups = map
        .starts
        .iter()
        .enumerate()
        .map(|(i, (name, start))| {
            let faction = catalog
                .faction_index(FACTIONS[i % FACTIONS.len()])
                .or_else(|| catalog.faction_index(FACTIONS[0]))
                .ok_or("no factions in the catalog")?;
            let team = if teams == 2 { u8::from(i >= n / 2) } else { i as u8 };
            Ok(ArmySetup { name: name.clone(), faction, start: *start, team })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut w = Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, seed)?;
    w.attach_map(map);
    if pool.is_some() {
        w.set_worker_pool(pool);
    }
    let mut ais: Vec<ScriptedAi> = (0..n).map(|i| ScriptedAi::with_difficulty(i as u8, Difficulty::Hard)).collect();
    while w.tick() < max_ticks && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
    }
    let winner = match w.result() {
        Some(GameResult::Victory(a)) => setups.get(a as usize).map(|s| s.team),
        Some(GameResult::Draw) | None => None,
    };
    Ok((winner, w.tick(), w.hash_hex()))
}

#[derive(Debug, Clone)]
struct CaseResult {
    seed: u64,
    spec: Spec,
    id: String,
    hash: u64,
    gen_ms: f64,
    lint_errors: usize,
    lint_warnings: usize,
    fair: Fairness,
    land_connected: bool,
    mass: usize,
    hydro: usize,
    props: usize,
    ai: Option<Result<AiOutcome, String>>,
    error: Option<String>,
}

fn flag<'a>(args: &'a [String], k: &str) -> Option<&'a str> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn parse_range(v: &str) -> Result<Vec<u64>, String> {
    let mut out = Vec::new();
    for part in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((a, b)) = part.split_once('-') {
            let (a, b): (u64, u64) = (
                a.trim().parse().map_err(|_| format!("invalid range '{part}'"))?,
                b.trim().parse().map_err(|_| format!("invalid range '{part}'"))?,
            );
            if b < a || b - a > 100_000 {
                return Err(format!("invalid range '{part}'"));
            }
            out.extend(a..=b);
        } else {
            out.push(part.parse().map_err(|_| format!("invalid number '{part}'"))?);
        }
    }
    Ok(out)
}

fn run_case(
    seed: u64,
    size: u32,
    game_dir: &Path,
    out_dir: &Path,
    catalog: Option<&Catalog>,
    max_ticks: u64,
    desync_check: bool,
) -> CaseResult {
    let mut r = CaseResult {
        seed,
        spec: Spec::new(1, 256, 2).expect("default spec"),
        id: String::new(),
        hash: 0,
        gen_ms: 0.0,
        lint_errors: 0,
        lint_warnings: 0,
        fair: Fairness::default(),
        land_connected: false,
        mass: 0,
        hydro: 0,
        props: 0,
        ai: None,
        error: None,
    };
    let res = (|| -> Result<(), String> {
        let spec = case_spec(seed, size)?;
        r.spec = spec.clone();
        let t0 = std::time::Instant::now();
        let g = mapgen::generate(&spec, 1)?;
        r.gen_ms = t0.elapsed().as_secs_f64() * 1000.0;
        r.id = g.id.clone();
        r.hash = g.hash;
        r.land_connected = g.info.land_connected;
        r.props = g.info.props;
        let dir = g.write_to(out_dir)?;
        let lint = crate::pack_lint::lint_map(&dir, game_dir);
        r.lint_errors = lint.errors();
        r.lint_warnings = lint.warnings();
        if lint.errors() > 0 {
            for i in &lint.issues {
                eprintln!("  {}: {i}", g.id);
            }
        }
        let files = crate::scenario::map_files_from_dir(&g.id, &dir, game_dir, crate::scenario::MapSource::Farust)?
            .ok_or("generated folder has no scenario")?;
        let ctx = MapContext::load_files(game_dir, &files)?;
        r.mass = ctx.mass_points.len();
        r.hydro = ctx.hydro_points.len();
        r.fair = fairness(&ctx);
        if let Some(cat) = catalog {
            let game = || ai_game(cat, &ctx, spec.teams, seed, max_ticks, None);
            let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(game))
                .map_err(|_| "panic in the AI game".to_string())
                .and_then(|x| x);
            r.ai = Some(first.map(|(winner_team, ticks, hash)| {
                let replay_ok = desync_check.then(|| {
                    let pool = Some(std::sync::Arc::new(crate::jobs::WorkerPool::new(2)));
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ai_game(cat, &ctx, spec.teams, seed, max_ticks, pool)
                    }))
                    .ok()
                    .and_then(|x| x.ok())
                    .is_some_and(|(_, t, h)| t == ticks && h == hash)
                });
                AiOutcome { winner_team, ticks, hash, replay_ok }
            }));
        }
        Ok(())
    })();
    if let Err(e) = res {
        r.error = Some(e);
    }
    r
}

/// `farust mapgen-check [GAME_DIR] [--seeds 1-100] [--sizes 5,10,20] [--threads N]
/// [--max-ticks T] [--out DIR] [--no-ai] [--no-desync-check] [--tolerance PCT] [--json FILE]`.
pub fn cmd_mapgen_check(args: &[String]) -> Result<(), String> {
    let seeds = parse_range(flag(args, "--seeds").unwrap_or("1-100"))?;
    let sizes: Vec<u32> = parse_range(flag(args, "--sizes").unwrap_or("5,10,20"))?
        .into_iter()
        .map(|v| mapgen::size_units(v as u32))
        .collect::<Result<_, _>>()?;
    let threads: usize = flag(args, "--threads")
        .map(|v| v.parse().map_err(|_| format!("invalid --threads '{v}'")))
        .transpose()?
        .unwrap_or_else(|| crate::jobs::default_thread_count().saturating_sub(4).max(1));
    let max_ticks: u64 = flag(args, "--max-ticks")
        .map(|v| v.parse().map_err(|_| format!("invalid --max-ticks '{v}'")))
        .transpose()?
        .unwrap_or(12_000);
    let tol: f64 = flag(args, "--tolerance")
        .map(|v| v.parse().map_err(|_| format!("invalid --tolerance '{v}'")))
        .transpose()?
        .unwrap_or(5.0);
    let no_ai = args.iter().any(|a| a == "--no-ai");
    let desync_check = !args.iter().any(|a| a == "--no-desync-check");
    let out_dir = flag(args, "--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("farust-mapgen-check-{}", std::process::id())));
    let mut game_dir = None;
    let mut i = 2;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with("--") {
            if !matches!(a.as_str(), "--no-ai" | "--no-desync-check") {
                i += 1;
            }
        } else if game_dir.is_none() {
            game_dir = Some(PathBuf::from(a));
        }
        i += 1;
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let catalog = if no_ai {
        None
    } else {
        Some(Catalog::load(&game_dir).map_err(|e| format!("AI games need the FA catalog ({e}); use --no-ai"))?)
    };

    let cases: Vec<(u64, u32)> = seeds.iter().flat_map(|&s| sizes.iter().map(move |&z| (s, z))).collect();
    println!(
        "mapgen-check: {} maps ({} seeds x {} sizes), {} threads, AI {}, tick cap {max_ticks}, out {}",
        cases.len(),
        seeds.len(),
        sizes.len(),
        threads,
        if no_ai {
            "off"
        } else if desync_check {
            "hard vs hard + desync re-run"
        } else {
            "hard vs hard"
        },
        out_dir.display()
    );
    let t0 = std::time::Instant::now();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: Mutex<Vec<CaseResult>> = Mutex::new(Vec::with_capacity(cases.len()));
    std::thread::scope(|scope| {
        for _ in 0..threads.min(cases.len()).max(1) {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(seed, size)) = cases.get(k) else { break };
                    let r = run_case(seed, size, &game_dir, &out_dir, catalog.as_ref(), max_ticks, desync_check);
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    let ai = match &r.ai {
                        Some(Ok(o)) => format!(
                            "{} @{}t{}",
                            o.winner_team.map_or("draw/cap".to_string(), |t| format!("team {} wins", t + 1)),
                            o.ticks,
                            match o.replay_ok {
                                Some(true) => " sync ok",
                                Some(false) => " DESYNC",
                                None => "",
                            }
                        ),
                        Some(Err(e)) => format!("AI FAILED: {e}"),
                        None => "-".into(),
                    };
                    println!(
                        "[{n:>3}/{}] {:<40} lint {}e/{}w  fair {:>4.1}%  mass {:>3} hydro {:>2} props {:>5}  {}{}",
                        cases.len(),
                        r.id,
                        r.lint_errors,
                        r.lint_warnings,
                        r.fair.worst() * 100.0,
                        r.mass,
                        r.hydro,
                        r.props,
                        ai,
                        r.error.as_ref().map(|e| format!("  ERROR {e}")).unwrap_or_default()
                    );
                    results.lock().unwrap().push(r);
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|r| (r.seed, r.spec.size));
    let wall = t0.elapsed().as_secs_f64();

    let total = results.len();
    let errors = results.iter().filter(|r| r.error.is_some()).count();
    let lint_ok = results.iter().filter(|r| r.error.is_none() && r.lint_errors == 0).count();
    let fair_ok = results.iter().filter(|r| r.error.is_none() && r.fair.worst() * 100.0 < tol).count();
    let ai_runs: Vec<&AiOutcome> = results.iter().filter_map(|r| r.ai.as_ref()?.as_ref().ok()).collect();
    let ai_failed = results.iter().filter(|r| matches!(r.ai, Some(Err(_)))).count();
    let desyncs = ai_runs.iter().filter(|o| o.replay_ok == Some(false)).count();
    let wins = ai_runs.iter().filter(|o| o.winner_team.is_some()).count();
    let worst = results.iter().map(|r| r.fair.worst()).fold(0.0, f64::max);
    let mean_fair = results.iter().map(|r| r.fair.worst()).sum::<f64>() / total.max(1) as f64;
    let gen_ms: Vec<f64> = results.iter().map(|r| r.gen_ms).collect();
    println!("\nmapgen-check summary ({wall:.0} s wall):");
    println!("  generated:   {}/{total} (errors {errors})", total - errors);
    println!("  map-lint:    {lint_ok}/{total} with 0 errors");
    println!(
        "  fairness:    {fair_ok}/{total} under {tol}% (worst {:.2}%, mean {:.2}%)",
        worst * 100.0,
        mean_fair * 100.0
    );
    for z in &sizes {
        let rs: Vec<&CaseResult> = results.iter().filter(|r| r.spec.size == *z).collect();
        let n = rs.len().max(1) as f64;
        println!(
            "    {:>2} km: mean mass {:.1} hydro {:.1} props {:.0} per map, gen {:.0} ms avg, land-connected {}/{}",
            z * 5 / 256,
            rs.iter().map(|r| r.mass as f64).sum::<f64>() / n,
            rs.iter().map(|r| r.hydro as f64).sum::<f64>() / n,
            rs.iter().map(|r| r.props as f64).sum::<f64>() / n,
            rs.iter().map(|r| r.gen_ms).sum::<f64>() / n,
            rs.iter().filter(|r| r.land_connected).count(),
            rs.len()
        );
    }
    if catalog.is_some() {
        println!(
            "  AI vs AI:    {}/{total} completed (failed {ai_failed}, desync {desyncs}); {wins} won, {} draw/tick cap",
            ai_runs.len() - desyncs,
            ai_runs.len() - wins
        );
    }
    println!("  gen time:    max {:.0} ms", gen_ms.iter().copied().fold(0.0, f64::max));
    if let Some(path) = flag(args, "--json") {
        let rows: Vec<String> = results
            .iter()
            .map(|r| {
                let ai = match &r.ai {
                    Some(Ok(o)) => format!(
                        "{{\"winner_team\":{},\"ticks\":{},\"hash\":\"{}\",\"sync\":{}}}",
                        o.winner_team.map_or("null".into(), |t| t.to_string()),
                        o.ticks,
                        o.hash,
                        o.replay_ok.map_or("null".into(), |b| b.to_string())
                    ),
                    Some(Err(e)) => format!("{{\"error\":{:?}}}", e),
                    None => "null".into(),
                };
                format!(
                    "{{\"seed\":{},\"id\":\"{}\",\"hash\":\"{:016x}\",\"lint_errors\":{},\"lint_warnings\":{},\"reach\":{:.1},\"spawn0\":[{},{},{:.0}],\"fair\":[{:.4},{:.4},{:.4}],\"mass\":{},\"hydro\":{},\"props\":{},\"gen_ms\":{:.1},\"ai\":{ai}}}",
                    r.seed,
                    r.id,
                    r.hash,
                    r.lint_errors,
                    r.lint_warnings,
                    r.fair.reach,
                    r.fair.per_spawn.first().map_or(0, |s| s.0),
                    r.fair.per_spawn.first().map_or(0, |s| s.1),
                    r.fair.per_spawn.first().map_or(0.0, |s| s.2),
                    r.fair.delta[0],
                    r.fair.delta[1],
                    r.fair.delta[2],
                    r.mass,
                    r.hydro,
                    r.props,
                    r.gen_ms
                )
            })
            .collect();
        std::fs::write(path, format!("[{}]\n", rows.join(",\n"))).map_err(|e| format!("cannot write {path}: {e}"))?;
        println!("  json:        {path}");
    }
    let pass = errors == 0
        && lint_ok == total
        && fair_ok == total
        && (catalog.is_none() || (ai_failed == 0 && desyncs == 0 && ai_runs.len() == total));
    if pass {
        println!("PASS");
        Ok(())
    } else {
        Err("mapgen-check FAILED".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_cases_cover_all_player_counts_and_styles() {
        let specs: Vec<Spec> = (1..=28).map(|s| case_spec(s, 5).unwrap()).collect();
        for p in 2..=8u8 {
            assert!(specs.iter().any(|s| s.players == p));
        }
        for st in Style::ALL {
            assert!(specs.iter().any(|s| s.style == st));
        }
        assert_eq!(parse_range("1-3,7").unwrap(), vec![1, 2, 3, 7]);
    }

    #[test]
    fn generated_maps_are_fair_from_the_written_files() {
        let root = crate::map_pack::TempDir::new("mapgen_fair");
        for seed in [1u64, 4, 6] {
            let spec = case_spec(seed, 5).unwrap();
            let g = mapgen::generate(&spec, 2).unwrap();
            let dir = g.write_to(&root.0).unwrap();
            let files = crate::scenario::map_files_from_dir(
                &g.id,
                &dir,
                Path::new("/nonexistent"),
                crate::scenario::MapSource::Farust,
            )
            .unwrap()
            .unwrap();
            let ctx = MapContext::load_files(Path::new("/nonexistent"), &files).unwrap();
            let f = fairness(&ctx);
            assert!(f.worst() < 0.05, "{}: {f:?}", g.id);
            assert!(f.per_spawn.iter().all(|s| s.0 >= 4), "{}: base mexes in reach", g.id);
        }
    }
}
