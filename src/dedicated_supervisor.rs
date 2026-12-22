//! Phase 6 of `docs/LAUNCHER-PLAN.md`: `farust dedicated --supervise` runs one `farust dedicated`
//! child process per match.
//!
//! A slot is a loopback/LAN port: slot `i` listens on `base port + i`, where the base is the port of
//! `--bind`. The supervisor keeps up to `--max-matches` children running, each one a normal
//! single-match `farust dedicated` that waits for its clients on its own port. When a child ends
//! (match over, crash, killed) the supervisor reaps it, reads its log for the final hash, and
//! opens a fresh waiting match on the freed port, until `--matches TOTAL` matches have been
//! started (`0` = keep going). A crash or hang in one child only ends that match; the others
//! never share memory or threads with it (decision D2).
//!
//! Nothing here touches the wire protocol or the sim: a child is exactly the existing
//! single-match server.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// What the supervisor was asked to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub host: String,
    pub base_port: u16,
    pub max_matches: usize,
    /// Matches to start in all; `0` = unlimited.
    pub total: usize,
    pub log_dir: PathBuf,
    /// The arguments of one child, with `--bind` still to be filled in per slot.
    pub child_args: Vec<String>,
}

/// `args` is the whole command line (`farust dedicated --supervise ...`).
pub fn parse(args: &[String]) -> Result<Plan, String> {
    const USAGE: &str = "usage: farust dedicated --supervise --bind ADDR:PORT [--max-matches N] [--matches TOTAL] [--log-dir DIR] [--idle-timeout SECS] [--fill-timeout SECS] [dedicated flags] [GAME_DIR]";
    let mut bind = None;
    let (mut max, mut total, mut log_dir) = (4usize, 0usize, None);
    let mut child_args = Vec::new();
    let mut i = 2;
    while i < args.len() {
        let a = args[i].as_str();
        let value = |i: usize| args.get(i + 1).map(String::as_str).ok_or_else(|| format!("{a} needs a value. {USAGE}"));
        match a {
            "--supervise" => i += 1,
            "--bind" => {
                bind = Some(value(i)?.to_string());
                i += 2;
            }
            "--max-matches" => {
                max = value(i)?.parse().map_err(|_| format!("invalid --max-matches. {USAGE}"))?;
                i += 2;
            }
            "--matches" => {
                total = value(i)?.parse().map_err(|_| format!("invalid --matches. {USAGE}"))?;
                i += 2;
            }
            "--log-dir" => {
                log_dir = Some(PathBuf::from(value(i)?));
                i += 2;
            }
            _ => {
                child_args.push(args[i].clone());
                i += 1;
            }
        }
    }
    let bind = bind.ok_or_else(|| USAGE.to_string())?;
    let (host, port) = bind.rsplit_once(':').ok_or_else(|| format!("--bind '{bind}' needs ADDR:PORT. {USAGE}"))?;
    let base_port: u16 = port.parse().map_err(|_| format!("invalid port in --bind '{bind}'"))?;
    if !(1..=64).contains(&max) {
        return Err(format!("--max-matches {max} out of range 1..=64"));
    }
    if base_port == 0 || base_port as usize + max > 65535 {
        return Err(format!("--bind port {base_port} leaves no room for {max} match ports"));
    }
    Ok(Plan {
        host: host.to_string(),
        base_port,
        max_matches: max,
        total,
        log_dir: log_dir.unwrap_or_else(|| std::env::temp_dir().join("farust-dedicated-logs")),
        child_args,
    })
}

/// The command line of the child for `slot`.
pub fn child_command(plan: &Plan, exe: &Path, slot: usize) -> Command {
    let mut c = Command::new(exe);
    c.arg("dedicated").arg("--bind").arg(format!("{}:{}", plan.host, plan.base_port as usize + slot));
    c.args(&plan.child_args);
    c
}

/// The final hash a child printed (`lockstep dedicated complete: ... hash=XXXX (..ms)`).
pub fn hash_from_log(log: &str) -> Option<String> {
    log.lines().filter(|l| l.contains("lockstep dedicated complete")).find_map(|l| {
        let rest = l.split("hash=").nth(1)?;
        Some(rest.split_whitespace().next()?.to_string())
    })
}

struct Running {
    child: Child,
    slot: usize,
    number: usize,
    log: PathBuf,
}

/// Kills whatever is still running when the supervisor ends for any reason.
struct Reaper(Vec<Running>);
impl Drop for Reaper {
    fn drop(&mut self) {
        for r in &mut self.0 {
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }
}

/// Runs the supervisor until `plan.total` matches have been started and ended.
pub fn run(plan: &Plan, exe: &Path) -> Result<(), String> {
    std::fs::create_dir_all(&plan.log_dir).map_err(|e| format!("cannot create {}: {e}", plan.log_dir.display()))?;
    println!(
        "Supervisor: up to {} concurrent matches on {}:{}..{}, logs in {}",
        plan.max_matches,
        plan.host,
        plan.base_port,
        plan.base_port as usize + plan.max_matches - 1,
        plan.log_dir.display()
    );
    let mut running = Reaper(Vec::new());
    let mut started = 0usize;
    loop {
        // Cleanup: reap every finished child, report it, free its port.
        let mut i = 0;
        while i < running.0.len() {
            match running.0[i].child.try_wait() {
                Ok(None) => i += 1,
                Ok(Some(status)) => {
                    let r = running.0.swap_remove(i);
                    let hash = std::fs::read_to_string(&r.log).ok().and_then(|t| hash_from_log(&t));
                    println!(
                        "match {} (port {}) ended: {status}, hash={}",
                        r.number,
                        plan.base_port as usize + r.slot,
                        hash.as_deref().unwrap_or("-")
                    );
                }
                Err(e) => {
                    let mut r = running.0.swap_remove(i);
                    let _ = r.child.kill();
                    let _ = r.child.wait();
                    println!("match {} could not be watched ({e}); stopped", r.number);
                }
            }
        }
        // Open new waiting matches while there is room.
        while running.0.len() < plan.max_matches && (plan.total == 0 || started < plan.total) {
            let Some(slot) = (0..plan.max_matches).find(|s| running.0.iter().all(|r| r.slot != *s)) else { break };
            started += 1;
            let log = plan.log_dir.join(format!("match-{started}.log"));
            let out = std::fs::File::create(&log).map_err(|e| format!("cannot create {}: {e}", log.display()))?;
            let err = out.try_clone().map_err(|e| e.to_string())?;
            match child_command(plan, exe, slot).stdin(Stdio::null()).stdout(out).stderr(err).spawn() {
                Ok(child) => {
                    println!("match {started} waiting on port {} (pid {})", plan.base_port as usize + slot, child.id());
                    running.0.push(Running { child, slot, number: started, log });
                }
                Err(e) => println!("match {started} could not be started: {e}"),
            }
        }
        if running.0.is_empty() && plan.total != 0 && started >= plan.total {
            println!("Supervisor: {started} matches done");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn flags_split_between_supervisor_and_children() {
        let p = parse(&a("farust dedicated --supervise --bind 0.0.0.0:7000 --max-matches 3 --matches 5 --players 2 --headless-ticks 600 /game")).unwrap();
        assert_eq!((p.host.as_str(), p.base_port, p.max_matches, p.total), ("0.0.0.0", 7000, 3, 5));
        assert_eq!(p.child_args, a("--players 2 --headless-ticks 600 /game"));
        let c = child_command(&p, Path::new("farust"), 2);
        let args: Vec<_> = c.get_args().map(|s| s.to_string_lossy().to_string()).collect();
        assert_eq!(args, a("dedicated --bind 0.0.0.0:7002 --players 2 --headless-ticks 600 /game"));
    }

    #[test]
    fn the_wait_limits_reach_the_match_children() {
        let p = parse(&a("farust dedicated --supervise --bind 0.0.0.0:7000 --fill-timeout 90 --idle-timeout 30 /game"))
            .unwrap();
        let cmd = child_command(&p, Path::new("farust"), 1);
        let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
        let at = args.iter().position(|x| x == "--fill-timeout").expect("--fill-timeout is passed on");
        assert_eq!(args[at + 1], "90");
        let at = args.iter().position(|x| x == "--idle-timeout").expect("--idle-timeout is passed on");
        assert_eq!(args[at + 1], "30");
    }

    #[test]
    fn bad_limits_are_refused() {
        assert!(parse(&a("farust dedicated --supervise")).is_err());
        assert!(parse(&a("farust dedicated --supervise --bind 1.2.3.4:7000 --max-matches 0")).is_err());
        assert!(parse(&a("farust dedicated --supervise --bind 1.2.3.4:65535 --max-matches 4")).is_err());
    }

    #[test]
    fn the_hash_is_read_from_the_child_log() {
        let log =
            "x\nlockstep dedicated complete: army=200 players=2 ticks=600 turns=60 hash=00ab12cd34ef5678 (12ms)\n";
        assert_eq!(hash_from_log(log).as_deref(), Some("00ab12cd34ef5678"));
        assert_eq!(hash_from_log("nothing"), None);
    }
}
