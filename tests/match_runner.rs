//! Phase 2 of `docs/LAUNCHER-PLAN.md`: `farust match --spec FILE --result FILE`, run as a
//! process, the way the launcher runs it.
//!
//! * The error-path tests need no game data: a refused spec must still leave a result file
//!   (status `error`, the reason named) and no started marker.
//! * `loopback_host_and_join_finish_with_the_same_hash` is the phase 2 exit test: two runners on
//!   127.0.0.1, one hosting and one joining, finish the same match with the same final hash, and
//!   both result files say `finished`. It needs a Forged Alliance install: set `FA_PATH` to it.
//!   Without one it is skipped with a message, like the other FA-dependent tests.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The `farust` binary under test. Cargo bakes the build path in at compile time, but a nextest
/// archive run (the CI test shards) has no `farust` binary at that path; nextest sets
/// `CARGO_BIN_EXE_farust` at run time there, so that one is tried first.
fn farust_bin() -> Option<PathBuf> {
    let baked = option_env!("CARGO_BIN_EXE_farust").map(PathBuf::from);
    std::env::var_os("CARGO_BIN_EXE_farust").map(PathBuf::from).into_iter().chain(baked).find(|p| p.is_file())
}

fn farust() -> PathBuf {
    farust_bin().expect("the farust binary is built for cargo test")
}

/// `false` when the binary is not on disk. That happens only in a nextest archive, where the tests
/// that need it are skipped (as the legacy tests are); anywhere else it is a failure.
fn have_farust(test: &str) -> bool {
    if farust_bin().is_some() {
        return true;
    }
    assert!(std::env::var_os("NEXTEST").is_some(), "{test}: the farust binary is not built");
    eprintln!("skipping {test}: no farust binary in a nextest archive");
    false
}

/// A fresh scratch directory for one test.
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("farust-match-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// The protocol version of the binary under test (`farust version` prints it).
fn protocol() -> u32 {
    let out = Command::new(farust()).arg("version").output().expect("farust version");
    let text = String::from_utf8_lossy(&out.stdout);
    let rest = text.split("protocol v").nth(1).expect("protocol in version line");
    rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().expect("protocol number")
}

/// A spec with two human players. `role`, `endpoint` and `extra` are spliced in by the caller.
fn spec_text(protocol: u32, role: &str, endpoint: &str, ticks: u64, extra: &str) -> String {
    format!(
        "format = 1\nprotocol = {protocol}\nrole = \"{role}\"\nmap = \"SCMP_001\"\nseed = 42\nticks = {ticks}\n{extra}\n\
         [endpoint]\n{endpoint}\n\
         [[army]]\nspot = 1\nfaction = \"uef\"\n\
         [[army]]\nspot = 2\nfaction = \"cybran\"\n\
         [[player]]\nname = \"Alpha\"\narmy = 0\nteam = 0\n\
         [[player]]\nname = \"Bravo\"\narmy = 1\nteam = 1\n"
    )
}

/// Runs `farust match` to the end and returns its exit status.
fn run_match(spec: &Path, result: &Path, game_dir: &Path) -> std::process::ExitStatus {
    Command::new(farust())
        .arg("match")
        .arg("--spec")
        .arg(spec)
        .arg("--result")
        .arg(result)
        .arg(game_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("farust match runs")
}

fn marker_of(result: &Path) -> PathBuf {
    let mut s = result.as_os_str().to_owned();
    s.push(".started");
    PathBuf::from(s)
}

#[test]
fn refused_spec_writes_an_error_result() {
    if !have_farust("refused_spec_writes_an_error_result") {
        return;
    }
    let dir = scratch("protocol");
    let spec = dir.join("spec.toml");
    let result = dir.join("result.toml");
    let other = protocol() + 1;
    std::fs::write(&spec, spec_text(other, "host", "kind = \"address\"\naddress = \"127.0.0.1:1\"", 10, "")).unwrap();

    assert!(!run_match(&spec, &result, &dir).success(), "a refused spec must exit non-zero");
    let text = std::fs::read_to_string(&result).expect("result file exists");
    assert!(text.contains("status = \"error\""), "{text}");
    assert!(text.contains(&format!("protocol v{other}")), "{text}");
    assert!(!text.contains("final_hash"), "{text}");
    assert!(!marker_of(&result).exists(), "the started marker is removed once the result is written");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unknown_key_is_named_in_the_error_result() {
    if !have_farust("unknown_key_is_named_in_the_error_result") {
        return;
    }
    let dir = scratch("unknown");
    let spec = dir.join("spec.toml");
    let result = dir.join("result.toml");
    let text = spec_text(protocol(), "host", "kind = \"address\"\naddress = \"127.0.0.1:1\"", 10, "colour = \"red\"\n");
    std::fs::write(&spec, text).unwrap();

    assert!(!run_match(&spec, &result, &dir).success());
    let out = std::fs::read_to_string(&result).expect("result file exists");
    assert!(out.contains("status = \"error\""), "{out}");
    assert!(out.contains("'colour'"), "the key must be named: {out}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn missing_game_data_writes_an_error_result() {
    if !have_farust("missing_game_data_writes_an_error_result") {
        return;
    }
    let dir = scratch("nogame");
    let spec = dir.join("spec.toml");
    let result = dir.join("result.toml");
    let missing = dir.join("no-such-install");
    std::fs::write(&spec, spec_text(protocol(), "host", "kind = \"address\"\naddress = \"127.0.0.1:1\"", 10, ""))
        .unwrap();

    assert!(!run_match(&spec, &result, &missing).success());
    let out = std::fs::read_to_string(&result).expect("result file exists");
    assert!(out.contains("status = \"error\""), "{out}");
    assert!(!out.contains("final_hash"), "a match that never ran has no hash: {out}");
    assert!(!marker_of(&result).exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// Waits for `child` and kills it when it takes longer than `limit`.
fn wait_or_kill(child: &mut std::process::Child, limit: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return status;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            panic!("match runner did not finish within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn loopback_host_and_join_finish_with_the_same_hash() {
    let Some(game_dir) =
        std::env::var_os("FA_PATH").map(PathBuf::from).filter(|d| d.join("gamedata/units.scd").is_file())
    else {
        eprintln!(
            "skipping loopback_host_and_join_finish_with_the_same_hash: no FA install (set FA_PATH to a folder with gamedata/units.scd)"
        );
        return;
    };
    let dir = scratch("loopback");
    // A free loopback port: bind, read it, release it.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let address = format!("127.0.0.1:{port}");
    let endpoint = format!("kind = \"address\"\naddress = \"{address}\"");
    let proto = protocol();
    let host_spec = dir.join("host-spec.toml");
    let join_spec = dir.join("join-spec.toml");
    std::fs::write(&host_spec, spec_text(proto, "host", &endpoint, 600, "")).unwrap();
    std::fs::write(&join_spec, spec_text(proto, "join", &endpoint, 600, "")).unwrap();
    let host_result = dir.join("host-result.toml");
    let join_result = dir.join("join-result.toml");

    let spawn = |spec: &Path, result: &Path| {
        Command::new(farust())
            .arg("match")
            .arg("--spec")
            .arg(spec)
            .arg("--result")
            .arg(result)
            .arg(&game_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn farust match")
    };
    let mut host = spawn(&host_spec, &host_result);
    let mut join = spawn(&join_spec, &join_result);
    let limit = Duration::from_secs(900);
    let host_status = wait_or_kill(&mut host, limit);
    let join_status = wait_or_kill(&mut join, limit);
    assert!(host_status.success(), "host runner failed: {host_status}");
    assert!(join_status.success(), "join runner failed: {join_status}");

    let h = std::fs::read_to_string(&host_result).expect("host result");
    let j = std::fs::read_to_string(&join_result).expect("join result");
    assert!(h.contains("status = \"finished\""), "{h}");
    assert!(j.contains("status = \"finished\""), "{j}");
    let hash = |text: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix("final_hash = \""))
            .and_then(|l| l.strip_suffix('"'))
            .map(str::to_string)
            .expect("final_hash")
    };
    assert_eq!(hash(&h), hash(&j), "both peers must agree on the final hash");
    assert_eq!(h.matches("[[outcome]]").count(), 2);
    std::fs::remove_dir_all(&dir).ok();
}
