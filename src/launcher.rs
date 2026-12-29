//! Phase 3 of `docs/LAUNCHER-PLAN.md`: the launcher side of the launcher → match runner handoff.
//!
//! The launcher never plays a match. [`Launcher::play`] writes a [`MatchSpec`], starts
//! `farust match --spec FILE --result FILE` as a child process (with its window when the spec says
//! `window = true`), waits for it, reads the result file and returns a [`MatchReport`] the lobby
//! shows. Whatever the child does (finishes, fails, is killed, crashes, cannot start) the launcher
//! stays up and gets a report with a message; it never panics or exits because of a child.
//!
//! How a child's end is read (see `match_runner` for the other side):
//!
//! | result file | `.started` marker | report |
//! |---|---|---|
//! | readable | any | the file's own status (`finished`, `error`, `quit`) |
//! | unreadable | any | `error`, crashed |
//! | none | present | `killed`, crashed (the runner began and never wrote a result) |
//! | none | none | `error`, crashed (the process ended before it began, or never spawned) |

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use crate::match_runner::started_marker;
use crate::match_spec::{MatchResult, MatchSpec, Outcome, Status};

/// How a match ended, as the lobby shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchReport {
    pub result: MatchResult,
    /// The child ended without writing a readable result (killed, crashed, never started).
    pub crashed: bool,
    /// One line for the player.
    pub message: String,
}

/// Starts match runners and reads what they leave behind.
pub struct Launcher {
    exe: PathBuf,
    game_dir: PathBuf,
    work_dir: PathBuf,
    /// Matches played so far (also names the spec and result files).
    played: u32,
}

impl Launcher {
    /// `exe` is the farust binary to run as `exe match ...` (normally `current_exe()`), `work_dir`
    /// holds the spec and result files.
    pub fn new(exe: PathBuf, game_dir: PathBuf, work_dir: PathBuf) -> Self {
        Launcher { exe, game_dir, work_dir, played: 0 }
    }

    pub fn played(&self) -> u32 {
        self.played
    }

    /// Plays one match and returns its report. `on_started` runs once, right after the child is
    /// spawned, with the child and its result path (a test uses it to start the other player or to
    /// kill the child); the launcher waits for the child afterwards.
    pub fn play(&mut self, spec: &MatchSpec, on_started: &mut dyn FnMut(&mut Child, &Path)) -> MatchReport {
        self.played += 1;
        let spec_path = self.work_dir.join(format!("match-{}.spec.toml", self.played));
        let result_path = self.work_dir.join(format!("match-{}.result.toml", self.played));
        let marker = started_marker(&result_path);
        // A leftover from an earlier run must not be mistaken for this one.
        let _ = std::fs::remove_file(&result_path);
        let _ = std::fs::remove_file(&marker);

        let prepared = std::fs::create_dir_all(&self.work_dir)
            .map_err(|e| format!("cannot create {}: {e}", self.work_dir.display()))
            .and_then(|()| spec.to_toml())
            .and_then(|text| {
                std::fs::write(&spec_path, text).map_err(|e| format!("cannot write {}: {e}", spec_path.display()))
            });
        if let Err(e) = prepared {
            return report_failed(Status::Error, format!("the match could not be prepared: {e}"), true);
        }

        let mut child = match Command::new(&self.exe)
            .arg("match")
            .arg("--spec")
            .arg(&spec_path)
            .arg("--result")
            .arg(&result_path)
            .arg(&self.game_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                return report_failed(
                    Status::Error,
                    format!("the match process could not be started ({}): {e}", self.exe.display()),
                    true,
                );
            }
        };
        on_started(&mut child, &result_path);
        let exit = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => break Err(e.to_string()),
            }
        };
        let report = read_report(&result_path, &marker, exit);
        let _ = std::fs::remove_file(&marker);
        report
    }
}

/// Start-up step of the launcher (phase 5 of the plan): applies the update the player confirmed
/// and staged in an earlier session, before anything else runs. `None` = nothing was staged;
/// `Some(Ok(msg))` = installed; `Some(Err(msg))` = refused (wrong checksum, not newer) or failed,
/// the staged file is dropped. The launcher shows the message as its notice. `install` is the
/// program's own folder ([`crate::updater::install_dir`]), not the Forged Alliance folder.
pub fn apply_staged_update(install: Option<&Path>) -> Option<Result<String, String>> {
    crate::updater::apply_pending(install)
}

/// Turns what a child left behind into a report.
pub fn read_report(result_path: &Path, marker: &Path, exit: Result<ExitStatus, String>) -> MatchReport {
    let how = match &exit {
        Ok(s) => describe_exit(s),
        Err(e) => format!("could not be waited for: {e}"),
    };
    if result_path.exists() {
        return match MatchResult::load(result_path) {
            Ok(result) => {
                let message = message_for(&result);
                MatchReport { result, crashed: false, message }
            }
            Err(e) => report_failed(Status::Error, format!("the match left an unreadable result ({how}): {e}"), true),
        };
    }
    if marker.exists() {
        report_failed(Status::Killed, format!("the match process ended without a result ({how})"), true)
    } else {
        report_failed(Status::Error, format!("the match process ended before it started ({how})"), true)
    }
}

fn report_failed(status: Status, reason: String, crashed: bool) -> MatchReport {
    let result = MatchResult::failed(status, reason);
    let message = message_for(&result);
    MatchReport { result, crashed, message }
}

fn describe_exit(status: &ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("signal {sig}");
        }
    }
    match status.code() {
        Some(c) => format!("exit code {c}"),
        None => "no exit code".to_string(),
    }
}

/// The one line the lobby shows after a match.
pub fn message_for(r: &MatchResult) -> String {
    let reason = r.exit_reason.trim_end_matches('.');
    match r.status {
        Status::Finished => {
            let outcomes: Vec<&str> = r.outcomes.iter().map(|o| o.outcome.key()).collect();
            let decided = r.outcomes.iter().any(|o| o.outcome != Outcome::Unfinished);
            if decided {
                format!("Match over: {}. Armies: {}.", reason, outcomes.join(", "))
            } else {
                format!("Match over: {}.", reason)
            }
        }
        Status::Quit => format!("You left the match ({reason})."),
        Status::Killed => format!("The match stopped unexpectedly: {reason}. The launcher is still open."),
        Status::Error => format!("The match could not run: {reason}. The launcher is still open."),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn launcher_start_refuses_a_staged_file_with_a_wrong_checksum() {
        let game = std::env::temp_dir().join(format!("farust-launcher-upd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&game);
        let stage = game.join("update");
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(game.join("farust.exe"), b"old exe").unwrap();
        std::fs::write(stage.join("frontier-rift-9.0.0-windows-x86_64.zip"), b"tampered").unwrap();
        std::fs::write(
            stage.join("pending.ini"),
            format!("tag=v9.0.0\nfile=frontier-rift-9.0.0-windows-x86_64.zip\nkind=zip\nsha256={}\n", "1".repeat(64)),
        )
        .unwrap();
        let e = apply_staged_update(Some(&game)).unwrap().unwrap_err();
        assert!(e.contains("checksum"), "{e}");
        assert_eq!(std::fs::read(game.join("farust.exe")).unwrap(), b"old exe", "nothing replaced");
        assert!(apply_staged_update(Some(&game)).is_none());
    }

    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("farust-launcher-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    fn status(code: i32) -> ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(code << 8)
    }

    #[cfg(unix)]
    #[test]
    fn a_result_file_wins_over_the_exit_status() {
        let d = tmp("result");
        let result = d.join("r.toml");
        let mut r = MatchResult::failed(Status::Error, "no such map");
        r.save(&result).unwrap();
        let rep = read_report(&result, &started_marker(&result), Ok(status(1)));
        assert!(!rep.crashed);
        assert_eq!(rep.result.status, Status::Error);
        assert!(rep.message.contains("no such map"), "{}", rep.message);
        r.status = Status::Quit;
        r.exit_reason = "the match window was closed".into();
        r.save(&result).unwrap();
        assert_eq!(read_report(&result, &started_marker(&result), Ok(status(0))).result.status, Status::Quit);
        std::fs::remove_dir_all(&d).ok();
    }

    #[cfg(unix)]
    #[test]
    fn marker_without_result_is_killed_and_neither_is_error() {
        let d = tmp("marker");
        let result = d.join("r.toml");
        let marker = started_marker(&result);
        std::fs::write(&marker, "started").unwrap();
        let rep = read_report(&result, &marker, Ok(status(101)));
        assert!(rep.crashed);
        assert_eq!(rep.result.status, Status::Killed);
        assert!(rep.message.contains("exit code 101") && rep.message.contains("launcher is still open"));
        std::fs::remove_file(&marker).unwrap();
        let rep = read_report(&result, &marker, Ok(status(3)));
        assert!(rep.crashed);
        assert_eq!(rep.result.status, Status::Error);
        assert!(rep.message.contains("before it started"), "{}", rep.message);
        std::fs::write(&result, "this is not toml = = =").unwrap();
        let rep = read_report(&result, &marker, Ok(status(0)));
        assert!(rep.crashed && rep.result.status == Status::Error && rep.message.contains("unreadable"));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_missing_binary_is_a_report_not_a_panic() {
        let d = tmp("nobin");
        let mut l = Launcher::new(d.join("no-such-farust"), d.clone(), d.join("work"));
        let spec = crate::match_spec::MatchSpec::parse(&format!(
            "format = 1\nprotocol = {}\nrole = \"host\"\nmap = \"SCMP_001\"\nseed = 1\nticks = 10\n\
             [endpoint]\nkind = \"address\"\naddress = \"127.0.0.1:1\"\n\
             [[army]]\nspot = 1\nfaction = \"uef\"\n[[army]]\nspot = 2\nfaction = \"cybran\"\n\
             [[player]]\nname = \"A\"\narmy = 0\n[[player]]\nname = \"B\"\narmy = 1\n",
            crate::net::PROTOCOL_VERSION
        ))
        .unwrap();
        let rep = l.play(&spec, &mut |_, _| panic!("no child to start"));
        assert!(rep.crashed && rep.result.status == Status::Error, "{rep:?}");
        assert_eq!(l.played(), 1);
        std::fs::remove_dir_all(&d).ok();
    }
}
