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
    /// Phase 260: what sharing did, sampled every second.
    probe: Probe,
}

/// Phase 260 measurement of one game, sampled once per second (every 10 ticks).
///
/// - *stalled*: the army got less than it asked for this tick (efficiency below 100 %);
/// - *a teammate floats*: an ally is not stalled on that resource and stores at least one
///   second of the stalled army's shortfall (`10 × req × (1 − efficiency)`): it could have
///   covered that second from storage alone;
/// - an *episode* is a run of such seconds; it is *helped* once the stalled army receives
///   anything from an ally by a share or a gift (Phase 18 overflow from full storage is
///   counted apart);
/// - a share *stops early* when its giver sets it to 0 while the receiver is still stalled
///   below 90 % at that second.
#[derive(Debug, Clone, Default)]
struct Probe {
    /// `[team][resource]` seconds stalled / stalled while a teammate floats.
    stall_s: [[u64; 2]; 2],
    stall_float_s: [[u64; 2]; 2],
    /// `[resource]`: episodes, helped episodes, seconds from start to the first help (helped
    /// ones), seconds of episodes that ended without help.
    episodes: [u32; 2],
    helped: [u32; 2],
    wait_s: [u64; 2],
    unhelped_s: [u64; 2],
    /// `[resource]`: given per game minute (both teams, whole units).
    by_min: [Vec<i64>; 2],
    /// `[giver hard?][receiver hard?][resource]` given (whole units).
    by_level: [[[i64; 2]; 2]; 2],
    /// Phase 18 overflow received from full allied storage `[resource]` (whole units).
    overflow: [i64; 2],
    /// Shares stopped, and of those while the receiver still stalled below 90 %.
    stops: u32,
    early_stops: u32,
    /// Phase 260 asks: opened, helped (anything received while open), seconds to that help,
    /// answered in full.
    asks: u32,
    ask_helped: u32,
    ask_wait_s: u64,
    ask_answered: u32,
    /// Gifts made (commands that moved anything).
    gifts: u32,
    /// `--ask-probe`: asks of the probe army (a teammate that only asks, like a player using
    /// the panel's ask button): opened, helped, seconds to the first help, answered in full,
    /// seconds to the full answer.
    p_asks: [u32; 2],
    p_helped: [u32; 2],
    p_wait_s: [u64; 2],
    p_answered: [u32; 2],
    p_answer_s: [u64; 2],
}

/// Per-army sampling state.
#[derive(Debug, Clone, Default)]
struct Track {
    received: [i64; 2],
    episode: [Option<u64>; 2],
    helped: [bool; 2],
}

/// Samples a game once per second into a [`Probe`].
struct Sampler {
    players: usize,
    /// Per army: plays a `hard`-based AI.
    hard: Vec<bool>,
    tracks: Vec<Track>,
    log_seen: usize,
    pair_seen: BTreeMap<(ArmyId, ArmyId), [i64; 2]>,
    overflow_seen: Vec<[i64; 2]>,
    /// `--ask-probe`: the army that asks like a player.
    probe_army: Option<ArmyId>,
    /// Phase 260 asks: `(army, resource)` → (opened, helped yet), and log positions.
    open_asks: BTreeMap<(ArmyId, u8), (u64, bool)>,
    ask_log_seen: usize,
    gifts_seen: usize,
    probe: Probe,
}

impl Sampler {
    fn new(players: usize, hard: Vec<bool>) -> Self {
        Self {
            players,
            hard,
            tracks: vec![Track::default(); players],
            log_seen: 0,
            pair_seen: BTreeMap::new(),
            overflow_seen: vec![[0; 2]; players],
            probe_army: None,
            open_asks: BTreeMap::new(),
            ask_log_seen: 0,
            gifts_seen: 0,
            probe: Probe::default(),
        }
    }

    fn sample(&mut self, w: &Skirmish) {
        use crate::skirmish::EFF_FULL;
        let ts = w.team_shares();
        let tick = w.tick();
        let pr = &mut self.probe;
        let eff = |a: &skirmish::Army, r: usize| if r == 0 { a.eff_mass_ppm } else { a.eff_energy_ppm };
        let stock = |a: &skirmish::Army, r: usize| if r == 0 { a.mass } else { a.energy };
        let req = |a: &skirmish::Army, r: usize| if r == 0 { a.req_mass } else { a.req_energy };
        let players = &w.armies()[..self.players.min(w.armies().len())];
        for a in players {
            if a.defeated {
                continue;
            }
            let i = a.id as usize;
            let t = a.team.min(1) as usize;
            for r in 0..2 {
                let got = ts.totals(a.id, r as u8).1;
                let tr = &mut self.tracks[i];
                let new_help = got > tr.received[r];
                if new_help
                    && let Some((t0, helped)) = self.open_asks.get_mut(&(a.id, r as u8))
                    && !*helped
                {
                    *helped = true;
                    if self.probe_army == Some(a.id) {
                        pr.p_helped[r] += 1;
                        pr.p_wait_s[r] += tick.saturating_sub(*t0) / 10;
                    } else {
                        pr.ask_helped += 1;
                        pr.ask_wait_s += tick.saturating_sub(*t0) / 10;
                    }
                }
                tr.received[r] = got;
                let stalled = eff(a, r) < EFF_FULL;
                if stalled {
                    pr.stall_s[t][r] += 1;
                }
                let short_s = (req(a, r) as i128 * (EFF_FULL - eff(a, r)) as i128 / EFF_FULL as i128) as i64 * 10;
                let floats = stalled
                    && players.iter().any(|b| {
                        b.id != a.id
                            && !b.defeated
                            && b.team == a.team
                            && eff(b, r) >= EFF_FULL
                            && stock(b, r) >= short_s
                    });
                if floats {
                    pr.stall_float_s[t][r] += 1;
                    if tr.episode[r].is_none() {
                        tr.episode[r] = Some(tick);
                        tr.helped[r] = false;
                        pr.episodes[r] += 1;
                    }
                }
                if let Some(start) = tr.episode[r] {
                    if new_help && !tr.helped[r] {
                        tr.helped[r] = true;
                        pr.helped[r] += 1;
                        pr.wait_s[r] += tick.saturating_sub(start) / 10;
                    }
                    if !floats {
                        if !tr.helped[r] {
                            pr.unhelped_s[r] += tick.saturating_sub(start) / 10;
                        }
                        tr.episode[r] = None;
                    }
                }
                let o = ts.overflow_in.get(i).map_or(0, |o| o[r]);
                pr.overflow[r] += (o - self.overflow_seen[i][r]) / crate::sim::SCALE;
                self.overflow_seen[i][r] = o;
            }
        }
        for c in &ts.log[self.log_seen..] {
            if c.pct == 0 && c.kind == skirmish::team_share::ShareChangeKind::Set {
                pr.stops += 1;
                let r = c.resource as usize;
                if w.army(c.to).is_some_and(|b| !b.defeated && eff(b, r) < EFF_FULL * 9 / 10) {
                    pr.early_stops += 1;
                }
            }
        }
        self.log_seen = ts.log.len();
        use skirmish::team_share::AskChangeKind;
        for c in &ts.ask_log[self.ask_log_seen..] {
            let key = (c.army, c.resource);
            let probe = self.probe_army == Some(c.army);
            match c.kind {
                AskChangeKind::Open => {
                    if let std::collections::btree_map::Entry::Vacant(v) = self.open_asks.entry(key) {
                        if probe {
                            pr.p_asks[c.resource as usize] += 1;
                        } else {
                            pr.asks += 1;
                        }
                        v.insert((c.tick, false));
                    }
                }
                AskChangeKind::Answered => {
                    if probe {
                        pr.p_answered[c.resource as usize] += 1;
                        if let Some((t0, _)) = self.open_asks.get(&key) {
                            pr.p_answer_s[c.resource as usize] += c.tick.saturating_sub(*t0) / 10;
                        }
                    } else {
                        pr.ask_answered += 1;
                    }
                    self.open_asks.remove(&key);
                }
                AskChangeKind::Withdrawn | AskChangeKind::Cleared => {
                    self.open_asks.remove(&key);
                }
            }
        }
        self.ask_log_seen = ts.ask_log.len();
        pr.gifts += (ts.gifts.len() - self.gifts_seen) as u32;
        self.gifts_seen = ts.gifts.len();
        let min = (tick / 600) as usize;
        for (&(f, t), tot) in &ts.pair_total {
            let seen = self.pair_seen.entry((f, t)).or_default();
            for r in 0..2 {
                let d = tot[r] - seen[r];
                if d == 0 {
                    continue;
                }
                seen[r] = tot[r];
                let v = &mut pr.by_min[r];
                if v.len() <= min {
                    v.resize(min + 1, 0);
                }
                v[min] += d;
                let hf = self.hard.get(f as usize).copied().unwrap_or(false) as usize;
                let ht = self.hard.get(t as usize).copied().unwrap_or(false) as usize;
                pr.by_level[hf][ht][r] += d;
            }
        }
    }

    /// Whole units for the report.
    fn finish(mut self) -> Probe {
        for r in 0..2 {
            for v in &mut self.probe.by_min[r] {
                *v /= crate::sim::SCALE;
            }
            for a in 0..2 {
                for b in 0..2 {
                    self.probe.by_level[a][b][r] /= crate::sim::SCALE;
                }
            }
        }
        self.probe
    }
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
pub(crate) fn split_teams(starts: &[(i64, i64)], per_team: usize) -> Vec<(usize, u8)> {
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

#[allow(clippy::too_many_arguments)]
fn play(
    catalog: &skirmish::Catalog,
    map: &skirmish::MapContext,
    per_team: usize,
    seed: u64,
    share: Share,
    max_ticks: u64,
    pre260: bool,
    ask_probe: bool,
    pre260_team: Option<u8>,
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
    let mut hard = Vec::new();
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
            hard.push(d == Difficulty::Hard);
            // `--ask-probe`: team 0's first army neither gives nor asks by itself; the bench
            // asks for it every minute (below), as a player with the ask button would.
            let on = on && !(ask_probe && team == 0 && k == 0);
            let ai = ScriptedAi::with_difficulty(i as ArmyId, d).with_team_share(on);
            if pre260 || pre260_team == Some(team) { ai.before_phase260() } else { ai }
        })
        .collect();
    let mut sampler = Sampler::new(2 * per_team, hard);
    let probe_army = teams.iter().position(|&(_, t)| t == 0).filter(|_| ask_probe).map(|i| i as ArmyId);
    sampler.probe_army = probe_army;
    while w.tick() < max_ticks && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        // `--ask-probe`: from minute 3, once a minute, ask for each resource without an open
        // ask; the amount is the panel's (what the army lacks, else the room in its storage).
        if let Some(pa) = probe_army
            && w.tick() >= 1_800
            && w.tick().is_multiple_of(600)
            && w.army(pa).is_some_and(|a| !a.defeated)
        {
            let e = crate::skirmish_ai::team_share::Eco::read(&w, pa);
            for r in 0..2u8 {
                if w.team_shares().ask_of(pa, r).is_none() {
                    let x = &e[r as usize];
                    let need = x.need(10);
                    let amount = if need > 0 { need } else { (x.cap - x.stock).max(0) };
                    if amount > 0 {
                        w.issue(pa, skirmish::Command::Ask { resource: r, amount });
                    }
                }
            }
        }
        w.step();
        if w.tick().is_multiple_of(10) {
            sampler.sample(&w);
        }
    }
    sampler.sample(&w);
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
        probe: sampler.finish(),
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
    // Phase 260: every AI plays Phase 195's sharing rule (the rules-42 AI) instead of sharing by need.
    let pre260 = args.iter().any(|a| a == "--pre260");
    // Phase 260: team 0's first army asks like a player (see `play`).
    let ask_probe = args.iter().any(|a| a == "--ask-probe");
    // Phase 260: that team plays the rules-42 sharing (`pre260`), the other shares by need.
    let pre260_team = match flag("--pre260-team") {
        Some(t) => Some(t.parse::<u8>().ok().filter(|t| *t <= 1).ok_or("--pre260-team must be 0 or 1")?),
        None => None,
    };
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
                    let g = play(&catalog, map, per_team, seed, share, max_ticks, pre260, ask_probe, pre260_team);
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
    print_probe(&games, pre260);
    if let Some(path) = flag("--out") {
        let rows: Vec<String> = games
            .iter()
            .map(|g| {
                format!(
                    "{{\"map\":\"{}\",\"seed\":{},\"winner_team\":{},\"ticks\":{},\"hash\":\"{}\",\"shares_started\":{},\"shares_stopped\":{},\"given\":[[{},{}],[{},{}]],\"kills\":[{},{}],\"probe\":{}}}",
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
                    g.kills[1],
                    g.probe.json()
                )
            })
            .collect();
        let body = format!(
            "{{\"teams\":{per_team},\"share\":\"{share_s}\",\"pre260\":{pre260},\"max_ticks\":{max_ticks},\"rules\":{},\"games\":[\n{}\n]}}\n",
            skirmish::RULES_VERSION,
            rows.join(",\n")
        );
        std::fs::write(&path, body).map_err(|e| format!("write {path}: {e}"))?;
    }
    Ok(())
}

impl Probe {
    fn json(&self) -> String {
        format!(
            "{{\"stall_s\":{:?},\"stall_float_s\":{:?},\"episodes\":{:?},\"helped\":{:?},\"wait_s\":{:?},\"unhelped_s\":{:?},\"by_min\":[{:?},{:?}],\"by_level\":{:?},\"overflow\":{:?},\"stops\":{},\"early_stops\":{},\"asks\":{},\"ask_helped\":{},\"ask_wait_s\":{},\"ask_answered\":{},\"gifts\":{},\"probe_asks\":[{:?},{:?},{:?},{:?},{:?}]}}",
            self.stall_s,
            self.stall_float_s,
            self.episodes,
            self.helped,
            self.wait_s,
            self.unhelped_s,
            self.by_min[0],
            self.by_min[1],
            self.by_level,
            self.overflow,
            self.stops,
            self.early_stops,
            self.asks,
            self.ask_helped,
            self.ask_wait_s,
            self.ask_answered,
            self.gifts,
            self.p_asks,
            self.p_helped,
            self.p_wait_s,
            self.p_answered,
            self.p_answer_s
        )
    }
}

/// Phase 260: the sharing columns, per game (means) over `games`.
fn print_probe(games: &[Game], pre260: bool) {
    let n = games.len().max(1) as f64;
    let sum = |f: &dyn Fn(&Probe) -> f64| games.iter().map(|g| f(&g.probe)).sum::<f64>();
    let per = |f: &dyn Fn(&Probe) -> f64| sum(f) / n;
    let res = ["mass", "energy"];
    println!("  phase 260 probe ({}):", if pre260 { "AIs play pre260 (Phase 195 rule)" } else { "AIs share by need" });
    for r in 0..2 {
        let given: f64 = per(&|p| p.by_level.iter().flatten().map(|v| v[r] as f64).sum());
        let ep = sum(&|p| p.episodes[r] as f64);
        let helped = sum(&|p| p.helped[r] as f64);
        println!(
            "    {}: given {:.0} /game (hard->hard {:.0}, hard->normal {:.0}, normal->hard {:.0}, normal->normal {:.0}); overflow from full allies {:.0} /game",
            res[r],
            given,
            per(&|p| p.by_level[1][1][r] as f64),
            per(&|p| p.by_level[1][0][r] as f64),
            per(&|p| p.by_level[0][1][r] as f64),
            per(&|p| p.by_level[0][0][r] as f64),
            per(&|p| p.overflow[r] as f64),
        );
        println!(
            "      stalled {:.0} s/game per team, of it {:.0} s while a teammate floats ({:.0} %); episodes {:.1}/game, helped {:.0} %, mean wait to help {:.1} s, unhelped episode time {:.0} s/game",
            per(&|p| (p.stall_s[0][r] + p.stall_s[1][r]) as f64 / 2.0),
            per(&|p| (p.stall_float_s[0][r] + p.stall_float_s[1][r]) as f64 / 2.0),
            100.0 * sum(&|p| (p.stall_float_s[0][r] + p.stall_float_s[1][r]) as f64)
                / sum(&|p| (p.stall_s[0][r] + p.stall_s[1][r]) as f64).max(1.0),
            ep / n,
            100.0 * helped / ep.max(1.0),
            sum(&|p| p.wait_s[r] as f64) / helped.max(1.0),
            per(&|p| p.unhelped_s[r] as f64),
        );
        let mut mins: Vec<f64> = Vec::new();
        for g in games {
            for (m, v) in g.probe.by_min[r].iter().enumerate() {
                if mins.len() <= m {
                    mins.resize(m + 1, 0.0);
                }
                mins[m] += *v as f64 / n;
            }
        }
        let fives: Vec<String> = mins.chunks(5).map(|c| format!("{:.0}", c.iter().sum::<f64>())).collect();
        println!("      given per 5 minutes: [{}]", fives.join(", "));
    }
    for r in 0..2 {
        let pa = sum(&|p| p.p_asks[r] as f64);
        if pa > 0.0 {
            let helped = sum(&|p| p.p_helped[r] as f64);
            let answered = sum(&|p| p.p_answered[r] as f64);
            println!(
                "    ask probe, {}: {:.1} asks/game; helped {:.0} % (mean {:.1} s to the first help); answered in full {:.0} % (mean {:.1} s)",
                res[r],
                pa / n,
                100.0 * helped / pa,
                sum(&|p| p.p_wait_s[r] as f64) / helped.max(1.0),
                100.0 * answered / pa,
                sum(&|p| p.p_answer_s[r] as f64) / answered.max(1.0),
            );
        }
    }
    let stops = sum(&|p| p.stops as f64);
    println!(
        "    share stops {:.1}/game, {:.0} % while the receiver still stalled below 90 %; gifts {:.1}/game; asks {:.1}/game, helped {:.0} % (mean {:.1} s to the first help), answered in full {:.0} %",
        stops / n,
        100.0 * sum(&|p| p.early_stops as f64) / stops.max(1.0),
        per(&|p| p.gifts as f64),
        per(&|p| p.asks as f64),
        100.0 * sum(&|p| p.ask_helped as f64) / sum(&|p| p.asks as f64).max(1.0),
        sum(&|p| p.ask_wait_s as f64) / sum(&|p| p.ask_helped as f64).max(1.0),
        100.0 * sum(&|p| p.ask_answered as f64) / sum(&|p| p.asks as f64).max(1.0),
    );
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
