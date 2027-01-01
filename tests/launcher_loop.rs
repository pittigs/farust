//! Phase 3 of `docs/LAUNCHER-PLAN.md`: the launcher loop (lobby → match → result → lobby) as a
//! process, driven by `farust launcher-script` instead of the menu. The launcher starts each match
//! as a `farust match` child, reads its result and goes back to the lobby; a killed child must not
//! take the launcher down.
//!
//! This is the **headless** form of the exit test: the lobby is a script and the match runs
//! without a window (`window = false`). The windowed path (`window = true`, `--play`) is not
//! exercised here. `launcher_survives_a_crash_and_plays_three_matches` needs a Forged Alliance
//! install (`FA_PATH`); `refusals_keep_the_launcher_open` does not.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../src/sha256.rs"]
#[allow(dead_code)]
mod sha256;
#[path = "../src/test_support/skip.rs"]
mod skip;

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

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("farust-launcher-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn protocol() -> u32 {
    let out = Command::new(farust()).arg("version").output().expect("farust version");
    let text = String::from_utf8_lossy(&out.stdout);
    let rest = text.split("protocol v").nth(1).expect("protocol in version line");
    rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().expect("protocol number")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn spec_text(role: &str, port: u16, ticks: u64) -> String {
    format!(
        "format = 1\nprotocol = {}\nrole = \"{role}\"\nmap = \"SCMP_001\"\nseed = 42\nticks = {ticks}\n\
         [endpoint]\nkind = \"address\"\naddress = \"127.0.0.1:{port}\"\n\
         [[army]]\nspot = 1\nfaction = \"uef\"\n[[army]]\nspot = 2\nfaction = \"cybran\"\n\
         [[player]]\nname = \"Alpha\"\narmy = 0\nteam = 0\n[[player]]\nname = \"Bravo\"\narmy = 1\nteam = 1\n",
        protocol()
    )
}

/// Writes the host and join specs for one match and returns their file names.
fn write_pair(dir: &Path, n: usize) -> (String, String) {
    let port = free_port();
    let (h, j) = (format!("host-{n}.toml"), format!("join-{n}.toml"));
    std::fs::write(dir.join(&h), spec_text("host", port, 600)).unwrap();
    std::fs::write(dir.join(&j), spec_text("join", port, 600)).unwrap();
    (h, j)
}

fn run_script(dir: &Path, script: &str, game_dir: &Path) -> Vec<String> {
    std::fs::write(dir.join("script.toml"), script).unwrap();
    let out = Command::new(farust())
        .arg("launcher-script")
        .arg("--script")
        .arg(dir.join("script.toml"))
        .arg(game_dir)
        .output()
        .expect("launcher-script runs");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "the launcher must exit cleanly whatever the matches did:\n{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    text.lines().map(str::to_string).collect()
}

fn cycles(lines: &[String]) -> Vec<&String> {
    lines.iter().filter(|l| l.starts_with("cycle ")).collect()
}

fn lobby_count(lines: &[String]) -> usize {
    lines.iter().filter(|l| l.as_str() == "lobby: ready").count()
}

/// Every file below `dir` with its content.
fn snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(snapshot(&p));
        } else {
            out.insert(p.clone(), std::fs::read(&p).unwrap());
        }
    }
    out
}

/// #103: a staged update goes into the folder the program runs from. The Forged Alliance folder
/// is only read, also when something that looks like a staged update lies in it.
#[test]
fn an_update_goes_into_the_programs_folder_not_the_game_install() {
    use std::io::Write;
    if !have_farust("an_update_goes_into_the_programs_folder_not_the_game_install") {
        return;
    }
    let dir = scratch("update");
    let (app, fa) = (dir.join("app"), dir.join("fa"));
    std::fs::create_dir_all(app.join("content/farust-content")).unwrap();
    std::fs::write(app.join("FIRST-RUN.txt"), b"old notes").unwrap();
    let exe = app.join(farust().file_name().unwrap());
    std::fs::copy(farust(), &exe).unwrap();
    std::fs::create_dir_all(fa.join("gamedata")).unwrap();
    std::fs::write(fa.join("gamedata/units.scd"), b"fa data").unwrap();

    let mut zip_bytes = Vec::new();
    {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("frontier-rift-999/FIRST-RUN.txt", o).unwrap();
        w.write_all(b"new notes").unwrap();
        w.finish().unwrap();
    }
    let name = "frontier-rift-999.0.0-windows-x86_64.zip";
    let ini = format!("tag=v999.0.0\nfile={name}\nkind=zip\nsha256={}\n", sha256::hex(&sha256::digest(&zip_bytes)));
    for d in [&app, &fa] {
        std::fs::create_dir_all(d.join("update")).unwrap();
        std::fs::write(d.join("update").join(name), &zip_bytes).unwrap();
        std::fs::write(d.join("update/pending.ini"), &ini).unwrap();
    }
    let before = snapshot(&fa);
    std::fs::write(dir.join("script.toml"), "work_dir = \"work\"\n").unwrap();
    let run = || {
        let mut c = Command::new(&exe);
        c.arg("launcher-script").arg("--script").arg(dir.join("script.toml")).arg(&fa).env_remove("APPIMAGE");
        let out = c.output().expect("the copied program runs");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let first = run();
    assert!(first.contains("update applied: Updated to 999.0.0"), "{first}");
    assert_eq!(std::fs::read(app.join("FIRST-RUN.txt")).unwrap(), b"new notes");
    assert!(!app.join("update/pending.ini").exists());
    let second = run();
    assert!(!second.contains("launcher: update"), "applied once only: {second}");
    assert_eq!(snapshot(&fa), before, "the Forged Alliance folder is only read");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn refusals_keep_the_launcher_open() {
    if !have_farust("refusals_keep_the_launcher_open") {
        return;
    }
    let dir = scratch("nofa");
    let (h2, _) = write_pair(&dir, 2);
    let missing = dir.join("no-such-install");
    // 1: no game data, so an error result. 2: a bad spec. (A kill needs a runner that lingers,
    // which needs game data: see the other test.)
    std::fs::write(dir.join("bad.toml"), "format = 1\n").unwrap();
    let script = format!("[[step]]\nspec = \"{h2}\"\n[[step]]\nspec = \"bad.toml\"\n");
    let lines = run_script(&dir, &script, &missing);
    let c = cycles(&lines);
    assert_eq!(c.len(), 2, "{lines:#?}");
    assert!(c[0].contains("status=error") && c[0].contains("crashed=false"), "{}", c[0]);
    assert!(c[0].contains("The launcher is still open"), "{}", c[0]);
    assert!(c[1].contains("skipped, bad spec"), "{}", c[1]);
    assert_eq!(lobby_count(&lines), 3, "back at the lobby at the start and after every match: {lines:#?}");
    assert!(lines.last().unwrap().contains("script done, 1 matches"), "{lines:#?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn launcher_survives_a_crash_and_plays_three_matches() {
    let Some(game_dir) =
        std::env::var_os("FA_PATH").map(PathBuf::from).filter(|d| d.join("gamedata/units.scd").is_file())
    else {
        return skip::skip_no_fa();
    };
    let dir = scratch("loop");
    let mut script = String::new();
    // match, match, forced crash, match: three finished cycles in a row around one crash.
    for n in 1..=4 {
        let (h, j) = write_pair(&dir, n);
        if n == 3 {
            script.push_str(&format!("[[step]]\nspec = \"{h}\"\ncrash = true\n"));
        } else {
            script.push_str(&format!("[[step]]\nspec = \"{h}\"\npeer = \"{j}\"\n"));
        }
    }
    let lines = run_script(&dir, &script, &game_dir);
    let c = cycles(&lines);
    assert_eq!(c.len(), 4, "{lines:#?}");
    let mut hashes = Vec::new();
    for (i, l) in c.iter().enumerate() {
        if i == 2 {
            assert!(l.contains("status=killed") && l.contains("crashed=true"), "{l}");
        } else {
            assert!(l.contains("status=finished") && l.contains("crashed=false"), "{l}");
            let hash = l.split("hash=").nth(1).unwrap().split(' ').next().unwrap().to_string();
            assert_eq!(hash.len(), 16, "{l}");
            hashes.push(hash);
        }
    }
    assert_eq!(hashes.len(), 3);
    // Same map, seed and tick limit: every match ends on the same state.
    assert!(hashes.iter().all(|h| h == &hashes[0]), "{hashes:?}");
    assert_eq!(lobby_count(&lines), 5, "{lines:#?}");
    std::fs::remove_dir_all(&dir).ok();
}
