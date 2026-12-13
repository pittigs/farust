//! Phase 195: `farust team-share-bench` — AI team matches with team resource sharing off,
//! on, or on for one team only, on stock maps.
//!
//! ```text
//! farust team-share-bench [GAME_DIR] --teams 2|3|4 (1 = 1v1) --maps SCMP_015,SCMP_017
//!     --seeds 1-100 --share off|on|team0 [--max-ticks 30000] [--threads 4] [--out FILE.json]
//! ```
//!
//! Game `s` plays on `maps[s % maps.len()]`. Teams are split geographically: the start
//! spots are sorted along the map axis with the larger spread and the first half is team 0.
//! Teams are mixed: the FA factions rotate by seed and spot (`(s + i) % 4`), and members
//! alternate `hard` / `normal` (team 1 mirrors team 0; for odd team sizes the leading
//! difficulty swaps with the seed's parity, so both teams field the same mix on average).
//! `--share` forces the AI `team_share` knob: `off` for every army, `on` for every army,
//! `team0` on for team 0 only (what sharing is worth against a team that does not share).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use crate::skirmish::{self, ArmyId, GameResult, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

const FA_FACTIONS: [&str; 4] = ["uef", "aeon", "cybran", "seraphim"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Share {
    Off,
    On,
    Team0,
}

struct Game {
    map: String,
    seed: u64,
    winner_team: Option<u8>,
    ticks: u64,
    hash: String,
    started: u32,
    stopped: u32,
    /// Mass / energy delivered by shares over the whole game, per team (whole units).
    given: [[i64; 2]; 2],
    /// Units killed per team (decides the leader of a game that hit the time limit).
    kills: [u32; 2],
}

fn parse_seeds(s: &str) -> Result<Vec<u64>, String> {
    if let Some((a, b)) = s.split_once('-') {
        let (a, b): (u64, u64) = (
            a.trim().parse().map_err(|_| format!("invalid seed range '{s}'"))?,
            b.trim().parse().map_err(|_| format!("invalid seed range '{s}'"))?,
        );
        return if a <= b { Ok((a..=b).collect()) } else { Err(format!("empty seed range '{s}'")) };
    }
    s.split(',').map(|x| x.trim().parse::<u64>().map_err(|_| format!("invalid seed '{x}'"))).collect()
}

/// Spot order along the axis with the larger spread (ties by index); first half = team 0.
fn split_teams(starts: &[(i64, i64)], per_team: usize) -> Vec<(usize, u8)> {
    let spots = &starts[..(2 * per_team).min(starts.len())];
    let spread = |f: fn(&(i64, i64)) -> i64| {
        let v: Vec<i64> = spots.iter().map(f).collect();
        v.iter().max().unwrap_or(&0) - v.iter().min().unwrap_or(&0)
    };
    let use_x = spread(|p| p.0) >= spread(|p| p.1);
    let mut idx: Vec<usize> = (0..spots.len()).collect();
    idx.sort_by_key(|&i| (if use_x { spots[i].0 } else { spots[i].1 }, i));
    idx.iter().enumerate().map(|(k, &i)| (i, u8::from(k >= per_team))).collect()
}

fn play(
    catalog: &skirmish::Catalog,
    map: &skirmish::MapContext,
    per_team: usize,
    seed: u64,
    share: Share,
    max_ticks: u64,
) -> Result<Game, String> {
    let starts: Vec<(i64, i64)> = map.starts.iter().map(|s| s.1).collect();
    let teams = split_teams(&starts, per_team);
    if teams.len() < 2 * per_team {
        return Err(format!(
            "{} has {} start spots, {per_team}v{per_team} needs {}",
            map.map_id,
            map.starts.len(),
            2 * per_team
        ));
    }
    // Army i = teams[i]: spot, team; members of each team in spot order.
    let mut setup = Vec::new();
    for (i, &(spot, _)) in teams.iter().enumerate() {
        let key = FA_FACTIONS[(seed as usize + i) % 4];
        setup.push((spot, catalog.faction_index(key).ok_or_else(|| format!("no faction {key}"))?));
    }
    let mut setups = Skirmish::on_map_setups(map, &setup)?;
    for (s, &(_, team)) in setups.iter_mut().zip(&teams) {
        s.team = team;
    }
    let mut w = crate::game_mode::build_world(catalog.clone(), map, setups, seed, Default::default(), None)?;
    let mut rank = [0usize; 2];
    let mut ais: Vec<ScriptedAi> = teams
        .iter()
        .enumerate()
        .map(|(i, &(_, team))| {
            let k = rank[team as usize];
            rank[team as usize] += 1;
            let lead_hard = (team == 0) ^ (per_team % 2 == 1 && seed % 2 == 1);
            let d = if (k % 2 == 0) == lead_hard { Difficulty::Hard } else { Difficulty::Normal };
            let on = match share {
                Share::Off => false,
                Share::On => true,
                Share::Team0 => team == 0,
            };
            ScriptedAi::with_difficulty(i as ArmyId, d).with_team_share(on)
        })
        .collect();
    while w.tick() < max_ticks && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
    }
    let winner_team = match w.result() {
        Some(GameResult::Victory(a)) => w.army(a).map(|x| x.team),
        _ => None,
    };
    // Players only (maps may add civilian armies after them).
    let mut given = [[0i64; 2]; 2];
    let mut kills = [0u32; 2];
    for a in w.armies().iter().take(2 * per_team) {
        let t = a.team.min(1) as usize;
        kills[t] += a.kills;
        for r in 0..2u8 {
            given[t][r as usize] += w.team_shares().totals(a.id, r).0 / crate::sim::SCALE;
        }
    }
    let (started, stopped) = ais.iter().map(ScriptedAi::share_counts).fold((0, 0), |(a, b), (c, d)| (a + c, b + d));
    Ok(Game {
        map: map.map_id.clone(),
        seed,
        winner_team,
        ticks: w.tick(),
        hash: w.hash_hex(),
        started,
        stopped,
        given,
        kills,
    })
}

pub fn cmd(args: &[String]) -> Result<(), String> {
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let game_dir =
        args.get(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let per_team: usize = flag("--teams").unwrap_or_else(|| "2".into()).parse().map_err(|_| "invalid --teams")?;
    if !(1..=4).contains(&per_team) {
        return Err("--teams must be 1..=4 (players per team)".into());
    }
    let share = match flag("--share").as_deref().unwrap_or("on") {
        "off" => Share::Off,
        "on" => Share::On,
        "team0" => Share::Team0,
        s => return Err(format!("--share must be off, on or team0 (got '{s}')")),
    };
    let seeds = parse_seeds(&flag("--seeds").unwrap_or_else(|| "1-10".into()))?;
    let max_ticks: u64 =
        flag("--max-ticks").unwrap_or_else(|| "30000".into()).parse().map_err(|_| "invalid --max-ticks")?;
    let threads: usize = flag("--threads")
        .map_or(Ok(crate::jobs::default_thread_count().min(4)), |t| t.parse())
        .map_err(|_| "invalid --threads")?;
    let catalog = skirmish::Catalog::load(&game_dir)?;
    let map_ids: Vec<String> =
        flag("--maps").unwrap_or_else(|| "SCMP_015".into()).split(',').map(|s| s.trim().to_string()).collect();
    let maps: Vec<skirmish::MapContext> =
        map_ids.iter().map(|m| skirmish::MapContext::load(&game_dir, m)).collect::<Result<_, _>>()?;

    let t0 = Instant::now();
    let next = AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads.clamp(1, seeds.len().max(1)) {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&seed) = seeds.get(k) else { break };
                    let map = &maps[seed as usize % maps.len()];
                    let g = play(&catalog, map, per_team, seed, share, max_ticks);
                    results.lock().unwrap().push((k, g));
                }
            });
        }
    });
    let mut games: Vec<(usize, Result<Game, String>)> = results.into_inner().unwrap();
    games.sort_by_key(|g| g.0);
    let games: Vec<Game> = games.into_iter().map(|g| g.1).collect::<Result<_, _>>()?;

    let n = games.len().max(1);
    let wins0 = games.iter().filter(|g| g.winner_team == Some(0)).count();
    let wins1 = games.iter().filter(|g| g.winner_team == Some(1)).count();
    let draws = games.len() - wins0 - wins1;
    let mean_ticks =
        |v: &[&Game]| if v.is_empty() { 0 } else { v.iter().map(|g| g.ticks).sum::<u64>() / v.len() as u64 };
    let decided: Vec<&Game> = games.iter().filter(|g| g.winner_team.is_some()).collect();
    let with_share = games.iter().filter(|g| g.started > 0).count();
    let mut per_map: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    for g in &games {
        let e = per_map.entry(g.map.as_str()).or_default();
        e[g.winner_team.map_or(2, |t| t as usize)] += 1;
    }
    let share_s = match share {
        Share::Off => "off",
        Share::On => "on",
        Share::Team0 => "team0",
    };
    println!(
        "team-share-bench: {per_team}v{per_team}, share {share_s}, {} games, seeds {}..{}, maps {}, max {max_ticks} ticks ({:.0} s)",
        games.len(),
        seeds.first().unwrap_or(&0),
        seeds.last().unwrap_or(&0),
        map_ids.join(","),
        t0.elapsed().as_secs_f64()
    );
    println!(
        "  team 0 wins {wins0} ({:.1} %), team 1 wins {wins1} ({:.1} %), draws / time limit {draws}",
        100.0 * wins0 as f64 / n as f64,
        100.0 * wins1 as f64 / n as f64
    );
    println!(
        "  mean length: decided games {} ticks ({:.1} min), all games {} ticks",
        mean_ticks(&decided),
        mean_ticks(&decided) as f64 / 600.0,
        mean_ticks(&games.iter().collect::<Vec<_>>())
    );
    let lead = |t: usize| games.iter().filter(|g| g.winner_team.is_none() && g.kills[t] > g.kills[1 - t]).count();
    println!(
        "  time-limit games led on kills: team 0 {}, team 1 {}; kills per game: team 0 {:.1}, team 1 {:.1}",
        lead(0),
        lead(1),
        games.iter().map(|g| g.kills[0] as f64).sum::<f64>() / n as f64,
        games.iter().map(|g| g.kills[1] as f64).sum::<f64>() / n as f64
    );
    let total = |t: usize, r: usize| games.iter().map(|g| g.given[t][r]).sum::<i64>();
    println!(
        "  games with a share: {with_share}; shares started {} / stopped {}; given per game: team 0 {} M / {} E, team 1 {} M / {} E",
        games.iter().map(|g| g.started).sum::<u32>(),
        games.iter().map(|g| g.stopped).sum::<u32>(),
        total(0, 0) / n as i64,
        total(0, 1) / n as i64,
        total(1, 0) / n as i64,
        total(1, 1) / n as i64
    );
    for (m, [a, b, d]) in &per_map {
        println!("  {m}: team 0 {a}, team 1 {b}, draws {d}");
    }
    if let Some(path) = flag("--out") {
        let rows: Vec<String> = games
            .iter()
            .map(|g| {
                format!(
                    "{{\"map\":\"{}\",\"seed\":{},\"winner_team\":{},\"ticks\":{},\"hash\":\"{}\",\"shares_started\":{},\"shares_stopped\":{},\"given\":[[{},{}],[{},{}]],\"kills\":[{},{}]}}",
                    g.map,
                    g.seed,
                    g.winner_team.map_or("null".to_string(), |t| t.to_string()),
                    g.ticks,
                    g.hash,
                    g.started,
                    g.stopped,
                    g.given[0][0],
                    g.given[0][1],
                    g.given[1][0],
                    g.given[1][1],
                    g.kills[0],
                    g.kills[1]
                )
            })
            .collect();
        let body = format!(
            "{{\"teams\":{per_team},\"share\":\"{share_s}\",\"max_ticks\":{max_ticks},\"rules\":{},\"games\":[\n{}\n]}}\n",
            skirmish::RULES_VERSION,
            rows.join(",\n")
        );
        std::fs::write(&path, body).map_err(|e| format!("write {path}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teams_split_along_the_wider_axis_and_seeds_parse() {
        let starts = [(10, 50), (90, 52), (12, 70), (88, 30)];
        let t = split_teams(&starts, 2);
        let team = |spot: usize| t.iter().find(|(s, _)| *s == spot).unwrap().1;
        assert_eq!((team(0), team(2), team(1), team(3)), (0, 0, 1, 1));
        assert_eq!(parse_seeds("3-5").unwrap(), vec![3, 4, 5]);
        assert_eq!(parse_seeds("1,9").unwrap(), vec![1, 9]);
        assert!(parse_seeds("5-1").is_err());
    }
}
