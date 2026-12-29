//! `farust launcher-script --script FILE [GAME_DIR]`: the launcher loop driven by a script instead
//! of a lobby, for the phase 3 exit test (lobby → match → result → lobby, repeated, with a forced
//! crash). It uses the same [`Launcher`] the menu will use; only the lobby is a script.
//!
//! ```toml
//! work_dir = "/tmp/launcher-work"    # optional; default: next to the script
//!
//! [[step]]
//! spec = "host-1.toml"               # the match this launcher plays
//! peer = "join-1.toml"               # optional: the other player, a second match runner
//! crash = false                      # optional: kill the match runner once it has started
//! ```
//!
//! Prints `cycle N: ...` after every match and `lobby: ready` each time the launcher is back at the
//! lobby. Exits 0 when the script ran to its end, whatever the matches did.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::content_pack::{TomlValue, parse_toml};
use crate::launcher::Launcher;
use crate::match_runner::started_marker;
use crate::match_spec::MatchSpec;

struct Step {
    spec: PathBuf,
    peer: Option<PathBuf>,
    crash: bool,
}

fn parse_script(text: &str, base: &Path) -> Result<(Option<PathBuf>, Vec<Step>), String> {
    let tables = parse_toml(text).map_err(|e| format!("launcher script: {e}"))?;
    let top = tables.first().ok_or("launcher script: empty file")?;
    for (k, _) in &top.entries {
        if k != "work_dir" {
            return Err(format!("launcher script: unknown key '{k}'"));
        }
    }
    let rel = |s: &str| -> PathBuf {
        let p = PathBuf::from(s);
        if p.is_absolute() { p } else { base.join(p) }
    };
    let work = top.get("work_dir").and_then(TomlValue::as_str).map(rel);
    let mut steps = Vec::new();
    for t in &tables[1..] {
        if t.header != "step" || !t.array {
            return Err(format!("launcher script: unknown table '{}'", t.header));
        }
        let mut step = Step { spec: PathBuf::new(), peer: None, crash: false };
        for (k, v) in &t.entries {
            match (k.as_str(), v) {
                ("spec", TomlValue::Str(s)) => step.spec = rel(s),
                ("peer", TomlValue::Str(s)) => step.peer = Some(rel(s)),
                ("crash", TomlValue::Bool(b)) => step.crash = *b,
                _ => return Err(format!("launcher script: bad key '{k}' in [[step]]")),
            }
        }
        if step.spec.as_os_str().is_empty() {
            return Err("launcher script: a [[step]] needs 'spec'".into());
        }
        steps.push(step);
    }
    Ok((work, steps))
}

/// Waits until `marker` exists (the runner has begun) or `limit` passes.
fn wait_for(marker: &Path, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if marker.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

pub fn cmd_launcher_script(args: &[String]) -> Result<(), String> {
    let script = args
        .iter()
        .position(|a| a == "--script")
        .and_then(|i| args.get(i + 1))
        .ok_or("usage: farust launcher-script --script FILE [GAME_DIR]")?;
    let script = PathBuf::from(script);
    let game_dir = {
        let mut i = 2;
        let mut found = None;
        while i < args.len() {
            if args[i] == "--script" {
                i += 2;
                continue;
            }
            if !args[i].starts_with("--") {
                found = Some(PathBuf::from(&args[i]));
                break;
            }
            i += 1;
        }
        found.unwrap_or_else(crate::scd::default_game_dir)
    };
    let base = script.parent().map(Path::to_path_buf).unwrap_or_default();
    let text = std::fs::read_to_string(&script).map_err(|e| format!("cannot read {}: {e}", script.display()))?;
    let (work, steps) = parse_script(&text, &base)?;
    let work = work.unwrap_or_else(|| base.join("launcher-work"));
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let mut launcher = Launcher::new(exe.clone(), game_dir.clone(), work.clone());

    match crate::launcher::apply_staged_update(crate::updater::install_dir().as_deref()) {
        Some(Ok(m)) => println!("launcher: update applied: {m}"),
        Some(Err(e)) => println!("launcher: update refused: {e}"),
        None => {}
    }
    println!("lobby: ready");
    for (n, step) in steps.iter().enumerate() {
        let n = n + 1;
        let spec = match MatchSpec::load(&step.spec) {
            Ok(s) => s,
            Err(e) => {
                println!("cycle {n}: skipped, bad spec: {e}");
                println!("lobby: ready");
                continue;
            }
        };
        let mut peer: Option<Child> = None;
        let report = launcher.play(&spec, &mut |child, result| {
            if step.crash {
                let _ = wait_for(&started_marker(result), Duration::from_secs(60));
                let _ = child.kill();
            } else if let Some(p) = &step.peer {
                let peer_result = work.join(format!("peer-{n}.result.toml"));
                peer = Command::new(&exe)
                    .arg("match")
                    .arg("--spec")
                    .arg(p)
                    .arg("--result")
                    .arg(&peer_result)
                    .arg(&game_dir)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok();
            }
        });
        if let Some(mut p) = peer {
            let _ = p.kill();
            let _ = p.wait();
        }
        let hash = report.result.final_hash.map(|h| format!("{h:016x}")).unwrap_or_else(|| "-".into());
        println!(
            "cycle {n}: status={} crashed={} hash={hash} | {}",
            report.result.status.key(),
            report.crashed,
            report.message
        );
        println!("lobby: ready");
    }
    println!("launcher: script done, {} matches", launcher.played());
    Ok(())
}
