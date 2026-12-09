//! Phase 83: a ranked match from the client's side.
//!
//! `farust queue 1v1|2v2 --name NAME` joins the rendezvous queue ([`QueueSession`]), waits
//! for the matchmaker's [`MatchAssignment`], and then plays it on the existing invite-code
//! lockstep path: army 0 hosts with the match's map, seed, teams and tick limit
//! ([`match_handshake`]), every other seat connects when the server hands it the code and
//! checks that the host's handshake is exactly the assigned match ([`verify_handshake`])
//! before confirming its army. At the end every peer computes the same [`MatchOutcome`] from
//! its own world ([`ranked_outcome`]) and reports it with the final tick and state hash; the
//! server rates the match only if all reports agree.

use std::time::Duration;

use crate::net::{self, Handshake, LockstepClient, LockstepCore, LockstepHost, TurnTransport};
use crate::rendezvous::{MatchAssignment, MatchOutcome, MatchReport, ProfileChoice, QueueMode, QueueSession};
use crate::skirmish::{ArmySetup, GameResult, Role, Skirmish};
use crate::skirmish_ai::ScriptedAi;

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The host's handshake for `a`: armies in seat order on the map's first start spots, the
/// assigned teams, factions (a random pick is derived from the match seed), seed and tick limit.
pub fn match_handshake(
    a: &MatchAssignment,
    starts: &[(String, (i64, i64))],
    faction_count: usize,
    mods: Vec<crate::mods::ModIdentity>,
) -> Result<Handshake, String> {
    let n = a.seats.len();
    if starts.len() < n {
        return Err(format!("{} has only {} start spots for {n} players", a.map_id, starts.len()));
    }
    if faction_count == 0 {
        return Err("no factions loaded".into());
    }
    let mut seats: Vec<_> = a.seats.iter().collect();
    seats.sort_by_key(|s| s.army);
    if seats.iter().enumerate().any(|(i, s)| s.army as usize != i) {
        return Err("assignment armies are not 0..n".into());
    }
    let setups = seats
        .iter()
        .map(|s| {
            let faction = match s.faction as usize {
                f if f < faction_count => f,
                _ => ((splitmix(a.seed) >> (8 * s.army as u32)) % faction_count as u64) as usize,
            };
            ArmySetup {
                name: starts[s.army as usize].0.clone(),
                faction,
                start: starts[s.army as usize].1,
                team: s.team,
            }
        })
        .collect();
    Ok(Handshake {
        sim_data: Vec::new(),
        map_id: a.map_id.clone(),
        seed: a.seed,
        setups,
        player_count: n,
        turn_ticks: net::TURN_TICKS,
        input_delay: net::DEFAULT_INPUT_DELAY,
        tick_limit: a.ticks,
        assigned_army: 0,
        observers: 0,
        join_turn: 0,
        mods,
        mission: None,
        factions: Vec::new(),
        map_hash: 0,
        map_dir: None,
        options: crate::skirmish::GameOptions::default(),
        game_mode: None,
    })
}

/// A joiner's check that the host set up exactly the assigned match (map, seed, tick limit,
/// seats and teams, this seat's army) — a host cannot quietly change the ranked setup.
pub fn verify_handshake(a: &MatchAssignment, hs: &Handshake) -> Result<(), String> {
    let n = a.seats.len();
    let mut bad = Vec::new();
    if hs.map_id != a.map_id {
        bad.push(format!("map {} instead of {}", hs.map_id, a.map_id));
    }
    if hs.seed != a.seed || hs.tick_limit != a.ticks {
        bad.push(format!("seed/ticks {}/{} instead of {}/{}", hs.seed, hs.tick_limit, a.seed, a.ticks));
    }
    if hs.player_count != n || hs.setups.len() != n || hs.observers != 0 || hs.mission.is_some() {
        bad.push(format!("{} players / {} armies instead of {n}", hs.player_count, hs.setups.len()));
    }
    for s in &a.seats {
        if hs.setups.get(s.army as usize).is_none_or(|st| st.team != s.team) {
            bad.push(format!("army {} is not on team {}", s.army, s.team));
        }
    }
    if hs.assigned_army != a.army {
        bad.push(format!("got army {} instead of {}", hs.assigned_army, a.army));
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("host handshake differs from the ranked match: {}", bad.join("; ")))
    }
}

/// Faction key of every army of a match (army order), as the Phase 84 report carries it.
pub fn match_factions(hs: &Handshake, factions: &[crate::skirmish::Faction]) -> Vec<String> {
    hs.setups
        .iter()
        .map(|s| factions.get(s.faction).map_or_else(|| format!("faction{}", s.faction), |f| f.key.clone()))
        .collect()
}

/// `--profile on|off` (opt in / out of the Phase 84 profile; absent = unchanged).
fn parse_profile_flag(args: &[String]) -> Result<ProfileChoice, String> {
    match crate::flag_str(args, "--profile") {
        None => Ok(ProfileChoice::Keep),
        Some("on" | "in" | "yes") => Ok(ProfileChoice::OptIn),
        Some("off" | "out" | "no") => Ok(ProfileChoice::OptOut),
        Some(other) => Err(format!("--profile takes on|off, not '{other}'")),
    }
}

/// Mass cost of each team's living non-commander units and structures.
pub fn team_scores(world: &Skirmish, setups: &[ArmySetup]) -> [i64; 2] {
    let mut score = [0i64; 2];
    for u in world.units().filter(|u| u.role != Role::Commander) {
        if let Some(team) = setups.get(u.army as usize).map(|s| s.team as usize).filter(|&t| t < 2) {
            score[team] += world.catalog().get(&u.type_id).map_or(0, |t| t.cost_mass);
        }
    }
    score
}

/// The ranked result every peer derives from its own (identical) world: the winner's team on
/// a victory; at the tick limit the team with more materiel on the field; else a draw.
pub fn ranked_outcome(world: &Skirmish, setups: &[ArmySetup]) -> MatchOutcome {
    match world.result() {
        Some(GameResult::Victory(army)) => {
            setups.get(army as usize).map_or(MatchOutcome::Draw, |s| MatchOutcome::Team(s.team))
        }
        Some(GameResult::Draw) => MatchOutcome::Draw,
        None => match team_scores(world, setups) {
            [a, b] if a > b => MatchOutcome::Team(0),
            [a, b] if b > a => MatchOutcome::Team(1),
            _ => MatchOutcome::Draw,
        },
    }
}

/// How a seat plays its assignment.
pub struct PlayOptions<'a> {
    pub rendezvous: &'a str,
    /// Listen address of a hosting seat (`0.0.0.0:0` = any port).
    pub bind_addr: &'a str,
    /// Host: all joiners must connect within this; joiner: the code must arrive within this.
    pub setup_timeout: Duration,
    /// AI playing the local army (`None` = the default skirmish AI).
    pub ai: Option<ScriptedAi>,
}

/// Plays `a` headless to its end and returns this seat's report (not yet sent).
/// `host_hs` is the host's handshake ([`match_handshake`]); joiners pass `None`.
pub fn play_match(
    mut q: QueueSession,
    a: &MatchAssignment,
    host_hs: Option<Handshake>,
    build_world: &dyn Fn(&Handshake) -> Result<Skirmish, String>,
    o: &PlayOptions,
) -> Result<(MatchReport, Handshake), String> {
    let (mut transport, hs): (Box<dyn TurnTransport>, Handshake) = if a.is_host() {
        let hs = host_hs.ok_or("the hosting seat needs a handshake")?;
        let host = {
            let mut hosted = |code: &str| q.send_hosted(a, code);
            let on_join = |army, peer, relayed: bool| {
                println!("  ranked: army {army} joined from {peer} ({})", if relayed { "relay" } else { "direct" });
            };
            let (host, _, _) = LockstepHost::bind_players_with_code_opts(
                o.bind_addr,
                o.rendezvous,
                &hs,
                &mut hosted,
                Some(o.setup_timeout),
                on_join,
            )?;
            host
        };
        (Box::new(host), hs)
    } else {
        let code = q.wait_code(a, o.setup_timeout)?;
        let (client, hs, via) =
            LockstepClient::connect_code_retry(o.rendezvous, &code, false, Duration::from_secs(30))?;
        verify_handshake(a, &hs)?;
        q.send_joined(a, hs.assigned_army)?;
        println!("  ranked: joined {code} as army {} ({})", hs.assigned_army, via.label());
        (Box::new(client), hs)
    };
    q.leave();
    let mut world = build_world(&hs)?;
    let mut core = LockstepCore::from_handshake(&world, &hs);
    let hash = match &o.ai {
        Some(ai) => {
            let ai = ScriptedAi::with_difficulty(hs.assigned_army, ai.difficulty);
            net::run_headless_ai(&mut *transport, &mut core, &mut world, hs.tick_limit, ai)?
        }
        None => net::run_headless(&mut *transport, &mut core, &mut world, hs.tick_limit)?,
    };
    let report = MatchReport {
        army: hs.assigned_army,
        outcome: ranked_outcome(&world, &hs.setups),
        final_tick: world.tick(),
        final_hash: hash,
    };
    Ok((report, hs))
}

/// This install's matchmaking key (binds the ranked names it uses): `FARUST_MM_KEY`, else a
/// random key kept in `<data>/matchmaking/player.key`.
pub fn client_key() -> Result<u64, String> {
    if let Ok(v) = std::env::var("FARUST_MM_KEY")
        && !v.is_empty()
    {
        let v = v.trim();
        let parsed = match v.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).ok(),
            None => v.parse::<u64>().ok(),
        };
        return parsed.ok_or_else(|| format!("invalid FARUST_MM_KEY '{v}'"));
    }
    let path = crate::savegame::data_dir("matchmaking").join("player.key");
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(k) = u64::from_str_radix(text.trim(), 16)
    {
        return Ok(k);
    }
    let key = crate::rendezvous::generate_token();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    std::fs::write(&path, format!("{key:016x}\n")).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(key)
}

/// Options shared by `farust queue` and `farust party` (Phase 106).
pub struct QueueOpts {
    pub rv: String,
    pub game_dir: std::path::PathBuf,
    pub catalog: crate::skirmish::Catalog,
    /// Faction index (`None` = random).
    pub faction: Option<u8>,
    pub ai: Option<ScriptedAi>,
    pub timeout: Duration,
    pub bind: String,
}

impl QueueOpts {
    /// Parses the common flags; positionals start at `args[first]` (the first one is the game
    /// folder), `value_flags` are the caller's own flags that take a value.
    pub fn parse(args: &[String], first: usize, value_flags: &[&str]) -> Result<Self, String> {
        if crate::has_flag(args, "--play") {
            return Err(
                "ranked --play is not supported yet: ranked matches run headless (pick the AI with --human-ai DIFF)"
                    .into(),
            );
        }
        let common = ["--name", "--rendezvous", "--faction", "--human-ai", "--queue-timeout", "--bind", "--profile"];
        let mut pos = Vec::new();
        let mut i = first;
        while i < args.len() {
            match args[i].as_str() {
                f if common.contains(&f) || value_flags.contains(&f) => i += 2,
                f if f.starts_with("--") => i += 1,
                p => {
                    pos.push(p);
                    i += 1;
                }
            }
        }
        let game_dir = pos.first().map(std::path::PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
        let rv = crate::flag_str(args, "--rendezvous")
            .map(str::to_string)
            .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
        let ai = crate::parse_human_ai(args)?;
        let catalog = crate::skirmish::Catalog::load(&game_dir)?;
        let faction = match crate::flag_str(args, "--faction") {
            None | Some("random") => None,
            Some(f) => Some(
                catalog
                    .faction_index(f)
                    .ok_or_else(|| format!("unknown faction '{f}' (uef, aeon, cybran, seraphim, random)"))?
                    as u8,
            ),
        };
        let timeout = Duration::from_secs(crate::flag_usize(args, "--queue-timeout").unwrap_or(600) as u64);
        let bind = crate::flag_str(args, "--bind").unwrap_or("0.0.0.0:0").to_string();
        Ok(Self { rv, game_dir, catalog, faction, ai, timeout, bind })
    }
}

/// `farust queue 1v1|2v2 --name NAME [GAME_DIR] ...`: queue, play the match headless with
/// the local army on the AI, report, and print the verdict.
pub fn cmd_queue(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust queue <1v1|2v2> --name NAME [GAME_DIR] [--rendezvous ADDR] [--faction uef|aeon|cybran|seraphim|random] [--human-ai DIFF] [--queue-timeout SECS] [--bind ADDR:PORT] [--profile on|off]";
    let mode = args.get(2).and_then(|m| QueueMode::parse(m)).ok_or(usage)?;
    let name = crate::flag_str(args, "--name").ok_or(usage)?;
    let profile = parse_profile_flag(args)?;
    let o = QueueOpts::parse(args, 3, &[])?;
    let (q, st) = QueueSession::join_with_profile(&o.rv, mode, name, client_key()?, o.faction, profile)?;
    match profile {
        ProfileChoice::OptIn => println!("Profile: opted in (rated matches are recorded; `farust profile {name}`)"),
        ProfileChoice::OptOut => println!("Profile: opted out (stored history deleted)"),
        ProfileChoice::Keep => {}
    }
    println!("Queued for {} as {name} on {} ({} waiting, window +/-{})", mode.label(), o.rv, st.queued, st.window);
    play_queued(&o, q, &|| {}).map(|_| ())
}

/// Waits for the match on `q` (`on_matched` runs once it is assigned), plays it headless,
/// reports and prints the verdict.
pub fn play_queued(
    o: &QueueOpts,
    mut q: QueueSession,
    on_matched: &dyn Fn(),
) -> Result<(MatchAssignment, crate::rendezvous::MatchResolution), String> {
    let mut last = std::time::Instant::now();
    let a = q.wait_matched(o.timeout, &mut |s| {
        if last.elapsed() >= Duration::from_secs(10) {
            last = std::time::Instant::now();
            println!("  waiting {}s: {} in queue, window +/-{}", s.waited_ms / 1000, s.queued, s.window);
        }
    })?;
    on_matched();
    let team = |t: u8| a.seats.iter().filter(|s| s.team == t).map(|s| s.rating).collect::<Vec<_>>();
    let me = a.me().ok_or("the assignment has no seat for this player")?;
    println!(
        "Matched: {} {:016x} on {} seed {} ({} ticks); you are army {} on team {}, team 0 win chance {:.1}%",
        a.mode.label(),
        a.match_id,
        a.map_id,
        a.seed,
        a.ticks,
        me.army,
        me.team,
        crate::rating::win_chance_permille(&team(0), &team(1)) as f64 / 10.0
    );
    for s in &a.seats {
        println!(
            "  army {} team {} {:<24} rating {} (mu {} sigma {}){}",
            s.army,
            s.team,
            s.name,
            s.rating.display(),
            s.rating.mu_points(),
            s.rating.sigma / 1000,
            if s.army == a.army { "  <- you" } else { "" }
        );
    }
    let catalog = &o.catalog;
    let map = crate::skirmish::MapContext::load(&o.game_dir, &a.map_id)?;
    let host_hs = match a.is_host() {
        true => Some(match_handshake(&a, &map.starts, catalog.factions.len(), catalog.mods.clone())?),
        false => None,
    };
    let build = |hs: &Handshake| net::world_from_handshake(catalog.clone(), &map, hs);
    let po =
        PlayOptions { rendezvous: &o.rv, bind_addr: &o.bind, setup_timeout: Duration::from_secs(90), ai: o.ai.clone() };
    let t0 = std::time::Instant::now();
    let (report, hs) = play_match(q, &a, host_hs, &build, &po)?;
    let factions = match_factions(&hs, &catalog.factions);
    println!(
        "ranked match complete: army={} {} at tick {} hash={:016x} ({:.0}ms); reporting...",
        report.army,
        report.outcome.label(),
        report.final_tick,
        report.final_hash,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    let res = crate::rendezvous::report_result_with_factions(&o.rv, &a, report, &factions, Duration::from_secs(300))?;
    if !res.rated {
        println!("match void (ratings unchanged): {}", res.reason);
        return Ok((a, res));
    }
    println!("match rated ({}):", res.reason);
    for u in &res.updates {
        println!(
            "  {:<24} team {} {} -> {} (mu {} -> {}, sigma {} -> {})",
            u.name,
            u.team,
            u.before.display(),
            u.after.display(),
            u.before.mu_points(),
            u.after.mu_points(),
            u.before.sigma / 1000,
            u.after.sigma / 1000
        );
    }
    Ok((a, res))
}

/// `farust ratings [1v1|2v2] [--name NAME] [--top N] [--rendezvous ADDR]`: the ladder.
pub fn cmd_ratings(args: &[String]) -> Result<(), String> {
    let mode = match args.get(2).filter(|a| !a.starts_with("--")) {
        Some(m) => Some(
            QueueMode::parse(m).ok_or("usage: farust ratings [1v1|2v2] [--name NAME] [--top N] [--rendezvous ADDR]")?,
        ),
        None => None,
    };
    let rv = crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
    let name = crate::flag_str(args, "--name").unwrap_or("");
    let top = crate::flag_usize(args, "--top").unwrap_or(20).clamp(1, 500) as u16;
    let entries = crate::rendezvous::query_ratings(&rv, mode, name, top)?;
    if entries.is_empty() {
        println!("no ratings on {rv}{}", if name.is_empty() { String::new() } else { format!(" for {name}") });
        return Ok(());
    }
    let mut rank = 0;
    let mut cur = None;
    for e in &entries {
        if cur != Some(e.mode) {
            cur = Some(e.mode);
            rank = 0;
            println!("{} ladder ({rv}): rank name rating (mu/sigma) games W-L-D", e.mode.label());
        }
        rank += 1;
        println!(
            "  {rank:>3}. {:<24} {:>5} ({}/{}) {:>4} {}-{}-{}",
            e.name,
            e.rating.display(),
            e.rating.mu_points(),
            e.rating.sigma / 1000,
            e.games,
            e.wins,
            e.losses,
            e.draws
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::rating::Rating;
    use crate::rendezvous::{MatchResolution, RatingEntry, query_ratings, test_server};
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;
    use std::collections::BTreeMap;

    const SPOTS: [(i64, i64); 4] = [(45, 45), (205, 205), (205, 45), (45, 205)];

    fn starts() -> Vec<(String, (i64, i64))> {
        SPOTS.iter().enumerate().map(|(i, &(x, y))| (format!("ARMY_{}", i + 1), (x * SCALE, y * SCALE))).collect()
    }

    fn world(hs: &Handshake) -> Result<Skirmish, String> {
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mass = hs.setups.iter().map(|s| (s.start.0 - 5 * SCALE, s.start.1 - 5 * SCALE)).collect();
        Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed)
    }

    pub(crate) struct SeatRun {
        pub(crate) name: String,
        pub(crate) a: MatchAssignment,
        pub(crate) report: MatchReport,
        pub(crate) res: MatchResolution,
        /// Faction key of every army, as reported (Phase 84).
        pub(crate) factions: Vec<String>,
    }

    /// The test key of a player name (stable per name).
    pub(crate) fn test_key(name: &str) -> u64 {
        name.bytes().map(u64::from).sum::<u64>()
    }

    /// One headless client: queue, play the assigned match, report (with `tamper` applied).
    fn client(
        rv: String,
        mode: QueueMode,
        name: String,
        key: u64,
        tamper: fn(&mut MatchReport),
        profile: ProfileChoice,
    ) -> SeatRun {
        let (q, _) = QueueSession::join_with_profile(&rv, mode, &name, key, Some((key % 2) as u8), profile).unwrap();
        play_tampered(&rv, &name, q, tamper)
    }

    /// Phase 106: waits for the match on an open queue stream, plays it and reports.
    pub(crate) fn play_assigned(rv: &str, name: &str, q: QueueSession) -> SeatRun {
        play_tampered(rv, name, q, |_| {})
    }

    fn play_tampered(rv: &str, name: &str, mut q: QueueSession, tamper: fn(&mut MatchReport)) -> SeatRun {
        let a = q.wait_matched(Duration::from_secs(20), &mut |_| {}).unwrap();
        let host_hs = a.is_host().then(|| match_handshake(&a, &starts(), 2, Vec::new()).unwrap());
        let o =
            PlayOptions { rendezvous: rv, bind_addr: "127.0.0.1:0", setup_timeout: Duration::from_secs(20), ai: None };
        let (mut report, hs) = play_match(q, &a, host_hs, &world, &o).unwrap();
        tamper(&mut report);
        let factions = match_factions(&hs, &test_catalog().factions);
        let res =
            crate::rendezvous::report_result_with_factions(rv, &a, report, &factions, Duration::from_secs(30)).unwrap();
        SeatRun { name: name.to_string(), a, report, res, factions }
    }

    /// Queues `names` in order (a short stagger keeps the queue order) and plays every match.
    fn round(rv: &str, mode: QueueMode, names: &[&str], tamper: fn(&mut MatchReport)) -> Vec<SeatRun> {
        round_with(rv, mode, names, tamper, |_| ProfileChoice::Keep)
    }

    /// [`round`] where `profile(name)` is each queue join's Phase 84 profile choice.
    pub(crate) fn round_with(
        rv: &str,
        mode: QueueMode,
        names: &[&str],
        tamper: fn(&mut MatchReport),
        profile: fn(&str) -> ProfileChoice,
    ) -> Vec<SeatRun> {
        let hs: Vec<_> = names
            .iter()
            .map(|&n| {
                let (rv, name) = (rv.to_string(), n.to_string());
                let (key, choice) = (test_key(n), profile(n));
                let h = std::thread::spawn(move || client(rv, mode, name, key, tamper, choice));
                std::thread::sleep(Duration::from_millis(30));
                h
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    }

    /// Per match: every seat agrees, the match is rated, the update is consistent.
    fn check_match(seats: &[&SeatRun]) -> MatchResolution {
        let a = &seats[0].a;
        let n = a.mode.players();
        assert_eq!(seats.len(), n);
        let mut armies: Vec<u8> = seats.iter().map(|s| s.report.army).collect();
        armies.sort();
        assert_eq!(armies, (0..n as u8).collect::<Vec<_>>(), "every seat played its own army");
        for s in seats {
            assert_eq!(s.report.army, s.a.army);
            assert_eq!((s.a.match_id, &s.a.seats), (a.match_id, &a.seats));
            let key = |r: &MatchReport| (r.outcome, r.final_tick, r.final_hash);
            assert_eq!(key(&s.report), key(&seats[0].report), "all peers end on the same hash and result");
            assert_eq!(s.res, seats[0].res, "every peer gets the same verdict");
        }
        assert_eq!(a.seats.iter().filter(|s| s.team == 0).count(), n / 2, "even teams");
        assert_eq!(seats[0].report.final_tick, a.ticks.div_ceil(net::TURN_TICKS) * net::TURN_TICKS);
        let res = seats[0].res.clone();
        assert!(res.rated, "agreeing reports rate the match: {res:?}");
        assert_eq!(res.updates.len(), n);
        let outcome = seats[0].report.outcome;
        let mut sum = 0i64;
        for u in &res.updates {
            let d = u.after.mu - u.before.mu;
            sum += d;
            assert!(u.after.sigma < u.before.sigma, "every game makes the system surer: {u:?}");
            match outcome {
                MatchOutcome::Team(t) if t == u.team => assert!(d > 0, "winner gains: {u:?}"),
                MatchOutcome::Team(_) => assert!(d < 0, "loser drops: {u:?}"),
                MatchOutcome::Draw => {}
            }
        }
        // Each match here is between equal-sigma teams, so the update is exactly zero-sum.
        assert_eq!(sum, 0, "zero-sum: {res:?}");
        res
    }

    fn by_match(runs: &[SeatRun]) -> BTreeMap<u64, Vec<&SeatRun>> {
        let mut m: BTreeMap<u64, Vec<&SeatRun>> = BTreeMap::new();
        for r in runs {
            m.entry(r.a.match_id).or_default().push(r);
        }
        m
    }

    fn ladder(rv: &str, mode: QueueMode) -> BTreeMap<String, RatingEntry> {
        query_ratings(rv, Some(mode), "", 50).unwrap().into_iter().map(|e| (e.name.clone(), e)).collect()
    }

    /// Phase 83 exit: four headless clients queue for 2v2, get matched, play over loopback
    /// lockstep, report, and the ratings update consistently; then a second 2v2 is balanced
    /// by the new ratings, the same four queue 1v1 as two pairs, and everything persists.
    #[test]
    fn four_headless_clients_queue_play_and_ratings_update_consistently() {
        let (srv, dir) = test_server("exit", |c| {
            c.match_ticks = 240;
            // Round 2 pairs players ~373 points apart: match them without waiting.
            c.base_window = 1000;
        });
        let rv = srv.local_addr().to_string();
        let names = ["Ash", "Birch", "Cedar", "Dogwood"];

        // Round 1: 2v2 between four new players.
        let r1 = round(&rv, QueueMode::TwoVsTwo, &names, |_| {});
        let m1 = by_match(&r1);
        assert_eq!(m1.len(), 1, "one 2v2 match");
        let res1 = check_match(&m1.values().next().unwrap()[..]);
        let lad = ladder(&rv, QueueMode::TwoVsTwo);
        assert_eq!(lad.len(), 4);
        for u in &res1.updates {
            assert_eq!(u.before, Rating::default());
            let e = &lad[&u.name];
            assert_eq!((e.rating, e.games), (u.after, 1), "the store holds exactly the reported update");
        }
        let total = |l: &BTreeMap<String, RatingEntry>| l.values().map(|e| e.rating.mu).sum::<i64>();
        assert_eq!(total(&lad), 4 * Rating::default().mu, "2v2 mu total conserved");

        // Round 2: the matchmaker balances teams by the new ratings (one round-1 winner and
        // one round-1 loser per team, unless round 1 was a draw).
        let r2 = round(&rv, QueueMode::TwoVsTwo, &names, |_| {});
        let m2 = by_match(&r2);
        assert_eq!(m2.len(), 1);
        let seats2 = &m2.values().next().unwrap()[..];
        let res2 = check_match_with_prior(seats2, &res1);
        if res1.reason != "draw" {
            let won1: Vec<&str> =
                res1.updates.iter().filter(|u| u.after.mu > u.before.mu).map(|u| u.name.as_str()).collect();
            for team in 0..2u8 {
                let members: Vec<&str> =
                    seats2[0].a.seats.iter().filter(|s| s.team == team).map(|s| s.name.as_str()).collect();
                assert_eq!(
                    members.iter().filter(|m| won1.contains(m)).count(),
                    1,
                    "balanced teams {members:?} vs winners {won1:?}"
                );
            }
        }
        let lad2 = ladder(&rv, QueueMode::TwoVsTwo);
        assert_eq!(total(&lad2), 4 * Rating::default().mu, "mu total still conserved");
        for u in &res2.updates {
            assert_eq!(u.before, lad[&u.name].rating, "round 2 starts from round 1's ratings");
            assert_eq!((lad2[&u.name].rating, lad2[&u.name].games), (u.after, 2));
        }

        // Round 3: the same four queue 1v1 and form two pairs (1v1 ratings are separate).
        let r3 = round(&rv, QueueMode::OneVsOne, &names, |_| {});
        let m3 = by_match(&r3);
        assert_eq!(m3.len(), 2, "two 1v1 matches");
        for seats in m3.values() {
            check_match(&seats[..]);
        }
        let lad1 = ladder(&rv, QueueMode::OneVsOne);
        assert_eq!(lad1.len(), 4);
        assert_eq!(total(&lad1), 4 * Rating::default().mu, "1v1 mu total conserved");
        assert_eq!(ladder(&rv, QueueMode::TwoVsTwo), lad2, "1v1 games leave 2v2 ratings alone");

        // Every client saw its own name in the assignment it played.
        for r in r1.iter().chain(&r2).chain(&r3) {
            assert_eq!(r.a.me().map(|s| s.name.as_str()), Some(r.name.as_str()));
        }

        // Ratings survive a server restart (same ratings dir).
        drop(srv);
        let srv = crate::rendezvous::RendezvousServer::bind_with_config(
            "127.0.0.1:0",
            crate::rendezvous::ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            crate::rendezvous::MatchmakingConfig { ratings_dir: dir.clone(), ..Default::default() },
        )
        .unwrap();
        let rv = srv.local_addr().to_string();
        assert_eq!(ladder(&rv, QueueMode::TwoVsTwo), lad2);
        assert_eq!(ladder(&rv, QueueMode::OneVsOne), lad1);
        let log = std::fs::read_to_string(dir.join("matches.log")).unwrap();
        assert_eq!(log.matches("status=rated").count(), 4, "{log}");
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// [`check_match`] for a match whose seats carry earlier ratings (sigma per team equal
    /// because all four played the same games, so still zero-sum).
    fn check_match_with_prior(seats: &[&SeatRun], prior: &MatchResolution) -> MatchResolution {
        for s in seats[0].a.seats.iter() {
            let p = prior.updates.iter().find(|u| u.name == s.name).unwrap();
            assert_eq!(s.rating, p.after, "the assignment carries the current rating");
        }
        check_match(seats)
    }

    /// A peer that reports a different final hash than its opponent voids the whole match.
    #[test]
    fn a_tampered_report_voids_the_played_match() {
        let (srv, dir) = test_server("tamper", |c| c.match_ticks = 120);
        let rv = srv.local_addr().to_string();
        let runs = round(&rv, QueueMode::OneVsOne, &["Eve", "Finn"], |r| {
            if r.army == 1 {
                r.final_hash ^= 0x1;
            }
        });
        assert_eq!(runs[0].a.match_id, runs[1].a.match_id);
        for r in &runs {
            assert!(!r.res.rated && r.res.reason.contains("disagree"), "{:?}", r.res);
            assert!(r.res.updates.is_empty());
        }
        assert_eq!(runs[0].res, runs[1].res);
        assert!(query_ratings(&rv, None, "", 10).unwrap().is_empty(), "nobody is rated");
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
