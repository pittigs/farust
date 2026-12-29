//! Phase 108: `farust tournament` CLI and the headless tournament runner.
//!
//! - `farust tournament create --name NAME --tournament-name CUP [--format single|double|swiss:N]
//!   [--max-players N] [--maps A,B] [--faction-rule any|mirror|nomirror] [--mode MODE]
//!   [--ticks N] [--checkin-secs S] [--seed S] [--rendezvous ADDR]`
//! - `farust tournament join|checkin|status|list --name NAME [--tournament ID|NAME] ...`
//! - `farust tournament open-checkin|start|sweep --name ORGANIZER --tournament ID ...`
//! - `farust tournament run-headless --name NAME --tournament ID [GAME_DIR] [--caster NAME]
//!   [--timeout SECS] [--bind ADDR]` — plays every match of `NAME` (and spectates as the
//!   caster when `--caster` names this client) until the tournament finishes.
//!
//! The server side and the wire are in `rendezvous_tournament.rs`; the bracket engine
//! is in `tournament.rs`.

use std::time::Duration;

use crate::net::{self, Handshake, LockstepClient, LockstepCore, LockstepHost};
use crate::ranked::{client_key, ranked_outcome};
use crate::rendezvous::{
    TourneyReq, tournament_create, tournament_list, tournament_list_as, tournament_status, tourney_call,
};
use crate::skirmish::{ArmySetup, Skirmish};
use crate::tournament::{
    FactionRule, Format, MatchStatus, Phase, ReportOutcome, TMatch, TournamentView, TourneyConfig,
};

fn rv_of(args: &[String]) -> String {
    crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None))
}

fn name_of(args: &[String]) -> Result<String, String> {
    crate::flag_str(args, "--name").map(str::to_string).ok_or("--name NAME is required (your ranked name)".to_string())
}

/// Resolves `--tournament <hex id | name>` to a tournament id.
fn resolve(rv: &str, name: &str, key: u64, args: &[String]) -> Result<u64, String> {
    let spec =
        crate::flag_str(args, "--tournament").ok_or("--tournament ID is required (see farust tournament list)")?;
    if let Ok(id) = u64::from_str_radix(spec.trim_start_matches("0x"), 16)
        && spec.chars().all(|c| c.is_ascii_hexdigit() || c == 'x')
        && spec.len() >= 4
    {
        // A bare name could be all hex digits; prefer an exact id match, else the name.
        if tournament_status(rv, name, key, id).is_ok() {
            return Ok(id);
        }
    }
    let all = if name.is_empty() { tournament_list(rv)? } else { tournament_list_as(rv, name, key)? };
    let hits: Vec<&TournamentView> = all.iter().filter(|v| v.cfg.name.eq_ignore_ascii_case(spec)).collect();
    match hits.as_slice() {
        [v] => Ok(v.id),
        [] => Err(format!("no tournament named '{spec}' on {rv}")),
        _ => Err(format!("several tournaments named '{spec}'; use the hex id from farust tournament list")),
    }
}

fn call_view(rv: &str, name: &str, key: u64, req: TourneyReq) -> Result<TournamentView, String> {
    let (_, blob) = tourney_call(rv, name, key, req)?;
    crate::rendezvous::view_from_bytes(&blob)
}

fn print_view(v: &TournamentView) {
    println!("tournament {:016x}", v.id);
    for l in v.describe() {
        println!("{l}");
    }
    if !v.my_tickets.is_empty() {
        println!(
            "your report tickets: {}",
            v.my_tickets.iter().map(|(m, t)| format!("#{m}:{t:016x}")).collect::<Vec<_>>().join(" ")
        );
    }
}

/// `farust tournament ...`
pub fn cmd_tournament(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust tournament <create|join|checkin|status|list|open-checkin|start|sweep|forfeit|reset|caster|run-headless> --name NAME [--tournament ID|NAME] [--rendezvous ADDR]";
    let sub = args.get(2).map(String::as_str).filter(|a| !a.starts_with("--")).unwrap_or("list");
    let rv = rv_of(args);
    match sub {
        "list" => {
            let name = crate::flag_str(args, "--name").unwrap_or("");
            let all =
                if name.is_empty() { tournament_list(&rv)? } else { tournament_list_as(&rv, name, client_key()?)? };
            if all.is_empty() {
                println!("no tournaments on {rv}");
            }
            for v in &all {
                println!(
                    "{:016x}  {:<24} {:<22} {:<12} {} entrants{}",
                    v.id,
                    v.cfg.name,
                    v.cfg.format.label(),
                    v.phase.label(),
                    v.entrants.len(),
                    v.champion.as_ref().map_or(String::new(), |c| format!(" champion={c}"))
                );
            }
            Ok(())
        }
        "create" => {
            let name = name_of(args)?;
            let tname = crate::flag_str(args, "--tournament-name")
                .or_else(|| crate::flag_str(args, "--tournament"))
                .ok_or("create needs --tournament-name NAME")?;
            let format = match crate::flag_str(args, "--format") {
                Some(f) => Format::parse(f).ok_or("bad --format (single|double|swiss|swiss:N)")?,
                None => Format::SingleElim,
            };
            let maps = crate::flag_str(args, "--maps").unwrap_or("SCMP_001");
            let cfg = TourneyConfig {
                name: tname.to_string(),
                format,
                max_players: crate::flag_usize(args, "--max-players").unwrap_or(8),
                map_pool: maps.split(',').map(|s| s.trim().to_string()).collect(),
                faction_rule: match crate::flag_str(args, "--faction-rule") {
                    Some(f) => FactionRule::parse(f).ok_or("bad --faction-rule (any|mirror|nomirror)")?,
                    None => FactionRule::Any,
                },
                game_mode: crate::flag_str(args, "--mode").unwrap_or("assassination").to_string(),
                tick_limit: crate::flag_usize(args, "--ticks").unwrap_or(3600) as u64,
                checkin_secs: crate::flag_usize(args, "--checkin-secs").unwrap_or(300) as u64,
                seed: crate::flag_usize(args, "--seed").unwrap_or(108) as u64,
            };
            cfg.validate()?;
            let v = tournament_create(&rv, &name, client_key()?, cfg)?;
            println!("Created tournament on {rv} (you are entered as organizer):");
            print_view(&v);
            Ok(())
        }
        "join" | "checkin" | "status" | "open-checkin" | "start" | "sweep" => {
            let name = name_of(args)?;
            let key = client_key()?;
            let id = resolve(&rv, &name, key, args)?;
            let req = match sub {
                "join" => TourneyReq::Join(id),
                "checkin" => TourneyReq::CheckIn(id),
                "status" => TourneyReq::Status(id),
                "open-checkin" => TourneyReq::OpenCheckIn(id),
                "sweep" => TourneyReq::Sweep(id),
                "start" => TourneyReq::Start { tourney: id, force: crate::has_flag(args, "--force") },
                _ => unreachable!(),
            };
            let v = call_view(&rv, &name, key, req)?;
            print_view(&v);
            Ok(())
        }
        "forfeit" | "reset" | "caster" => {
            let name = name_of(args)?;
            let key = client_key()?;
            let id = resolve(&rv, &name, key, args)?;
            let mid: u32 = crate::flag_usize(args, "--match").ok_or("--match N is required")? as u32;
            let req = match sub {
                "forfeit" => TourneyReq::Forfeit {
                    tourney: id,
                    match_id: mid,
                    loser: crate::flag_str(args, "--loser").ok_or("--loser NAME is required")?.to_string(),
                },
                "reset" => TourneyReq::ResetMatch { tourney: id, match_id: mid },
                "caster" => TourneyReq::AttachCaster {
                    tourney: id,
                    match_id: mid,
                    caster: crate::flag_str(args, "--caster").ok_or("--caster NAME is required")?.to_string(),
                },
                _ => unreachable!(),
            };
            let v = call_view(&rv, &name, key, req)?;
            print_view(&v);
            Ok(())
        }
        "run-headless" => run_headless_cmd(args, &rv),
        _ => Err(usage.into()),
    }
}

// ---------------------------------------------------------------------------
// Headless match play (shared by the CLI runner and the Phase 108 exit test)
// ---------------------------------------------------------------------------

/// The host's handshake for tournament match `m`: the fixed settings of the
/// tournament (map, seed, tick limit, game mode), players on teams 0/1.
pub fn tourney_handshake(
    v: &TournamentView,
    m: &TMatch,
    starts: &[(String, (i64, i64))],
    faction_count: usize,
) -> Result<Handshake, String> {
    let a = m.a.clone().ok_or("match has no player A")?;
    let b = m.b.clone().ok_or("match has no player B")?;
    let _ = (a, b);
    if starts.len() < 2 {
        return Err(format!("{} has only {} start spots for 2 players", m.map_id, starts.len()));
    }
    if faction_count == 0 {
        return Err("no factions loaded".into());
    }
    let (fa, fb) = v.cfg.faction_rule.headless_factions();
    let setups = vec![
        ArmySetup { name: starts[0].0.clone(), faction: fa % faction_count, start: starts[0].1, team: 0 },
        ArmySetup { name: starts[1].0.clone(), faction: fb % faction_count, start: starts[1].1, team: 1 },
    ];
    Ok(Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: m.map_id.clone(),
        seed: m.seed,
        setups,
        player_count: 2,
        turn_ticks: net::TURN_TICKS,
        input_delay: net::DEFAULT_INPUT_DELAY,
        tick_limit: v.cfg.tick_limit,
        assigned_army: 0,
        observers: if m.caster.is_some() { 1 } else { 0 },
        join_turn: 0,
        mods: Vec::new(),
        mission: None,
        factions: Vec::new(),
        map_hash: 0,
        map_dir: None,
        options: crate::skirmish::GameOptions::default(),
        game_mode: Some(v.cfg.game_mode.clone()),
    })
}

fn verify_tourney_handshake(v: &TournamentView, m: &TMatch, hs: &Handshake) -> Result<(), String> {
    let mut bad = Vec::new();
    if hs.map_id != m.map_id {
        bad.push(format!("map {} instead of {}", hs.map_id, m.map_id));
    }
    if hs.seed != m.seed || hs.tick_limit != v.cfg.tick_limit {
        bad.push(format!("seed/ticks {}/{} instead of {}/{}", hs.seed, hs.tick_limit, m.seed, v.cfg.tick_limit));
    }
    if hs.player_count != 2 || hs.setups.len() != 2 {
        bad.push(format!("{} players instead of 2", hs.player_count));
    }
    if hs.setups.first().is_none_or(|s| s.team != 0) || hs.setups.get(1).is_none_or(|s| s.team != 1) {
        bad.push("teams are not 0 vs 1".into());
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("host handshake differs from the tournament match: {}", bad.join("; ")))
    }
}

/// Plays match `match_id` of `view` as `name` over lockstep and reports the result.
/// `build_world` builds the sim world from the (verified) handshake.
#[allow(clippy::too_many_arguments)]
pub fn play_tourney_match(
    rv: &str,
    name: &str,
    key: u64,
    view: &TournamentView,
    match_id: u32,
    starts: &[(String, (i64, i64))],
    faction_count: usize,
    build_world: &dyn Fn(&Handshake) -> Result<Skirmish, String>,
    bind: &str,
    timeout: Duration,
) -> Result<(ReportOutcome, TournamentView), String> {
    let m = view.match_by_id(match_id).ok_or("no such match")?.clone();
    let ticket = view
        .my_tickets
        .iter()
        .find(|(id, _)| *id == match_id)
        .map(|(_, t)| *t)
        .ok_or("no report ticket for this match (not your match?)")?;
    let is_host = m.a.as_deref() == Some(name);
    let (mut transport, hs): (Box<dyn net::TurnTransport>, Handshake) = if is_host {
        let mut hs = tourney_handshake(view, &m, starts, faction_count)?;
        // Without a caster client attached the host must not wait for an observer.
        if m.caster.is_none() {
            hs.observers = 0;
        }
        let mut hosted = |code: &str| {
            tourney_call(rv, name, key, TourneyReq::Hosted { tourney: view.id, match_id, code: code.to_string() })
                .map(|_| ())
        };
        let on_join = |army, peer, relayed: bool| {
            println!("  tournament: army {army} joined from {peer} ({})", if relayed { "relay" } else { "direct" });
        };
        let (host, _, _) =
            LockstepHost::bind_players_with_code_opts(bind, rv, &hs, &mut hosted, Some(timeout), on_join)?;
        (Box::new(host), hs)
    } else {
        // Wait for the host to register the auto-created lobby's code.
        let deadline = std::time::Instant::now() + timeout;
        let code = loop {
            let v = tournament_status(rv, name, key, view.id)?;
            if let Some(c) = v.match_by_id(match_id).and_then(|x| x.lobby_code.clone()) {
                break c;
            }
            if std::time::Instant::now() >= deadline {
                return Err("timed out waiting for the match lobby code".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        let (client, hs, via) = LockstepClient::connect_code_retry(rv, &code, false, Duration::from_secs(30))?;
        verify_tourney_handshake(view, &m, &hs)?;
        println!("  tournament: joined {code} as army {} ({})", hs.assigned_army, via.label());
        (Box::new(client), hs)
    };
    let mut world = build_world(&hs)?;
    let mut core = LockstepCore::from_handshake(&world, &hs);
    let hash = net::run_headless(&mut *transport, &mut core, &mut world, hs.tick_limit)?;
    let outcome = ranked_outcome(&world, &hs.setups);
    let winner = match outcome {
        crate::rendezvous::MatchOutcome::Team(0) => m.a.clone(),
        crate::rendezvous::MatchOutcome::Team(_) => m.b.clone(),
        crate::rendezvous::MatchOutcome::Draw => None,
    };
    println!(
        "  tournament match #{}: {} at tick {} hash={:016x}; reporting...",
        match_id,
        outcome.label(),
        world.tick(),
        hash
    );
    crate::rendezvous::tournament_report(
        rv,
        name,
        key,
        view.id,
        match_id,
        ticket,
        winner.as_deref(),
        hash,
        world.tick(),
    )
}

/// Spectates match `match_id` as its attached caster (a live observer peer).
pub fn spectate_tourney_match(
    rv: &str,
    name: &str,
    key: u64,
    view: &TournamentView,
    match_id: u32,
    build_world: &dyn Fn(&Handshake) -> Result<Skirmish, String>,
    timeout: Duration,
) -> Result<u64, String> {
    let deadline = std::time::Instant::now() + timeout;
    let code = loop {
        let v = tournament_status(rv, name, key, view.id)?;
        if let Some(c) = v.match_by_id(match_id).and_then(|x| x.lobby_code.clone()) {
            break c;
        }
        if std::time::Instant::now() >= deadline {
            return Err("timed out waiting for the match lobby code".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    // Give the opponent a head start so it takes the player slot, not the observer's.
    std::thread::sleep(Duration::from_secs(2));
    let (mut client, hs, via) = LockstepClient::connect_code_retry(rv, &code, false, Duration::from_secs(30))?;
    println!("  caster: spectating match #{match_id} as army {} ({})", hs.assigned_army, via.label());
    let mut world = build_world(&hs)?;
    let mut core = LockstepCore::from_handshake(&world, &hs);
    net::run_headless(&mut client, &mut core, &mut world, hs.tick_limit)
}

fn run_headless_cmd(args: &[String], rv: &str) -> Result<(), String> {
    let usage = "usage: farust tournament run-headless --name NAME --tournament ID [GAME_DIR] [--rendezvous ADDR] [--caster NAME] [--timeout SECS] [--bind ADDR]";
    let name = name_of(args)?;
    let key = client_key()?;
    let id = resolve(rv, &name, key, args)?;
    let caster = crate::flag_str(args, "--caster").map(str::to_string);
    let timeout = Duration::from_secs(crate::flag_usize(args, "--timeout").unwrap_or(3600) as u64);
    let bind = crate::flag_str(args, "--bind").unwrap_or("127.0.0.1:0").to_string();
    let game_dir = args
        .iter()
        .skip(3)
        .find(|a| !a.starts_with("--") && a.as_str() != "run-headless")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let catalog = crate::skirmish::Catalog::load(&game_dir)?;
    let gd = game_dir.clone();
    run_headless_loop(
        rv,
        &name,
        key,
        id,
        caster.as_deref(),
        timeout,
        &bind,
        &|hs: &Handshake| {
            let map = crate::skirmish::MapContext::load(&gd, &hs.map_id)?;
            net::world_from_handshake(catalog.clone(), &map, hs)
        },
        &|map_id: &str| {
            let map = crate::skirmish::MapContext::load(&game_dir, map_id)?;
            Ok(map.starts.clone())
        },
        catalog.factions.len(),
    )
    .map_err(|e| format!("{e}\n{usage}"))?;
    Ok(())
}

/// The headless loop: play my ready matches (and spectate as `caster`) until the
/// tournament finishes. Generic over how worlds and start spots are built so the
/// exit test drives it with the synthetic catalog.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::type_complexity)]
pub fn run_headless_loop(
    rv: &str,
    name: &str,
    key: u64,
    tourney: u64,
    caster: Option<&str>,
    timeout: Duration,
    bind: &str,
    build_world: &dyn Fn(&Handshake) -> Result<Skirmish, String>,
    starts_for: &dyn Fn(&str) -> Result<Vec<(String, (i64, i64))>, String>,
    faction_count: usize,
) -> Result<TournamentView, String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut played: Vec<u32> = Vec::new();
    let mut spectated: Vec<u32> = Vec::new();
    loop {
        let view = tournament_status(rv, name, key, tourney)?;
        if view.phase == Phase::Finished {
            println!("tournament finished; champion: {}", view.champion.clone().unwrap_or_else(|| "?".into()));
            return Ok(view);
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("tournament not finished within {}s", timeout.as_secs()));
        }
        let mut acted = false;
        // Attach the caster to every ready match that has none yet (casting integration).
        if let Some(c) = caster {
            for m in &view.matches {
                if m.status == MatchStatus::Ready && m.caster.is_none() {
                    let _ = tourney_call(
                        rv,
                        name,
                        key,
                        TourneyReq::AttachCaster { tourney, match_id: m.id, caster: c.to_string() },
                    );
                }
            }
        }
        for m in &view.matches {
            if m.status == MatchStatus::Ready && m.involves(name) && !played.contains(&m.id) {
                let starts = starts_for(&m.map_id)?;
                let (outcome, _) = play_tourney_match(
                    rv,
                    name,
                    key,
                    &view,
                    m.id,
                    &starts,
                    faction_count,
                    build_world,
                    bind,
                    Duration::from_secs(120),
                )?;
                println!("  match #{} report: {:?}", m.id, outcome);
                played.push(m.id);
                acted = true;
            }
        }
        if let Some(c) = caster.filter(|c| *c == name) {
            for m in &view.matches {
                if m.status == MatchStatus::Ready
                    && m.caster.as_deref() == Some(c)
                    && !m.involves(name)
                    && !spectated.contains(&m.id)
                {
                    let h = spectate_tourney_match(rv, name, key, &view, m.id, build_world, Duration::from_secs(120))?;
                    println!("  caster: match #{} ended on hash {h:016x}", m.id);
                    spectated.push(m.id);
                    acted = true;
                }
            }
        }
        if !acted {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}
