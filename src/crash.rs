//! Phase 57: crash reporter and build identity.
//!
//! [`install`] adds a panic hook (after the default one printed the message) that writes
//! `crashes/<utc>-<pid>/crash.txt` under the data dir: build identity, OS/arch, command
//! line, thread, panic message and location, a forced backtrace, and — when the newest
//! desync dump is less than an hour old — its path and `report.txt`, so a crash right
//! after a desync ships everything needed to replay it. Nothing is uploaded; the path is
//! printed for the player to attach. `FARUST_NO_CRASH_REPORT=1` or the Phase 93
//! `crash_reports=false` setting disables it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Build identity, e.g. `farust 0.1.0 (rules v10, protocol v17, linux/x86_64, build local)`.
/// CI sets `FARUST_BUILD_ID` at compile time (tag or commit).
pub fn version_line() -> String {
    format!(
        "farust {} (rules v{}, protocol v{}, {}/{}, build {})",
        env!("CARGO_PKG_VERSION"),
        crate::skirmish::RULES_VERSION,
        crate::net::PROTOCOL_VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH,
        option_env!("FARUST_BUILD_ID").unwrap_or("local")
    )
}

/// Phase 96: short build identity recorded in replays, e.g. `farust 0.1.0 build local`.
pub fn build_id() -> String {
    format!("farust {} build {}", env!("CARGO_PKG_VERSION"), option_env!("FARUST_BUILD_ID").unwrap_or("local"))
}

/// Phase 157: whether a panic message is `println!` failing on a closed pipe (`farust
/// platform | head`): the reader went away, which is a normal end of the command.
pub fn is_closed_pipe_panic(msg: &str) -> bool {
    (msg.starts_with("failed printing to stdout") || msg.starts_with("failed printing to stderr"))
        && (msg.contains("Broken pipe")
            || msg.contains("os error 32)")
            || msg.contains("os error 232)")
            || msg.contains("pipe is being closed"))
}

fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    info.payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(non-string panic payload)".to_string())
}

/// Installs the crash-report panic hook. A print to a closed stdout / stderr pipe always
/// exits quietly with status 0 (Phase 157); the report itself is skipped with
/// `FARUST_NO_CRASH_REPORT`.
pub fn install() {
    let reports = std::env::var_os("FARUST_NO_CRASH_REPORT").is_none();
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = panic_message(info);
        if is_closed_pipe_panic(&msg) {
            std::process::exit(0);
        }
        default_hook(info);
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        // Phase 117: opt-in telemetry records ONLY an anonymized signature (no paths/text);
        // lock-free check, complete no-op while telemetry is off (default).
        crate::telemetry::record_crash_signature_if_enabled(location.as_deref(), &msg);
        // Phase 93: Options -> Interface -> Crash reports (read at panic time).
        if !reports || !crate::settings::crash_reports() {
            return;
        }
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let args: Vec<String> = std::env::args().collect();
        let desync = recent_desync(&crate::savegame::data_dir("desyncs"), Duration::from_secs(3600));
        let text = render_report(&msg, location.as_deref(), &thread, &args, &backtrace, desync.as_deref());
        match write_report(&crate::savegame::data_dir("crashes"), &text) {
            Ok(path) => eprintln!("farust crashed - crash report written to {}", path.display()),
            Err(e) => eprintln!("farust crashed - could not write a crash report: {e}"),
        }
    }));
}

/// The newest desync dump directory in `dir` modified within `max_age`.
fn recent_desync(dir: &Path, max_age: Duration) -> Option<PathBuf> {
    let now = SystemTime::now();
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?.modified().ok()?;
            (e.path().is_dir() && now.duration_since(m).unwrap_or_default() <= max_age).then(|| (m, e.path()))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, p)| p)
}

/// Crash report text (pure, for tests).
pub fn render_report(
    msg: &str,
    location: Option<&str>,
    thread: &str,
    args: &[String],
    backtrace: &str,
    desync: Option<&Path>,
) -> String {
    let mut t = String::new();
    t.push_str("FARust crash report\n===================\n");
    t.push_str(&format!("version:  {}\n", version_line()));
    t.push_str(&format!("time:     {} (UTC stamp)\n", crate::savegame::utc_stamp()));
    t.push_str(&format!("command:  {}\n", args.join(" ")));
    t.push_str(&format!("thread:   {thread}\n"));
    t.push_str(&format!("panic:    {msg}\n"));
    t.push_str(&format!("at:       {}\n", location.unwrap_or("(unknown)")));
    if let Some(d) = desync {
        t.push_str(&format!("\nrecent desync dump: {}\n", d.display()));
        if let Ok(r) = std::fs::read_to_string(d.join("report.txt")) {
            t.push_str("--- report.txt ---\n");
            t.push_str(&r.chars().take(64 * 1024).collect::<String>());
            t.push('\n');
        }
    }
    t.push_str("\nbacktrace:\n");
    t.push_str(backtrace);
    t.push('\n');
    t
}

fn write_report(base: &Path, text: &str) -> Result<PathBuf, String> {
    let dir = base.join(format!("{}-{}", crate::savegame::utc_stamp(), std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join("crash.txt");
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// `farust crash-test`: panics on purpose to exercise the crash reporter.
pub fn cmd_crash_test() -> Result<(), String> {
    panic!("farust crash-test: deliberate panic to exercise the crash reporter");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_pipe_print_panics_are_recognised() {
        assert!(is_closed_pipe_panic("failed printing to stdout: Broken pipe (os error 32)"));
        assert!(is_closed_pipe_panic("failed printing to stderr: Broken pipe (os error 32)"));
        assert!(is_closed_pipe_panic("failed printing to stdout: The pipe is being closed. (os error 232)"));
        assert!(!is_closed_pipe_panic("failed printing to stdout: No space left on device (os error 28)"));
        assert!(!is_closed_pipe_panic("Broken pipe while writing a replay"));
        assert!(!is_closed_pipe_panic("farust crash-test: deliberate panic"));
    }

    /// `farust platform` with its stdout pipe already closed exits 0 and writes no crash
    /// report (spawns the built binary when it exists next to the test executable).
    #[test]
    fn closed_stdout_exits_cleanly_without_a_crash_report() {
        let Some(exe) = farust_binary() else {
            return;
        };
        let data = std::env::temp_dir().join(format!("farust-epipe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        // A pipe whose read end is closed before the child starts: its first print fails.
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let child = std::process::Command::new(&exe)
            .arg("platform")
            // Phase 177: every per-user folder of the child (a release build, so not
            // sandboxed by `platform::test_sandbox`) points into this temp folder.
            .env("XDG_DATA_HOME", &data)
            .env("XDG_CONFIG_HOME", &data)
            .env("XDG_CACHE_HOME", &data)
            .env("APPDATA", &data)
            .env("LOCALAPPDATA", &data)
            .env("FARUST_DATA_DIR", &data)
            .env_remove("FARUST_NO_CRASH_REPORT")
            .stdout(writer)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "exit {:?}, stderr: {stderr}", out.status);
        assert!(!stderr.contains("panicked") && !stderr.contains("crash report"), "{stderr}");
        let crashes: Vec<_> = walk(&data).into_iter().filter(|p| p.ends_with("crash.txt")).collect();
        assert!(crashes.is_empty(), "crash report written: {crashes:?}");
        let _ = std::fs::remove_dir_all(&data);
    }

    /// `target/<profile>/farust` next to `target/<profile>/deps/<test exe>`.
    fn farust_binary() -> Option<PathBuf> {
        let me = std::env::current_exe().ok()?;
        let dir = me.parent()?.parent()?;
        let exe = dir.join(format!("farust{}", std::env::consts::EXE_SUFFIX));
        exe.is_file().then_some(exe)
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.push(p);
                }
            }
        }
        out
    }

    #[test]
    fn report_has_identity_panic_site_and_recent_desync() {
        let base = std::env::temp_dir().join(format!("farust-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let desyncs = base.join("desyncs");
        let dump = desyncs.join("20261127-army1");
        std::fs::create_dir_all(&dump).unwrap();
        std::fs::write(dump.join("report.txt"), "LOCKSTEP DESYNC at turn 7").unwrap();
        let found = recent_desync(&desyncs, Duration::from_secs(3600)).expect("recent dump");
        assert_eq!(found, dump);
        assert!(recent_desync(&base.join("none"), Duration::from_secs(3600)).is_none());

        let args = vec!["farust".to_string(), "join".to_string()];
        let text = render_report("boom", Some("src/x.rs:1:2"), "main", &args, "0: frame", Some(&found));
        assert!(text.contains(&version_line()));
        assert!(text.contains("panic:    boom") && text.contains("at:       src/x.rs:1:2"));
        assert!(text.contains("command:  farust join"));
        assert!(text.contains("LOCKSTEP DESYNC at turn 7"), "{text}");
        assert!(text.contains("backtrace:\n0: frame"));
        let path = write_report(&base.join("crashes"), &text).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(version_line().starts_with(&format!("farust {} (rules v", env!("CARGO_PKG_VERSION"))));
        let _ = std::fs::remove_dir_all(&base);
    }
}
