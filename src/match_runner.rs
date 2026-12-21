//! Phase 2 of `docs/LAUNCHER-PLAN.md`: `farust match --spec FILE --result FILE [GAME_DIR]`.
//!
//! One match, one process (D2). The runner reads a [`MatchSpec`] (phase 1), turns it into the
//! arguments `farust host` or `farust join` take, and calls those commands' own code
//! ([`crate::run_host`], [`crate::run_join`]). The handshake, lockstep and headless loop are the
//! code the CLI runs, not a copy. A join over a rendezvous code uses the relay (D6).
//!
//! Files: the runner writes `RESULT.started` when it starts and deletes any old result. It writes
//! the result ([`MatchResult`]) when the match ends, when it fails and when it cannot start, then
//! deletes the marker. A process killed in between leaves the marker and no result; the launcher
//! reads that as `killed`.
//!
//! A spec with `window = true` runs the match with its window (`--play`); closing the window ends
//! the match with status `quit` and no hash. Replay recording is not in the runner yet.

use std::path::{Path, PathBuf};

use crate::match_spec::{ArmyOutcome, Endpoint, MatchResult, MatchSpec, ModSpec, Outcome, Role, Status};
use crate::skirmish::GameResult;

/// What a headless peer knows when its match loop has ended.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerEnd {
    /// State hash at the end (the value every peer must agree on).
    pub final_hash: u64,
    /// Tick the world stopped at.
    pub tick: u64,
    /// `Some` when the match was decided, `None` at the tick limit.
    pub result: Option<GameResult>,
    /// Map and seed of the handshake this peer played (checked against the spec for joiners).
    pub map_id: String,
    pub seed: u64,
    /// Armies in the handshake.
    pub armies: usize,
}

const USAGE: &str = "usage: farust match --spec FILE --result FILE [GAME_DIR]";

/// `farust match --spec FILE --result FILE [GAME_DIR]`.
///
/// Returns `Err` when the match ended with status `error`, after the result file is written, so the
/// process exits non-zero. A finished match returns `Ok`.
pub fn cmd_match(args: &[String]) -> Result<(), String> {
    let spec_path = flag_value(args, "--spec").ok_or(USAGE)?;
    let result_path = PathBuf::from(flag_value(args, "--result").ok_or(USAGE)?);
    let game_dir = positional(args).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);

    let marker = started_marker(&result_path);
    begin_run(&result_path, &marker, Path::new(spec_path))?;
    let result = match run_spec_file(Path::new(spec_path), &game_dir) {
        Ok(r) => r,
        Err(e) => MatchResult::failed(Status::Error, e),
    };
    finish_run(&result_path, &marker, &result)?;
    match result.status {
        Status::Error => Err(result.exit_reason.clone()),
        _ => Ok(()),
    }
}

/// Loads the spec, prints what was loaded, and plays it.
fn run_spec_file(path: &Path, game_dir: &Path) -> Result<MatchResult, String> {
    let spec = MatchSpec::load(path)?;
    print_spec(&spec);
    run_spec(&spec, game_dir)
}

/// Plays one spec. `Err` means the match did not get to play (a refusal or a failure before or
/// during the handshake); the caller turns it into an error result.
pub fn run_spec(spec: &MatchSpec, game_dir: &Path) -> Result<MatchResult, String> {
    if spec.replay.is_some() {
        return Err("replay recording is not in the match runner yet (phase 3): remove 'replay' from the spec".into());
    }
    check_mods(&spec.mods)?;
    let teams = army_teams(spec);
    let end = match spec.role {
        Role::Host => crate::run_host(&host_args(spec, game_dir, &teams))?,
        Role::Join => crate::run_join(&join_args(spec, game_dir), None)?,
    };
    let Some(end) = end else {
        if spec.window {
            // The window ran and was closed: there is no headless end state to report.
            return Ok(MatchResult {
                protocol: crate::net::PROTOCOL_VERSION,
                status: Status::Quit,
                final_hash: None,
                ticks: 0,
                outcomes: outcomes_all(spec.armies.len(), Outcome::Unfinished),
                exit_reason: "the match window was closed".into(),
            });
        }
        return Err("internal error: the match ended without a headless result".into());
    };

    let mut result = result_from_end(spec, &end, &teams);
    // A joiner plays whatever the host's handshake says; if that is not the spec, say so.
    if spec.role == Role::Join && (end.map_id != spec.map || end.seed != spec.seed) {
        result.status = Status::Error;
        result.exit_reason = format!(
            "the host's handshake does not match the spec: map {} seed {} (spec: map {} seed {})",
            end.map_id, end.seed, spec.map, spec.seed
        );
    }
    Ok(result)
}

/// The result of a match that ran to its end.
fn result_from_end(spec: &MatchSpec, end: &PeerEnd, teams: &[u32]) -> MatchResult {
    let (outcomes, exit_reason) = match end.result {
        Some(GameResult::Victory(winner)) => {
            let winner = winner as usize;
            let winning_team = teams.get(winner).copied();
            let outcomes = (0..end.armies)
                .map(|i| {
                    let won = i == winner || (winning_team.is_some() && teams.get(i).copied() == winning_team);
                    let outcome = if won { Outcome::Victory } else { Outcome::Defeat };
                    ArmyOutcome { army: i as u32, outcome }
                })
                .collect();
            (outcomes, format!("victory for army {winner} at tick {}", end.tick))
        }
        Some(GameResult::Draw) => (outcomes_all(end.armies, Outcome::Draw), format!("draw at tick {}", end.tick)),
        None => (
            outcomes_all(end.armies, Outcome::Unfinished),
            format!("tick limit {} reached at tick {}", spec.ticks, end.tick),
        ),
    };
    MatchResult {
        protocol: crate::net::PROTOCOL_VERSION,
        status: Status::Finished,
        final_hash: Some(end.final_hash),
        ticks: end.tick,
        outcomes,
        exit_reason,
    }
}

fn outcomes_all(armies: usize, outcome: Outcome) -> Vec<ArmyOutcome> {
    (0..armies).map(|i| ArmyOutcome { army: i as u32, outcome }).collect()
}

/// The team of every army: a player's team, or the army's own number for an AI army.
fn army_teams(spec: &MatchSpec) -> Vec<u32> {
    (0..spec.armies.len() as u32).map(|i| spec.players.iter().find(|p| p.army == i).map_or(i, |p| p.team)).collect()
}

/// The arguments `farust host` takes for this spec (`farust host` parses them).
pub fn host_args(spec: &MatchSpec, game_dir: &Path, teams: &[u32]) -> Vec<String> {
    let mut a: Vec<String> = vec!["farust".into(), "host".into()];
    match &spec.endpoint {
        Endpoint::Address(addr) => a.push(addr.clone()),
        Endpoint::Code { rendezvous, .. } => {
            a.extend(["--code".into(), "--rendezvous".into(), rendezvous.clone()]);
        }
        Endpoint::None => {}
    }
    a.push(spec.map.clone());
    a.push(game_dir.to_string_lossy().into_owned());
    if spec.window {
        a.push("--play".into());
    }
    let spots: Vec<String> = spec.armies.iter().map(|x| x.spot.to_string()).collect();
    let factions: Vec<String> = spec.armies.iter().map(|x| x.faction.clone()).collect();
    let team_list: Vec<String> = teams.iter().map(u32::to_string).collect();
    a.extend([
        "--players".into(),
        spec.players.len().to_string(),
        "--armies".into(),
        spots.join(","),
        "--factions".into(),
        factions.join(","),
        "--teams".into(),
        team_list.join(","),
        "--seed".into(),
        spec.seed.to_string(),
        "--headless-ticks".into(),
        spec.ticks.to_string(),
    ]);
    push_game_options(&mut a, spec);
    a
}

/// The arguments `farust join` takes for this spec. A join over a rendezvous code forces the
/// relay (D6); a direct address is a direct connection.
pub fn join_args(spec: &MatchSpec, game_dir: &Path) -> Vec<String> {
    let mut a: Vec<String> = vec!["farust".into(), "join".into()];
    match &spec.endpoint {
        Endpoint::Address(addr) => a.push(addr.clone()),
        Endpoint::Code { code, rendezvous } => {
            a.extend(["--code".into(), code.clone(), "--rendezvous".into(), rendezvous.clone(), "--relay".into()]);
        }
        Endpoint::None => {}
    }
    a.push(game_dir.to_string_lossy().into_owned());
    if spec.window {
        a.push("--play".into());
    }
    a
}

fn push_game_options(a: &mut Vec<String>, spec: &MatchSpec) {
    if let Some(m) = &spec.mode {
        a.extend(["--mode".into(), m.clone()]);
    }
    if let Some(v) = &spec.victory {
        a.extend(["--victory".into(), v.clone()]);
    }
    if let Some(c) = spec.unit_cap {
        a.extend(["--unit-cap".into(), c.to_string()]);
    }
}

/// Every required mod must be installed here at a version the spec accepts.
fn check_mods(want: &[ModSpec]) -> Result<(), String> {
    if want.is_empty() {
        return Ok(());
    }
    let have = crate::faction::mods_with_content(None);
    for m in want {
        let found = have.iter().find(|h| h.uid == m.uid).ok_or_else(|| {
            format!("mod {} is not installed or not enabled here (the match needs {})", m.uid, m.to_spec_string())
        })?;
        let version = crate::mod_index::Version::parse(&found.version)?;
        let req = crate::mod_index::VersionReq::parse(&m.req)?;
        if !req.matches(version) {
            return Err(format!(
                "mod {} is v{} here, but the match needs {}",
                m.uid,
                found.version,
                m.to_spec_string()
            ));
        }
    }
    Ok(())
}

fn print_spec(spec: &MatchSpec) {
    println!(
        "match spec: {} map {} seed {} ticks {} ({} players, {} armies)",
        spec.role.key(),
        spec.map,
        spec.seed,
        spec.ticks,
        spec.players.len(),
        spec.armies.len()
    );
    for (i, a) in spec.armies.iter().enumerate() {
        let who = match spec.players.iter().find(|p| p.army == i as u32) {
            Some(p) => format!("player \"{}\" team {}", p.name, p.team),
            None => "AI".to_string(),
        };
        println!("  army {i}: spot {} faction {} {who}", a.spot, a.faction);
    }
    if !spec.mods.is_empty() {
        let list: Vec<String> = spec.mods.iter().map(ModSpec::to_spec_string).collect();
        println!("  mods: {}", list.join(", "));
    }
}

/// `RESULT.started`: the marker a launcher looks for to tell `killed` from `never started`.
pub fn started_marker(result: &Path) -> PathBuf {
    let mut s = result.as_os_str().to_owned();
    s.push(".started");
    PathBuf::from(s)
}

/// Removes an old result, then writes the started marker. Fails when neither can be written.
fn begin_run(result: &Path, marker: &Path, spec: &Path) -> Result<(), String> {
    match std::fs::remove_file(result) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot clear the old result {}: {e}", result.display())),
    }
    std::fs::write(marker, format!("started pid={} spec={}\n", std::process::id(), spec.display()))
        .map_err(|e| format!("cannot write the started marker {}: {e}", marker.display()))
}

/// Writes the result, then removes the marker.
fn finish_run(result_path: &Path, marker: &Path, result: &MatchResult) -> Result<(), String> {
    result.save(result_path)?;
    // What was written must read back as the same result.
    if MatchResult::load(result_path)? != *result {
        return Err(format!("the result file {} does not read back as written", result_path.display()));
    }
    match std::fs::remove_file(marker) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove the started marker {}: {e}", marker.display())),
    }
}

/// The value after `flag`, if the flag is present.
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// The first positional argument after the subcommand (flags and their values are skipped).
fn positional(args: &[String]) -> Option<&str> {
    let mut i = 2usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--spec" || a == "--result" {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        return Some(a);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_spec::{ArmySpec, Endpoint, PlayerSpec, Role};

    fn spec(role: Role, endpoint: Endpoint) -> MatchSpec {
        MatchSpec {
            role,
            map: "SCMP_001".into(),
            seed: 7,
            ticks: 600,
            mods: Vec::new(),
            mode: Some("hill".into()),
            victory: None,
            unit_cap: Some(150),
            endpoint,
            armies: vec![
                ArmySpec { spot: 1, faction: "uef".into() },
                ArmySpec { spot: 2, faction: "cybran".into() },
                ArmySpec { spot: 3, faction: "aeon".into() },
            ],
            players: vec![
                PlayerSpec { name: "A".into(), army: 0, team: 0 },
                PlayerSpec { name: "B".into(), army: 1, team: 1 },
            ],
            replay: None,
            window: false,
        }
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn host_args_for_address_match_the_cli_contract() {
        let s = spec(Role::Host, Endpoint::Address("127.0.0.1:15000".into()));
        let teams = army_teams(&s);
        assert_eq!(teams, vec![0, 1, 2]);
        let a = host_args(&s, Path::new("/games/fa"), &teams);
        assert_eq!(
            a,
            strs(&[
                "farust",
                "host",
                "127.0.0.1:15000",
                "SCMP_001",
                "/games/fa",
                "--players",
                "2",
                "--armies",
                "1,2,3",
                "--factions",
                "uef,cybran,aeon",
                "--teams",
                "0,1,2",
                "--seed",
                "7",
                "--headless-ticks",
                "600",
                "--mode",
                "hill",
                "--unit-cap",
                "150",
            ])
        );
    }

    #[test]
    fn host_args_for_code_use_the_rendezvous_and_join_relays() {
        let endpoint = Endpoint::Code { code: "ABCD1234".into(), rendezvous: "rv.example:15050".into() };
        let s = spec(Role::Host, endpoint.clone());
        let a = host_args(&s, Path::new("G"), &army_teams(&s));
        assert_eq!(&a[1..6], &strs(&["host", "--code", "--rendezvous", "rv.example:15050", "SCMP_001"])[..]);
        let j = join_args(&spec(Role::Join, endpoint), Path::new("G"));
        assert_eq!(
            j,
            strs(&["farust", "join", "--code", "ABCD1234", "--rendezvous", "rv.example:15050", "--relay", "G"])
        );
    }

    #[test]
    fn join_args_for_address_connect_directly() {
        let j = join_args(&spec(Role::Join, Endpoint::Address("127.0.0.1:15000".into())), Path::new("G"));
        assert_eq!(j, strs(&["farust", "join", "127.0.0.1:15000", "G"]));
    }

    #[test]
    fn ai_armies_take_their_own_team() {
        let mut s = spec(Role::Host, Endpoint::Address("127.0.0.1:1".into()));
        s.players[1].team = 0;
        assert_eq!(army_teams(&s), vec![0, 0, 2]);
    }

    #[test]
    fn outcomes_follow_the_result_and_the_teams() {
        let s = spec(Role::Host, Endpoint::Address("127.0.0.1:1".into()));
        let mut end = PeerEnd {
            final_hash: 0xabc,
            tick: 600,
            result: Some(GameResult::Victory(0)),
            map_id: "SCMP_001".into(),
            seed: 7,
            armies: 3,
        };
        let r = result_from_end(&s, &end, &[0, 1, 0]);
        assert_eq!(r.status, Status::Finished);
        assert_eq!(r.final_hash, Some(0xabc));
        assert_eq!(
            r.outcomes.iter().map(|o| o.outcome).collect::<Vec<_>>(),
            vec![Outcome::Victory, Outcome::Defeat, Outcome::Victory]
        );
        assert_eq!(r.exit_reason, "victory for army 0 at tick 600");
        end.result = None;
        let r = result_from_end(&s, &end, &[0, 1, 2]);
        assert!(r.outcomes.iter().all(|o| o.outcome == Outcome::Unfinished));
        assert_eq!(r.exit_reason, "tick limit 600 reached at tick 600");
        end.result = Some(GameResult::Draw);
        let r = result_from_end(&s, &end, &[0, 1, 2]);
        assert!(r.outcomes.iter().all(|o| o.outcome == Outcome::Draw));
    }

    #[test]
    fn run_refuses_replay_before_playing() {
        let mut s = spec(Role::Host, Endpoint::Address("127.0.0.1:1".into()));
        s.replay = Some("x.frrep".into());
        let err = run_spec(&s, Path::new("/nonexistent")).unwrap_err();
        assert!(err.contains("replay"), "{err}");
    }

    #[test]
    fn marker_and_result_files_follow_the_run() {
        let dir = std::env::temp_dir().join(format!("farust-match-runner-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let result = dir.join("r.toml");
        let marker = started_marker(&result);
        assert_eq!(marker, dir.join("r.toml.started"));
        std::fs::write(&result, "stale").unwrap();
        begin_run(&result, &marker, Path::new("spec.toml")).unwrap();
        assert!(marker.is_file());
        assert!(!result.exists(), "an old result must not survive a new start");
        // A killed run: marker, no result.
        assert!(marker.is_file() && !result.exists());
        finish_run(&result, &marker, &MatchResult::failed(Status::Error, "boom")).unwrap();
        assert!(!marker.exists());
        assert_eq!(MatchResult::load(&result).unwrap().exit_reason, "boom");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn positional_skips_spec_and_result_values() {
        assert_eq!(positional(&strs(&["farust", "match", "--spec", "s.toml", "--result", "r.toml", "G"])), Some("G"));
        assert_eq!(positional(&strs(&["farust", "match", "--spec", "s.toml", "--result", "r.toml"])), None);
    }
}
