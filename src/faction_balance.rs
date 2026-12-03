//! Phase 124: faction win-rate harness.
//!
//! `farust faction-balance [GAME_DIR] --faction KEY --vs uef,cybran,aeon,seraphim
//! [--maps ..] [--seeds 1-20] [--ai hard] [--max-ticks N] [--threads N] [--json FILE] [--trace TICKS]`
//! plays the faction against every listed opponent with the same AI level on both sides,
//! from both start positions on every map × seed (so each pairing gets
//! `2 × maps × seeds` games), and reports the faction's win rate per pairing, per map and
//! per side. Games are the deterministic Phase 79 self-play matches (`ai_tune::play_games`):
//! a run is reproducible from its flags and its per-game hashes. Mod factions come from the
//! enabled mods (`--mod DIR`).
//!
//! Phase 125: `--reclaim-share MINUTES` instead plays every game only to that minute and
//! reports which share of the tested faction's credited mass came from reclaim
//! ([`reclaim_share`]).
//!
//! The Phase 124 exit uses it on the five two-player FA maps ([`DEFAULT_MAPS`]) with 5 maps × 20 seeds × 2 sides = 200 hard-AI games per
//! pairing and a 45–55 % band.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use crate::ai_tune::{Contestant, Game, Outcome, play_traced};
use crate::jobs;
use crate::skirmish::{Catalog, GameOptions, MapContext, Skirmish};
use crate::skirmish_ai::Difficulty;

/// Default maps of the Phase 124 runs (two-start-position play on each).
pub const DEFAULT_MAPS: &str = "SCMP_012,SCMP_013,SCMP_016,SCMP_019,SCMP_023";

/// One pairing's games, from the tested faction's point of view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PairTally {
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
    pub ticks: u64,
}

impl PairTally {
    pub fn games(&self) -> u32 {
        self.wins + self.losses + self.draws
    }

    pub fn win_pct(&self) -> f64 {
        100.0 * self.wins as f64 / self.games().max(1) as f64
    }

    fn add(&mut self, won: Option<bool>, ticks: u64) {
        match won {
            Some(true) => self.wins += 1,
            Some(false) => self.losses += 1,
            None => self.draws += 1,
        }
        self.ticks += ticks;
    }
}

/// Games of `faction` vs `opp` on every map × seed from both sides (faction first at army 0).
pub fn pairing_games(maps: usize, seeds: &[u64], faction: usize, opp: usize) -> Vec<Game> {
    let mut out = Vec::with_capacity(maps * seeds.len() * 2);
    for map in 0..maps {
        for &seed in seeds {
            out.push(Game { map, seed, factions: (faction, opp), left: 0, right: 0 });
            out.push(Game { map, seed, factions: (opp, faction), left: 0, right: 0 });
        }
    }
    out
}

/// Whether the tested faction (`faction`) won game `g` (`None` = draw / tick limit).
pub fn faction_won(g: &Game, o: &Outcome, faction: usize) -> Option<bool> {
    let side = if g.factions.0 == faction { 0 } else { 1 };
    o.winner.map(|w| w == side)
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i).map(String::as_str).ok_or_else(|| format!("{flag} needs a value"))
}

/// `farust faction-balance ...`
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut faction = "bloom".to_string();
    let mut vs = "uef,cybran,aeon,seraphim".to_string();
    let mut maps = DEFAULT_MAPS.to_string();
    let mut seeds = "1-20".to_string();
    let mut ai = "hard".to_string();
    let mut max_ticks = 36_000u64;
    let mut threads = jobs::default_thread_count();
    let mut json: Option<PathBuf> = None;
    let mut band = (45.0f64, 55.0f64);
    let mut reclaim_minutes: Option<u64> = None;
    let mut trace = 0u64;
    let mut composition = false;
    let mut i = 2;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--faction" => faction = value(args, &mut i, a)?.to_ascii_lowercase(),
            "--vs" => vs = value(args, &mut i, a)?.to_ascii_lowercase(),
            "--maps" => maps = value(args, &mut i, a)?.into(),
            "--seeds" => seeds = value(args, &mut i, a)?.into(),
            "--ai" => ai = value(args, &mut i, a)?.into(),
            "--max-ticks" => max_ticks = value(args, &mut i, a)?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => threads = value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1),
            "--json" => json = Some(value(args, &mut i, a)?.into()),
            "--band" => {
                let v = value(args, &mut i, a)?;
                let (lo, hi) = v.split_once('-').ok_or("--band expects LO-HI (percent)")?;
                band = (lo.parse().map_err(|_| "invalid --band")?, hi.parse().map_err(|_| "invalid --band")?);
            }
            "--composition" => composition = true,
            "--trace" => trace = value(args, &mut i, a)?.parse().map_err(|_| "invalid --trace")?,
            "--reclaim-share" => {
                reclaim_minutes = Some(value(args, &mut i, a)?.parse().map_err(|_| "invalid --reclaim-share")?)
            }
            "--mod" | "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for faction-balance")),
            p => {
                if game_dir.is_some() {
                    return Err(format!("unexpected argument '{p}'"));
                }
                game_dir = Some(PathBuf::from(p));
            }
        }
        i += 1;
    }
    let level: Difficulty = ai.parse().map_err(|e| format!("--ai: {e}"))?;
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir)?;
    let fi = catalog
        .faction_index(&faction)
        .ok_or_else(|| format!("unknown faction '{faction}' (enable its mod with --mod DIR)"))?;
    let opps: Vec<(String, usize)> = vs
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|k| catalog.faction_index(k).map(|i| (k.to_string(), i)).ok_or_else(|| format!("unknown faction '{k}'")))
        .collect::<Result<_, _>>()?;
    let seed_list = crate::ai_tune::parse_seed_list(&seeds)?;
    let mut map_ctx = Vec::new();
    for id in maps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        map_ctx.push(MapContext::load(&game_dir, id)?);
    }
    if map_ctx.is_empty() {
        return Err("--maps lists no maps".into());
    }
    let who = vec![Contestant::level(level)];
    let make = |g: &Game| -> Result<Skirmish, String> {
        Ok(Skirmish::on_map(catalog.clone(), &map_ctx[g.map], &[(0, g.factions.0), (1, g.factions.1)], g.seed)?
            .with_options(options))
    };
    if composition {
        return composition_report(fi, &opps, &map_ctx, &seed_list, level, max_ticks, threads, &catalog, &make);
    }
    if let Some(minutes) = reclaim_minutes {
        return reclaim_share(&faction, fi, &opps, &map_ctx, &seed_list, level, minutes, threads, json, &make);
    }
    println!(
        "faction-balance: {faction} vs {} | {} AI both sides | maps {maps} | seeds {seeds} | 2 sides => {} games per pairing | max {max_ticks} ticks | {threads} threads",
        opps.iter().map(|o| o.0.as_str()).collect::<Vec<_>>().join(","),
        level.name(),
        2 * map_ctx.len() * seed_list.len(),
    );
    let mut rows = Vec::new();
    let mut summary = Vec::new();
    let mut all_in = true;
    for (key, oi) in &opps {
        let games = pairing_games(map_ctx.len(), &seed_list, fi, *oi);
        let t0 = Instant::now();
        let traced = play_traced(&games, &who, threads, max_ticks, trace, &make)?;
        let out: Vec<Outcome> = traced.iter().map(|(o, _)| o.clone()).collect();
        if trace > 0 {
            for (g, (o, log)) in games.iter().zip(&traced) {
                println!(
                    "  game {} seed {} {} vs {} -> winner {:?} at {}",
                    map_ctx[g.map].map_id,
                    g.seed,
                    catalog.factions[g.factions.0].key,
                    catalog.factions[g.factions.1].key,
                    o.winner,
                    o.ticks
                );
                print!("{log}");
            }
        }
        let mut total = PairTally::default();
        let mut per_map = vec![PairTally::default(); map_ctx.len()];
        let mut per_side = [PairTally::default(), PairTally::default()];
        for (g, o) in games.iter().zip(&out) {
            let won = faction_won(g, o, fi);
            total.add(won, o.ticks);
            per_map[g.map].add(won, o.ticks);
            per_side[if g.factions.0 == fi { 0 } else { 1 }].add(won, o.ticks);
            rows.push(format!(
                "{{\"vs\":\"{key}\",\"map\":\"{}\",\"seed\":{},\"side\":{},\"won\":{},\"ticks\":{},\"hash\":\"{:016x}\"}}",
                map_ctx[g.map].map_id,
                g.seed,
                if g.factions.0 == fi { 0 } else { 1 },
                match won {
                    Some(true) => "true",
                    Some(false) => "false",
                    None => "null",
                },
                o.ticks,
                o.hash
            ));
        }
        let pct = total.win_pct();
        let inside = pct >= band.0 && pct <= band.1;
        all_in &= inside;
        println!(
            "{faction} vs {key:<9} {:>3}-{:<3}-{:<2} ({} games)  win {pct:5.1} %  {}  avg {:.1} min  [{:.0}s]",
            total.wins,
            total.losses,
            total.draws,
            total.games(),
            if inside { "IN BAND" } else { "OUT OF BAND" },
            total.ticks as f64 / total.games().max(1) as f64 / 600.0,
            t0.elapsed().as_secs_f64()
        );
        for (m, t) in per_map.iter().enumerate() {
            println!("    {:<9} {:>2}-{:<2}-{:<2} {:5.1} %", map_ctx[m].map_id, t.wins, t.losses, t.draws, t.win_pct());
        }
        println!("    as army 0: {:5.1} %   as army 1: {:5.1} %", per_side[0].win_pct(), per_side[1].win_pct());
        summary.push(format!(
            "{{\"vs\":\"{key}\",\"wins\":{},\"losses\":{},\"draws\":{},\"games\":{},\"win_pct\":{pct:.2},\"in_band\":{inside}}}",
            total.wins,
            total.losses,
            total.draws,
            total.games()
        ));
    }
    println!(
        "result: {} pairing(s) {} the {:.0}-{:.0} % band",
        opps.len(),
        if all_in { "all inside" } else { "NOT all inside" },
        band.0,
        band.1
    );
    if let Some(path) = json {
        let mut f = std::fs::File::create(&path).map_err(|e| format!("create {}: {e}", path.display()))?;
        writeln!(
            f,
            "{{\"faction\":\"{faction}\",\"ai\":\"{}\",\"maps\":\"{maps}\",\"seeds\":\"{seeds}\",\"max_ticks\":{max_ticks},\"pairings\":[{}],\"games\":[{}]}}",
            level.name(),
            summary.join(","),
            rows.join(",")
        )
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Phase 125: plays every pairing game to `minutes` (or its end, if earlier) and reports the
/// tested faction's mass split: `Army::mass_from_income` (extractors, commander, fabricators;
/// gross per tick) vs `Army::mass_from_reclaim` (reclaim credited to storage: direct reclaim,
/// hold deliveries, prop conversion and scrapyard intake). Mass still sitting in holds is not
/// counted. Same deterministic matches as the win-rate runs.
#[allow(clippy::too_many_arguments)]
pub fn reclaim_share(
    faction: &str,
    fi: usize,
    opps: &[(String, usize)],
    map_ctx: &[MapContext],
    seeds: &[u64],
    level: Difficulty,
    minutes: u64,
    threads: usize,
    json: Option<PathBuf>,
    make: &crate::ai_tune::WorldFn<'_>,
) -> Result<(), String> {
    let stop = minutes * 60 * crate::sim::TICK_HZ;
    let who = Contestant::level(level);
    println!(
        "reclaim-share: {faction} vs {} | {} AI both sides | {} maps x {} seeds x 2 sides | to {minutes}:00 | {threads} threads",
        opps.iter().map(|o| o.0.as_str()).collect::<Vec<_>>().join(","),
        level.name(),
        map_ctx.len(),
        seeds.len()
    );
    let mut rows = Vec::new();
    let mut all = (0i64, 0i64, 0usize, 0usize, 0usize);
    for (key, oi) in opps {
        let games = pairing_games(map_ctx.len(), seeds, fi, *oi);
        let res = jobs::par_map_ordered(&games, threads, |_, g| {
            let mut w = make(g)?;
            let mut a0 = who.ai(0);
            let mut a1 = who.ai(1);
            while w.tick() < stop && w.result().is_none() {
                a0.think(&mut w);
                a1.think(&mut w);
                w.step();
            }
            let side: u8 = if g.factions.0 == fi { 0 } else { 1 };
            let a = w.army(side).ok_or("army missing")?;
            Ok::<_, String>((a.mass_from_income, a.mass_from_reclaim, w.tick(), w.state_hash()))
        })
        .into_iter()
        .collect::<Result<Vec<_>, String>>()?;
        let (mut inc, mut rec, mut full, mut over) = (0i64, 0i64, 0usize, 0usize);
        let mut per_map = vec![(0i64, 0i64); map_ctx.len()];
        for (g, r) in games.iter().zip(&res) {
            let (i, rc, ticks, hash) = *r;
            let share = 100.0 * rc as f64 / (i + rc).max(1) as f64;
            if ticks >= stop {
                full += 1;
                inc += i;
                rec += rc;
                per_map[g.map].0 += i;
                per_map[g.map].1 += rc;
                if share >= 50.0 {
                    over += 1;
                }
            }
            rows.push(format!(
                "{{\"vs\":\"{key}\",\"map\":\"{}\",\"seed\":{},\"side\":{},\"ticks\":{ticks},\"income_mass\":{:.1},\"reclaim_mass\":{:.1},\"reclaim_pct\":{share:.2},\"hash\":\"{hash:016x}\"}}",
                map_ctx[g.map].map_id,
                g.seed,
                if g.factions.0 == fi { 0 } else { 1 },
                i as f64 / crate::sim::SCALE as f64,
                rc as f64 / crate::sim::SCALE as f64,
            ));
        }
        let pct = 100.0 * rec as f64 / (inc + rec).max(1) as f64;
        println!(
            "{faction} vs {key:<9} {full}/{} games reached {minutes}:00 | mass from reclaim {pct:5.1} % (pooled: {:.0} reclaim / {:.0} income) | games >= 50 %: {over}/{full}",
            games.len(),
            rec as f64 / crate::sim::SCALE as f64,
            inc as f64 / crate::sim::SCALE as f64
        );
        for (m, (i, r)) in per_map.iter().enumerate() {
            println!("    {:<9} {:5.1} %", map_ctx[m].map_id, 100.0 * *r as f64 / (*i + *r).max(1) as f64);
        }
        all.0 += inc;
        all.1 += rec;
        all.2 += full;
        all.3 += over;
        all.4 += games.len();
    }
    let pct = 100.0 * all.1 as f64 / (all.0 + all.1).max(1) as f64;
    println!(
        "result: {faction} mass from reclaim at {minutes}:00 = {pct:.1} % pooled over {} of {} games; {} games >= 50 %",
        all.2, all.4, all.3
    );
    if let Some(path) = json {
        let mut f = std::fs::File::create(&path).map_err(|e| format!("create {}: {e}", path.display()))?;
        writeln!(
            f,
            "{{\"faction\":\"{faction}\",\"ai\":\"{}\",\"minutes\":{minutes},\"reclaim_pct\":{pct:.2},\"games\":[{}]}}",
            level.name(),
            rows.join(",")
        )
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Phase 127 diagnostics (`--composition`): plays the pairing games and reports, per side, the
/// mobile units each faction built (average per game, by type) and the mass it put into mobile
/// units per tier, so counter-composition levers can be measured against what the opponent
/// actually fields.
#[allow(clippy::too_many_arguments)]
pub fn composition_report(
    fi: usize,
    opps: &[(String, usize)],
    map_ctx: &[MapContext],
    seeds: &[u64],
    level: Difficulty,
    max_ticks: u64,
    threads: usize,
    catalog: &Catalog,
    make: &crate::ai_tune::WorldFn<'_>,
) -> Result<(), String> {
    use std::collections::BTreeMap;
    let who = Contestant::level(level);
    for (key, oi) in opps {
        let games = pairing_games(map_ctx.len(), seeds, fi, *oi);
        type Built = [BTreeMap<String, u32>; 2];
        let res = jobs::par_map_ordered(&games, threads, |_, g| {
            let mut w = make(g)?;
            let mut a0 = who.ai(0);
            let mut a1 = who.ai(1);
            let mut built: Built = [BTreeMap::new(), BTreeMap::new()];
            let mut last = w.units().map(|u| u.id).max().unwrap_or(0);
            let mut snap = [[0i64; 2]; 2];
            // Kill attribution: target -> type of the last enemy unit seen shooting it; when a
            // mobile unit dies its mass is credited to that shooter type (per losing side).
            let mut shooter: BTreeMap<crate::skirmish::UnitId, String> = BTreeMap::new();
            let mut alive_mob: BTreeMap<crate::skirmish::UnitId, (u8, i64)> = BTreeMap::new();
            let mut killed_by: [BTreeMap<String, i64>; 2] = [BTreeMap::new(), BTreeMap::new()];
            let mut acu_killer: [Option<String>; 2] = [None, None];
            let acu_ids: Vec<(crate::skirmish::UnitId, u8)> = w
                .units()
                .filter(|u| u.role == crate::skirmish::Role::Commander && (u.army as usize) < 2)
                .map(|u| (u.id, u.army))
                .collect();
            while w.tick() < max_ticks && w.result().is_none() {
                a0.think(&mut w);
                a1.think(&mut w);
                w.step();
                // Army value (mobile combat mass alive) of both sides 30-60 s before the end
                // (a commander kill removes the loser's army).
                if w.tick().is_multiple_of(300) {
                    let mut army = [0i64; 2];
                    for u in
                        w.units().filter(|u| u.alive && u.speed > 0 && !u.weapons.is_empty() && (u.army as usize) < 2)
                    {
                        if u.role != crate::skirmish::Role::Commander {
                            army[u.army as usize] +=
                                w.catalog().get(&u.type_id).map(|t| t.cost_mass / crate::sim::SCALE).unwrap_or(0);
                        }
                    }
                    snap = [snap[1], army];
                }
                if w.tick().is_multiple_of(10) {
                    let now = w.tick();
                    for u in w.units().filter(|u| u.alive) {
                        if let Some((tid, t)) = u.last_shot
                            && now.saturating_sub(t) <= 10
                        {
                            shooter.insert(tid, u.type_id.clone());
                        }
                    }
                    let mut next = BTreeMap::new();
                    for u in w.units().filter(|u| u.alive && u.speed > 0 && (u.army as usize) < 2) {
                        let m = w.catalog().get(&u.type_id).map(|t| t.cost_mass / crate::sim::SCALE).unwrap_or(0);
                        next.insert(u.id, (u.army, m));
                    }
                    for (id, (army, m)) in &alive_mob {
                        if !next.contains_key(id)
                            && let Some(k) = shooter.get(id)
                        {
                            *killed_by[*army as usize].entry(k.clone()).or_insert(0) += m;
                            if acu_ids.iter().any(|(a, _)| a == id) {
                                acu_killer[*army as usize] = Some(k.clone());
                            }
                        }
                    }
                    alive_mob = next;
                    let mut hi = last;
                    for u in w.units().filter(|u| u.id > last) {
                        hi = hi.max(u.id);
                        if u.speed > 0 && !u.weapons.is_empty() && (u.army as usize) < 2 {
                            *built[u.army as usize].entry(u.type_id.clone()).or_insert(0) += 1;
                        }
                    }
                    last = hi;
                }
            }
            let side: u8 = if g.factions.0 == fi { 0 } else { 1 };
            let won = match w.result() {
                Some(crate::skirmish::GameResult::Victory(a)) => Some(a == side),
                _ => None,
            };
            // Adjacency snapshot at the end: structures receiving a bonus, extractor bonus sum.
            let mut adj = [(0u32, 0u32, 0i64); 2];
            for u in w.units().filter(|u| u.alive && u.role.is_structure() && (u.army as usize) < 2) {
                let a = &mut adj[u.army as usize];
                a.0 += 1;
                if !u.adj.is_neutral() {
                    a.1 += 1;
                }
                if u.role == crate::skirmish::Role::Extractor {
                    a.2 += u.adj.mass_prod_ppm - crate::skirmish::ADJ_PPM;
                }
            }
            let army = snap[0];
            let mine = army[side as usize];
            let theirs = army[1 - side as usize];
            // Last enemy type seen shooting a commander that died (between samples).
            for (id, army) in &acu_ids {
                if acu_killer[*army as usize].is_none()
                    && w.unit(*id).is_none_or(|u| !u.alive)
                    && let Some(k) = shooter.get(id)
                {
                    acu_killer[*army as usize] = Some(k.clone());
                }
            }
            Ok::<_, String>((built, won, w.tick(), adj, (mine, theirs), killed_by, acu_killer))
        })
        .into_iter()
        .collect::<Result<Vec<_>, String>>()?;
        let mut per: [BTreeMap<String, u32>; 2] = [BTreeMap::new(), BTreeMap::new()];
        let mut wins = 0;
        let mut adj_sum = [(0u32, 0u32, 0i64); 2];
        let (mut lost_ahead, mut lost_n, mut won_behind) = (0u32, 0u32, 0u32);
        let mut kills: [BTreeMap<String, i64>; 2] = [BTreeMap::new(), BTreeMap::new()];
        let mut acu_k: [BTreeMap<String, u32>; 2] = [BTreeMap::new(), BTreeMap::new()];
        for (g, (built, won, _, adj, (mine, theirs), killed_by, acu_killer)) in games.iter().zip(&res) {
            for side in 0..2 {
                let me = if (g.factions.0 == fi) == (side == 0) { 0 } else { 1 };
                if let Some(k) = &acu_killer[side] {
                    *acu_k[me].entry(k.to_ascii_lowercase()).or_insert(0) += 1;
                }
            }
            for side in 0..2 {
                let me = if (g.factions.0 == fi) == (side == 0) { 0 } else { 1 };
                for (k, m) in &killed_by[side] {
                    *kills[me].entry(k.clone()).or_insert(0) += m;
                }
            }
            wins += u32::from(*won == Some(true));
            if *won == Some(false) {
                lost_n += 1;
                lost_ahead += u32::from(*mine > *theirs);
            }
            if *won == Some(true) && *mine < *theirs {
                won_behind += 1;
            }
            for side in 0..2 {
                let me = if (g.factions.0 == fi) == (side == 0) { 0 } else { 1 };
                adj_sum[me].0 += adj[side].0;
                adj_sum[me].1 += adj[side].1;
                adj_sum[me].2 += adj[side].2;
                for (k, v) in &built[side] {
                    *per[me].entry(k.clone()).or_insert(0) += v;
                }
            }
        }
        let n = games.len().max(1) as f64;
        println!(
            "composition: {} vs {key} ({} games, tested faction won {wins}; lost {lost_ahead} of {lost_n} losses with the bigger army alive, won {won_behind} with the smaller)",
            catalog.factions[fi].key,
            games.len()
        );
        for (side, label) in [(0usize, catalog.factions[fi].key.as_str()), (1, key.as_str())] {
            let mut v: Vec<(&String, &u32)> = per[side].iter().collect();
            v.sort_by_key(|(k, c)| (std::cmp::Reverse(**c), (*k).clone()));
            let mut tier_mass = [0f64; 4];
            for (k, c) in &per[side] {
                if let Some(t) = catalog.get(k) {
                    tier_mass[(t.tier.clamp(1, 4) - 1) as usize] +=
                        *c as f64 * (t.cost_mass / crate::sim::SCALE) as f64 / n;
                }
            }
            println!(
                "  {label:<9} mobile mass per game T1 {:.0} T2 {:.0} T3 {:.0} T4 {:.0}",
                tier_mass[0], tier_mass[1], tier_mass[2], tier_mass[3]
            );
            let top: Vec<String> =
                v.iter().take(14).map(|(k, c)| format!("{}:{:.1}", k.to_ascii_lowercase(), **c as f64 / n)).collect();
            println!("    {}", top.join(" "));
            let mut kv: Vec<(&String, &i64)> = kills[side].iter().collect();
            kv.sort_by_key(|(k, m)| (std::cmp::Reverse(**m), (*k).clone()));
            let tot: i64 = kills[side].values().sum::<i64>().max(1);
            let list: Vec<String> = kv
                .iter()
                .take(10)
                .map(|(k, m)| format!("{}:{:.0}%", k.to_ascii_lowercase(), 100.0 * **m as f64 / tot as f64))
                .collect();
            println!("    mobile mass lost {:.0}/game, killed by: {}", tot as f64 / n, list.join(" "));
            println!("    commander killed by: {:?}", acu_k[side]);
            let a = adj_sum[side];
            println!(
                "    at the end: {:.1} structures, {:.1} with adjacency, extractor mass bonus {:+.1} extractor-equivalents",
                a.0 as f64 / n,
                a.1 as f64 / n,
                a.2 as f64 / crate::skirmish::ADJ_PPM as f64 / n
            );
        }
    }
    Ok(())
}
