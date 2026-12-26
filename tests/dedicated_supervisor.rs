//! Phase 6 exit tests of `docs/LAUNCHER-PLAN.md`: `farust dedicated --supervise` runs several
//! matches at once, one child process each.
//!
//! * `four_concurrent_matches_end_with_the_reference_hash`: 4 matches on loopback at the same time
//!   (a seatless server and two clients each) all end with the hash of the same match played alone.
//! * `killing_one_match_leaves_the_others_running`: one server child is killed mid-match; the other
//!   three finish with the reference hash and the supervisor still cleans up.
//!
//! * `a_partly_filled_match_is_closed_and_its_client_told_why`: `--fill-timeout` closes a match with
//!   one of two clients and tells that client why.
//!
//! All need a Forged Alliance install: set `FA_PATH`. Without one they are skipped with a message.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "../src/test_support/skip.rs"]
mod skip;

/// The `farust` binary under test: the path nextest sets at run time in an archive run, else the
/// one cargo built (see `tests/match_runner.rs`).
fn farust_bin() -> Option<PathBuf> {
    let baked = option_env!("CARGO_BIN_EXE_farust").map(PathBuf::from);
    std::env::var_os("CARGO_BIN_EXE_farust").map(PathBuf::from).into_iter().chain(baked).find(|p| p.is_file())
}

fn farust() -> PathBuf {
    farust_bin().expect("the farust binary is built for cargo test")
}

/// `false` when the binary is not on disk (a nextest archive): the test is skipped there.
fn have_farust(test: &str) -> bool {
    if farust_bin().is_some() {
        return true;
    }
    assert!(std::env::var_os("NEXTEST").is_some(), "{test}: the farust binary is not built");
    eprintln!("skipping {test}: no farust binary in a nextest archive");
    false
}
const TICKS: &str = "1200";
/// The tests start many processes and probe ports: one at a time.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn game_dir() -> Option<PathBuf> {
    std::env::var_os("FA_PATH").map(PathBuf::from).filter(|d| d.join("gamedata/units.scd").is_file())
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("farust-sup-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A base port with `n` free ports above it (best effort: bind and release each).
fn free_ports(n: u16) -> u16 {
    loop {
        let base = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        if base < 60000 && (0..n).all(|i| std::net::TcpListener::bind(("127.0.0.1", base + i)).is_ok()) {
            return base;
        }
    }
}

fn hash_in(text: &str, marker: &str) -> Option<String> {
    text.lines()
        .filter(|l| l.contains(marker))
        .find_map(|l| Some(l.split("hash=").nth(1)?.split_whitespace().next()?.to_string()))
}

fn client(port: u16, game: &Path, out: &Path) -> Child {
    Command::new(farust())
        .args(["join", &format!("127.0.0.1:{port}"), "--headless-ticks", TICKS])
        .arg(game)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(out).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn client")
}

fn wait_until(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !done() {
        assert!(t0.elapsed() < limit, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_child(c: &mut Child, limit: Duration) -> std::process::ExitStatus {
    let t0 = Instant::now();
    loop {
        if let Some(s) = c.try_wait().unwrap() {
            return s;
        }
        if t0.elapsed() > limit {
            let _ = c.kill();
            panic!("a process did not finish in time");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The same match played alone: one server, two clients. Returns the first client's final hash.
fn reference_hash(game: &Path, tag: &str) -> String {
    let dir = scratch(&format!("ref-{tag}"));
    let port = free_ports(1);
    let mut server = Command::new(farust())
        .args(["dedicated", "--bind", &format!("127.0.0.1:{port}"), "--players", "2", "--headless-ticks", TICKS])
        .arg(game)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let out = dir.join("client.txt");
    let out2 = dir.join("client2.txt");
    let mut c = client(port, game, &out);
    let mut c2 = client(port, game, &out2);
    assert!(wait_child(&mut c, Duration::from_secs(600)).success());
    assert!(wait_child(&mut c2, Duration::from_secs(600)).success());
    let _ = wait_child(&mut server, Duration::from_secs(60));
    let text = std::fs::read_to_string(&out).unwrap();
    let text2 = std::fs::read_to_string(&out2).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let (h1, h2) = (hash_in(&text, "lockstep client complete"), hash_in(&text2, "lockstep client complete"));
    assert_eq!(h1, h2, "both clients end on the same hash");
    h1.expect("reference hash")
}

struct Supervised {
    sup: Child,
    base: u16,
    logs: PathBuf,
    out: PathBuf,
}

fn start_supervisor(game: &Path, tag: &str) -> Supervised {
    let dir = scratch(tag);
    let base = free_ports(4);
    let logs = dir.join("logs");
    let out = dir.join("supervisor.txt");
    let sup = Command::new(farust())
        .args(["dedicated", "--supervise", "--bind", &format!("127.0.0.1:{base}")])
        .args(["--max-matches", "4", "--matches", "4", "--players", "2", "--headless-ticks", TICKS])
        .arg("--log-dir")
        .arg(&logs)
        .arg(game)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&out).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Every child is listening once its log says it waits for a client.
    wait_until("4 waiting matches", Duration::from_secs(120), || {
        (1..=4).all(|n| {
            std::fs::read_to_string(logs.join(format!("match-{n}.log"))).is_ok_and(|t| t.contains("waiting for"))
        })
    });
    Supervised { sup, base, logs, out }
}

#[test]
fn four_concurrent_matches_end_with_the_reference_hash() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(game) = game_dir() else {
        return skip::skip_no_fa();
    };
    let want = reference_hash(&game, "four");
    let mut s = start_supervisor(&game, "four");
    // Two clients per match; the pair of match `i` sits at indices 2i and 2i+1.
    let mut clients: Vec<(Child, PathBuf)> = (0..8u16)
        .map(|i| {
            let o = s.logs.join(format!("client-{i}.txt"));
            (client(s.base + i / 2, &game, &o), o)
        })
        .collect();
    for (c, o) in &mut clients {
        assert!(wait_child(c, Duration::from_secs(900)).success());
        let t = std::fs::read_to_string(&*o).unwrap();
        assert_eq!(hash_in(&t, "lockstep client complete").as_deref(), Some(want.as_str()), "client hash");
    }
    assert!(wait_child(&mut s.sup, Duration::from_secs(120)).success());
    let report = std::fs::read_to_string(&s.out).unwrap();
    assert_eq!(report.matches(&format!("hash={want}")).count(), 4, "{report}");
    assert!(report.contains("4 matches done"), "{report}");
    std::fs::remove_dir_all(s.logs.parent().unwrap()).ok();
}

#[test]
fn killing_one_match_leaves_the_others_running() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(game) = game_dir() else {
        return skip::skip_no_fa();
    };
    let want = reference_hash(&game, "kill");
    let mut s = start_supervisor(&game, "kill");
    let report = std::fs::read_to_string(&s.out).unwrap();
    // The victim is match 1; its pid is in the supervisor's line.
    let pid = report
        .lines()
        .find(|l| l.starts_with("match 1 waiting"))
        .and_then(|l| l.split("pid ").nth(1))
        .map(|p| p.trim_end_matches(')').to_string())
        .expect("pid of match 1");
    // Two clients per match; the pair of match `i` sits at indices 2i and 2i+1.
    let mut clients: Vec<(Child, PathBuf)> = (0..8u16)
        .map(|i| {
            let o = s.logs.join(format!("client-{i}.txt"));
            (client(s.base + i / 2, &game, &o), o)
        })
        .collect();
    // Once match 1 is running, kill its server.
    wait_until("match 1 running", Duration::from_secs(120), || {
        std::fs::read_to_string(s.logs.join("match-1.log")).is_ok_and(|t| t.contains("running "))
    });
    assert!(Command::new("kill").args(["-9", &pid]).status().unwrap().success());
    // Match 1's two clients lose their server; they end however they end.
    let (victims, others) = clients.split_at_mut(2);
    for v in victims {
        let _ = wait_child(&mut v.0, Duration::from_secs(300));
    }
    for (c, o) in others.iter_mut() {
        assert!(wait_child(c, Duration::from_secs(900)).success(), "an unaffected match failed");
        let t = std::fs::read_to_string(&*o).unwrap();
        assert_eq!(hash_in(&t, "lockstep client complete").as_deref(), Some(want.as_str()));
    }
    assert!(wait_child(&mut s.sup, Duration::from_secs(120)).success());
    let report = std::fs::read_to_string(&s.out).unwrap();
    assert_eq!(report.matches(&format!("hash={want}")).count(), 3, "{report}");
    assert!(report.contains("match 1 (port") && report.contains("4 matches done"), "{report}");
    std::fs::remove_dir_all(s.logs.parent().unwrap()).ok();
}

/// `--fill-timeout`: a match with one of two clients is closed when the limit runs out; the
/// waiting client is told why in words and the server ends cleanly. Needs `FA_PATH`.
#[test]
fn a_partly_filled_match_is_closed_and_its_client_told_why() {
    if !have_farust("a_partly_filled_match_is_closed_and_its_client_told_why") {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(game) = game_dir() else {
        return skip::skip_no_fa();
    };
    let dir = scratch("fill");
    let port = free_ports(1);
    let log = dir.join("server.txt");
    let mut server = Command::new(farust())
        .args(["dedicated", "--bind", &format!("127.0.0.1:{port}"), "--players", "2", "--fill-timeout", "3"])
        .arg(&game)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the server to wait", Duration::from_secs(120), || {
        std::fs::read_to_string(&log).is_ok_and(|t| t.contains("waiting for"))
    });
    let out = Command::new(farust())
        .args(["join", &format!("127.0.0.1:{port}"), "--headless-ticks", TICKS])
        .arg(&game)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(said.contains("only 1 of 2 players arrived within 3 seconds"), "{said}");
    assert!(wait_child(&mut server, Duration::from_secs(30)).success());
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("Dedicated server closed"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}
