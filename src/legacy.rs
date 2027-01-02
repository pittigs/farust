//! Phase 96: legacy replay playback through archived builds.
//!
//! A replay records the sim [`RULES_VERSION`] it was played under (header v5+, older files are
//! rules 1) and, since header v7, the build that recorded it. Re-simulating it under other
//! rules silently diverges (a rules-14 replay re-simulated under rules 18 desyncs at its first
//! checkpoint), so this build refuses it ([`refusal`]) and plays it with the **archived build**
//! of its rules version instead:
//!
//! 1. [`LEGACY_BUILDS`] maps every earlier rules version to the last commit of the main line
//!    (`roadmap-28-57`, first-parent history) that simulated it.
//! 2. Archived binaries live in a cache keyed by rules version:
//!    `<data>/legacy/rules-<N>/farust[.exe]` (+ `build.txt`; `FARUST_LEGACY_DIR` moves it).
//! 3. A missing binary is obtained, in order, from
//!    - a GitHub release asset `farust-rules<N>-<os>-<arch>[.exe]` (the release workflow
//!      uploads one per platform; the newest release carrying the name wins), or
//!    - **dev fallback**: a local build of the table's commit — `git worktree add --detach`
//!      of the commit into a temp folder of the farust git checkout (`--repo DIR`, else the
//!      checkout around the running binary or the working directory), `cargo build --release
//!      --locked -j N` (default 4 jobs: an old commit's full build is memory-hungry) into the
//!      cache, then the worktree and its target folder are removed.
//! 4. The binary must report the expected rules version (`farust version`), then runs
//!    `replay verify|play <FILE> <GAME_DIR>` with its own data dir under the cache. `verify`
//!    is accepted only when the old build re-simulates every checkpoint and reaches the
//!    replay's recorded final hash.
//!
//! The vault (Replays screen) offers this for every replay whose rules differ: VERIFY HASH and
//! WATCH REPLAY become "(LEGACY BUILD)" actions running on a worker thread.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::replay::Replay;
use crate::skirmish::RULES_VERSION;

/// The last main-line build that simulated one rules version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyBuild {
    pub rules: u32,
    /// Full git commit id.
    pub commit: &'static str,
    /// What that build was (for humans).
    pub note: &'static str,
}

const fn lb(rules: u32, commit: &'static str, note: &'static str) -> LegacyBuild {
    LegacyBuild { rules, commit, note }
}

/// Rules version → last commit simulating it (found by walking the first-parent history of
/// `roadmap-28-57` for changes of `RULES_VERSION`; rules 1 = header v1–v4 replays).
pub const LEGACY_BUILDS: &[LegacyBuild] = &[
    lb(1, "d1d35239f5f9a4ae549bc30025e1c59e3b8dac28", "Phase 28 (before ballistics)"),
    lb(2, "3ef3f53bd91ceebc12c284bde36ec610e79f902f", "Phase 29 ballistics"),
    lb(3, "17d1488ee35d1fddecbefe04791fe251cdd003d7", "Phase 30 air fuel & staging"),
    lb(4, "7115402a32f44b9c3587110ae9b6dc35319ed715", "Phase 31 engineering stations"),
    lb(5, "35d06236cc006f2eac3b37a2e56972799f7d82f8", "Phase 32 mobile factories"),
    lb(6, "9adb29b3ba9b18dfa522416bde72e0061a8852ec", "Phase 33 Novax, EMP, death weapons"),
    lb(7, "8b97b213addd0912252296d2f0248f1bdc799c08", "Phase 34 prop reclaim"),
    lb(8, "92dac0bc856f7ab6278faea24032c3bf7bc0dd66", "Phase 35 fire states"),
    lb(9, "27f1608817fa07f782ad628a62fb31f18282518a", "Phase 36 ferries"),
    lb(10, "cb92374b7c993b7dee528009492567ffbf04fc43", "Phase 53 ping commands"),
    lb(11, "9dce3d868373beafd02948220a72963260af32a0", "Phase 60 structure boxes"),
    lb(12, "c1ac3cfa2528d65ddb77551dcf4ed4c9660e9591", "Phase 59 flight model"),
    lb(13, "4ec024dcc9aca1690a2fb6b29a2fa365cac3e459", "Phase 70 co-op campaign"),
    lb(14, "26241882fe14534d919d72ac3368500d3bdff8c3", "Phase 71 campaign base managers"),
    lb(15, "0a9193937ac80bc78164d535c34bee794dfffc66", "manual-fire weapon fix"),
    lb(16, "f4c7802653ad3b0055a2b5bba50fa96a391e5c8e", "Phase 89 data-driven abilities"),
    lb(17, "561ce7331f5a13124e44447df8df85b980a4bb76", "Phase 97 balance parity"),
    lb(18, "dad35c43077533e0e9ef53e7fef053fdb9089e03", "Phase 98 pathfinding & formations II"),
    lb(19, "3735687785acb0939b4f0be1f00850d955cd5341", "Phase 103 game modes"),
    lb(20, "f5cc24788090e2af0187b7ca2afbf8bd5edb5fa4", "Phase 101 campaign polish"),
    lb(21, "dda023104a7c09d996c42569dce10718ba5b8ddf", "Phase 101b campaign retune"),
    lb(22, "1b57294fead9c551dba8dd9ae023628860c9ad8b", "Phase 104 challenges (replay header v9)"),
    lb(23, "763ada81e61eebee868edd1d9325aa0e4398e0cb", "Phase 124 Verdant Bloom"),
    lb(24, "3d6f8b1be59839213d3c8b07e213daffc3bf04a2", "Phase 125 Rustborn Salvage Fleets"),
    lb(25, "b42069522e4498d7cf6420353319e3b654e50c5f", "Phase 126 The Lattice + smooth movement"),
    lb(26, "3b6b925ee54648db2f1fe0bb6aca0b4e8ee1852e", "FA structure adjacency parity (rules 26)"),
    lb(27, "2c43cc6ed1a3d4a92c02430d43ef3a9e77c2866c", "Phase 127 cross-faction balance + Phases 148, 153, 157"),
    lb(28, "118193517a4f28a8db46fd6bed0820d021e818f9", "Phase 151 motion & animation feel (rules 28)"),
    lb(
        29,
        "3b1e570e278e7f521dae37aadbd59d7c7280f360",
        "Phase 155 AI opponent play (rules 29, main tip before Phase 131)",
    ),
    lb(30, "e8ad1594fae568fa1bb5dec0b5c33908a2800e34", "rules 30: roadmap-28-57 tip merged into Phase 152"),
    lb(31, "7201103c1f622281ce8f3bb5c25a819d45362cd2", "Phase 152 gameplay parity leftovers (rules 31)"),
    lb(32, "d655799f39ac027125de44999924e1d7f2e13d8e", "Phase 152 movement leftovers (rules 32)"),
    lb(33, "cf8818071afc73d5ef37e6cb916521abe63018bc", "Phase 182 deterministic Lua maths (rules 33)"),
    lb(34, "f76e534387fc15ba530e93d6c2d5965960304f2e", "Phase 152 formation catch-up + Phases 184-189 (rules 34)"),
    lb(35, "d379c9ea298e8411d7d83ccaff346bb30d3dd50d", "Phase 198 enhancement audit + Phases 191/192/194 (rules 35)"),
    lb(36, "20c29a5a036584318faf0d5cbd4eb61dd410cab6", "Phase 193 artillery parity (rules 36)"),
    lb(37, "762064c8e2ab78f2042c5093b3671a443a31dc34", "Phase 195 team resource sharing (rules 37)"),
    lb(38, "4ea112453d1e5501be9593da35aec605977d5db0", "Phases 196/197/199/200 (rules 38)"),
    lb(39, "cd2c97f6f317eb13fc3e63aaf57aff1d4d9271ac", "Phase 190 construction sites + Phases 201-228 (rules 39)"),
    lb(
        40,
        "8dc0e3bdb8294d1154357a0ffe888842e4dc71e4",
        "Phase 203 builders build only what their blueprint allows + Phases 213-221 (rules 40)",
    ),
    lb(41, "454a380d241c785777198479e6eeea14dc4ad6b8", "Phase 204 AI power (rules 41)"),
    lb(42, "c1d280ab1bceab70742934c4884082b604af9219", "Phase 205 AI air war (rules 42)"),
    lb(43, "50b8728a0bbed687587b7cb2ab69e38d797fb282", "Phase 260 team sharing by need (rules 43)"),
    lb(44, "1c495b1002ab9af116a75a2f40bcc80e8f1968d9", "Phase 259 bombs fall like bombs (rules 44)"),
    lb(45, "f960c8636c46d23f6352031dcdec59172a9875eb", "Phase 206 scouting and Fortress turtle (rules 45)"),
    lb(46, "3f09cdb1f9b252b1374aceff65f030787d48c3a3", "Phase 250 need model (rules 46)"),
    lb(47, "0e84bb8e305c84694015a1744c5ab29c0364486c", "Phase 255 economy under stall (rules 47)"),
    lb(48, "ef9442e4c3a2f7b6d518a8cbd3562dde89e6c9bb", "Phase 251 air and land (rules 48)"),
    lb(49, "923e49191cd89945d50d6fa12227a769dc92bf47", "Phase 258 defence for every level (rules 49)"),
    lb(50, "b74d88b2da138656d23cf8753d7e339f1e68db64", "main before the sim-leftovers batch (rules 50)"),
    lb(
        51,
        "da236617677e7da777798cfe20f52f2ad5ee1e89",
        "main with the sim-leftovers batch, before smooth movement (rules 51)",
    ),
    lb(
        52,
        "e1b8a79e67f8d774439a66bf3b607f8db7771c39",
        "main with smooth movement, before area-weapon veterancy (rules 52)",
    ),
    lb(
        53,
        "d57d96d9f7db9af61e3114248a2f3e1f7d188d90",
        "main with area-weapon veterancy, before intel-gated targeting (rules 53)",
    ),
    lb(
        54,
        "fd49d1d93488becf7dcafde08cc26d625f407c84",
        "main with intel-gated targeting, before the AI intel hunt (rules 54)",
    ),
    lb(
        55,
        "9e93ebcf558817bd558eee07f71e882ff811fe5a",
        "main with the AI intel hunt, before omni, naval and unit-cap hunting (rules 55)",
    ),
    lb(
        56,
        "f80a958aa2970bb8fa678da799f7035b7a67dcb8",
        "main with omni, naval and unit-cap hunting, before the wide neighbour searches (rules 56)",
    ),
    lb(
        57,
        "730f837ffb9900ffd6c4ff58434c126fa3d9bb9c",
        "main with square group blocks, before FA's two formation presets (rules 57)",
    ),
    lb(
        58,
        "0c5241a22dbc9a6b7445928631a4d0c3d02f6ab6",
        "FA's two formation presets, before units settle at a taken goal (rules 58)",
    ),
    lb(
        59,
        "98505de3fbb00e39e5c792b4dd06eb4cd841fee4",
        "units settle at a taken goal, before the hard AI times its projects by the war (rules 59)",
    ),
    lb(
        60,
        "5b51f173014f0213064b95871e18f71ad1817ab0",
        "the hard AI times its projects by the war, before a larger income allows experimentals (rules 60)",
    ),
    lb(
        61,
        "a248da78b7a5d4d13a1b73e0e098c3abb6785012",
        "a larger income allows the hard AI experimentals, before units find the way out between buildings (rules 61)",
    ),
    lb(
        62,
        "391d9dfcfb5925ef1a19413a887a4d7a6f69925e",
        "units find the way out between buildings, before the six sim fixes of issues 120-125 (rules 62)",
    ),
];

/// How a replay of `rules` is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dispatch {
    /// This build simulates it.
    Current,
    /// An archived build simulates it.
    Legacy(LegacyBuild),
    /// Recorded by a newer farust: update.
    Newer(u32),
    /// No known build (0 or a gap in the table).
    Unknown(u32),
}

pub fn dispatch(rules: u32) -> Dispatch {
    if rules == RULES_VERSION {
        Dispatch::Current
    } else if rules > RULES_VERSION {
        Dispatch::Newer(rules)
    } else {
        match LEGACY_BUILDS.iter().find(|b| b.rules == rules) {
            Some(b) => Dispatch::Legacy(*b),
            None => Dispatch::Unknown(rules),
        }
    }
}

/// Why this build will not re-simulate the replay at `path`, and what to do instead (`None`
/// when it can).
pub fn refusal(path: &Path, rules: u32) -> Option<String> {
    let p = path.display();
    match dispatch(rules) {
        Dispatch::Current => None,
        Dispatch::Legacy(b) => Some(format!(
            "{p} was recorded under sim rules v{rules}; this build simulates rules v{RULES_VERSION} and would \
             mis-play it. Play it with the archived rules-v{rules} build ({}): `farust legacy verify {p}` or \
             `farust legacy play {p}` (Replays screen: VERIFY / WATCH (LEGACY BUILD))",
            b.note
        )),
        Dispatch::Newer(r) => Some(format!(
            "{p} was recorded by a newer farust (sim rules v{r}; this build simulates v{RULES_VERSION}): update \
             farust to play it"
        )),
        Dispatch::Unknown(r) => Some(format!(
            "{p} was recorded under sim rules v{r}, for which no archived build is known (this build simulates \
             v{RULES_VERSION})"
        )),
    }
}

/// `<data>/legacy` (`FARUST_LEGACY_DIR` overrides it).
pub fn cache_root() -> PathBuf {
    match std::env::var_os("FARUST_LEGACY_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => crate::savegame::data_dir("legacy"),
    }
}

pub fn exe_name() -> &'static str {
    if cfg!(windows) { "farust.exe" } else { "farust" }
}

pub fn rules_dir(root: &Path, rules: u32) -> PathBuf {
    root.join(format!("rules-{rules}"))
}

pub fn binary_path(root: &Path, rules: u32) -> PathBuf {
    rules_dir(root, rules).join(exe_name())
}

/// Release asset carrying the rules-`rules` binary for this platform.
pub fn asset_name(rules: u32) -> String {
    let ext = if cfg!(windows) { ".exe" } else { "" };
    format!("farust-rules{rules}-{}-{}{ext}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Rules version a `farust version` line reports (`... (rules v14, protocol ...`).
pub fn parse_rules_from_version(line: &str) -> Option<u32> {
    let i = line.find("rules v")? + "rules v".len();
    let digits: String = line[i..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Final hash from a `replay verified: ... | hash=XXXXXXXXXXXXXXXX (..ms)` line.
pub fn parse_verified_hash(out: &str) -> Option<(u64, u64)> {
    let line = out.lines().find(|l| l.starts_with("replay verified:"))?;
    let hex = line.split("hash=").nth(1)?.get(..16)?;
    let ticks = line.split("ticks=").nth(1)?.split_whitespace().next()?.parse().ok()?;
    Some((u64::from_str_radix(hex, 16).ok()?, ticks))
}

/// Runs `bin version` and checks it simulates `rules`.
pub fn check_binary(bin: &Path, rules: u32) -> Result<(), String> {
    let out = Command::new(bin).arg("version").output().map_err(|e| format!("run {}: {e}", bin.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    match parse_rules_from_version(&text) {
        Some(r) if r == rules => Ok(()),
        Some(r) => Err(format!("{} simulates rules v{r}, expected v{rules}", bin.display())),
        None => Err(format!("{} printed no rules version: {}", bin.display(), text.trim())),
    }
}

/// Where to obtain a missing archived build.
#[derive(Debug, Clone, Default)]
pub struct EnsureOptions {
    /// Releases list API (`None` = GitHub; `Some("")` = do not ask).
    pub releases_url: Option<String>,
    /// Build the commit locally when no release asset exists.
    pub allow_source_build: bool,
    /// farust git checkout for source builds (`None` = search).
    pub repo: Option<PathBuf>,
    /// Commit to build instead of the table's.
    pub commit: Option<String>,
    /// Cargo jobs of a source build.
    pub jobs: usize,
    /// Keep the build's target folder (faster rebuilds, several GB).
    pub keep_target: bool,
}

/// The archived binary for `rules` in `root`, obtained when missing. `log` receives progress.
pub fn ensure(root: &Path, rules: u32, opts: &EnsureOptions, log: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    let build = match dispatch(rules) {
        Dispatch::Legacy(b) => b,
        Dispatch::Current => return std::env::current_exe().map_err(|e| e.to_string()),
        Dispatch::Newer(_) | Dispatch::Unknown(_) => {
            return Err(refusal(Path::new("this replay"), rules).unwrap_or_default());
        }
    };
    let bin = binary_path(root, rules);
    if bin.is_file() {
        check_binary(&bin, rules)?;
        return Ok(bin);
    }
    let mut errors = Vec::new();
    let url = opts.releases_url.clone().unwrap_or_else(|| crate::update_check::RELEASES_LIST_API.to_string());
    if !url.is_empty() {
        log(&format!("looking for release asset {} ...", asset_name(rules)));
        match fetch_release_asset(&url, rules, &bin) {
            Ok(()) => match check_binary(&bin, rules) {
                Ok(()) => {
                    write_build_txt(root, rules, &format!("release asset {}", asset_name(rules)));
                    return Ok(bin);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&bin);
                    errors.push(e);
                }
            },
            Err(e) => errors.push(e),
        }
    }
    if opts.allow_source_build {
        let commit = opts.commit.clone().unwrap_or_else(|| build.commit.to_string());
        let repo = match &opts.repo {
            Some(r) => r.clone(),
            None => find_repo().ok_or("no farust git checkout found for a source build (pass --repo DIR)")?,
        };
        log(&format!(
            "building rules v{rules} from commit {} in {} (cargo -j{}) ...",
            &commit[..commit.len().min(12)],
            repo.display(),
            opts.jobs.max(1)
        ));
        match build_from_source(&repo, &commit, root, rules, opts.jobs.max(1), opts.keep_target, log) {
            Ok(b) => {
                check_binary(&b, rules)?;
                return Ok(b);
            }
            Err(e) => errors.push(e),
        }
    } else {
        errors.push("source builds not allowed (--build-from-source)".into());
    }
    Err(format!("no archived build for rules v{rules}: {}", errors.join("; ")))
}

fn write_build_txt(root: &Path, rules: u32, source: &str) {
    let _ = std::fs::write(
        rules_dir(root, rules).join("build.txt"),
        format!("rules={rules}\nsource={source}\nfetched_by={}\n", crate::crash::version_line()),
    );
}

/// Downloads the newest release asset named [`asset_name`] to `dest`.
pub fn fetch_release_asset(list_url: &str, rules: u32, dest: &Path) -> Result<(), String> {
    let r = crate::http_fetch::get(
        list_url,
        "application/vnd.github+json",
        crate::update_check::TIMEOUT,
        crate::http_fetch::MAX_TEXT_BYTES,
    )?;
    if r.status != 200 {
        return Err(format!("releases API answered HTTP {}", r.status));
    }
    let name = asset_name(rules);
    let releases = crate::update_check::parse_list(&r.text())?;
    let url = releases
        .iter()
        .find_map(|rel| rel.assets.iter().find(|(n, _)| *n == name).map(|(_, u)| u.clone()))
        .ok_or_else(|| format!("no release carries {name}"))?;
    crate::http_fetch::download(&url, dest, Duration::from_secs(600))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A farust git checkout: the one around the running binary (`target/release/farust`), else
/// the working directory's.
pub fn find_repo() -> Option<PathBuf> {
    let is_repo = |d: &Path| {
        d.join(".git").exists()
            && std::fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|t| t.contains("name = \"farust\""))
    };
    let mut starts = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        starts.push(exe);
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    for s in starts {
        let mut d = Some(s.as_path());
        while let Some(dir) = d {
            if is_repo(dir) {
                return Some(dir.to_path_buf());
            }
            d = dir.parent();
        }
    }
    None
}

fn run_logged(cmd: &mut Command, what: &str) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{what}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(12).collect();
        Err(format!("{what} failed ({}): {}", out.status, tail.into_iter().rev().collect::<Vec<_>>().join("\n")))
    }
}

/// Dev fallback: builds `commit` of the checkout at `repo` into the cache.
pub fn build_from_source(
    repo: &Path,
    commit: &str,
    root: &Path,
    rules: u32,
    jobs: usize,
    keep_target: bool,
    log: &mut dyn FnMut(&str),
) -> Result<PathBuf, String> {
    let dir = rules_dir(root, rules);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    let src = dir.join("src-worktree");
    let target = dir.join("target");
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C").arg(repo).args(args);
        c
    };
    // The commit must be in the checkout (a shallow clone needs `git fetch --unshallow`).
    if run_logged(&mut git(&["cat-file", "-e", &format!("{commit}^{{commit}}")]), "git cat-file").is_err() {
        log("commit not in the checkout; fetching it from origin ...");
        run_logged(&mut git(&["fetch", "origin", commit]), "git fetch")
            .map_err(|e| format!("{e} (commit {commit} is not in {}; try `git fetch --unshallow`)", repo.display()))?;
    }
    let _ = git(&["worktree", "remove", "--force"]).arg(&src).output();
    let _ = std::fs::remove_dir_all(&src);
    run_logged(git(&["worktree", "add", "--detach"]).arg(&src).arg(commit), "git worktree add")?;
    let built = run_logged(
        Command::new("cargo")
            .current_dir(&src)
            .env("CARGO_TARGET_DIR", &target)
            .env("FARUST_BUILD_ID", format!("legacy-{}", &commit[..commit.len().min(12)]))
            .args(["build", "--release", "--locked", "-j", &jobs.to_string()]),
        "cargo build",
    );
    let copied = built.and_then(|()| {
        let out = target.join("release").join(exe_name());
        let bin = dir.join(exe_name());
        std::fs::copy(&out, &bin).map_err(|e| format!("copy {}: {e}", out.display()))?;
        Ok(bin)
    });
    let _ = git(&["worktree", "remove", "--force"]).arg(&src).output();
    let _ = std::fs::remove_dir_all(&src);
    let _ = git(&["worktree", "prune"]).output();
    if !keep_target {
        let _ = std::fs::remove_dir_all(&target);
    }
    let bin = copied?;
    write_build_txt(root, rules, &format!("source build of {commit}"));
    log(&format!("archived rules v{rules} build: {}", bin.display()));
    Ok(bin)
}

/// Result of an archived build's `replay verify`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyVerify {
    pub rules: u32,
    pub ticks: u64,
    pub final_hash: u64,
    pub recorded_hash: u64,
    pub output: String,
}

/// SEB-81: the repo's own content mod (uid + tree path). A replay that lists it needs the
/// ERA's content: today's content carries faction fields the old build rejects.
pub const CONTENT_UID: &str = "farust-content";
const CONTENT_TREE_PATH: &str = "content/farust-content";

/// SEB-81: the era content dir for `rules` (checked out from the table commit on demand
/// into the cache). `None` when the repo is unavailable or the commit predates content/ —
/// the old binary then falls back to ambient mods and errors clearly if it truly needs them.
pub fn ensure_era_content(root: &Path, rules: u32, repo: Option<&Path>) -> Option<PathBuf> {
    let base = rules_dir(root, rules);
    let dir = base.join("content").join(CONTENT_UID);
    if dir.join("mod_info.lua").is_file() {
        return Some(dir);
    }
    let repo = repo?;
    let commit = LEGACY_BUILDS.iter().find(|b| b.rules == rules)?.commit;
    // The archive carries the `content/farust-content/...` paths, so it extracts into the
    // rules dir itself.
    std::fs::create_dir_all(&base).ok()?;
    let out = base;
    // git archive <commit> content/farust-content | tar -x -C <out>
    let mut git = Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("archive")
        .arg(commit)
        .arg(CONTENT_TREE_PATH)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = git.stdout.take()?;
    match Command::new("tar").arg("-x").arg("-C").arg(&out).stdin(stdout).output() {
        Ok(o) if o.status.success() => {}
        _ => {
            let _ = git.kill();
            let _ = git.wait();
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
    }
    let _ = git.wait();
    if !dir.join("mod_info.lua").is_file() {
        let _ = std::fs::remove_dir_all(&dir);
        return None;
    }
    Some(dir)
}

/// SEB-81: the `FARUST_MODS` value for an old build playing a replay with `header_mods`:
/// the era content dir for the content uid, other uids as-is (the old binary resolves them
/// against the shared mods dir). `None` when the replay needs no content (ambient mods,
/// today's behaviour) or no era content is cached — the old binary then errors clearly.
fn legacy_mods_env(header_mods: &[crate::mods::ModIdentity], era_content: Option<&Path>) -> Option<String> {
    if !header_mods.iter().any(|m| m.uid == CONTENT_UID) {
        return None;
    }
    let era = era_content?;
    let mut specs = vec![era.display().to_string()];
    specs.extend(header_mods.iter().filter(|m| m.uid != CONTENT_UID).map(|m| m.uid.clone()));
    Some(specs.join(","))
}

fn legacy_command(
    bin: &Path,
    root: &Path,
    rules: u32,
    header_mods: &[crate::mods::ModIdentity],
    repo: Option<&Path>,
) -> Command {
    let mut c = Command::new(bin);
    // The old build keeps its own data dir (desync dumps, crash reports) under the cache.
    c.env("FARUST_DATA_DIR", rules_dir(root, rules).join("data"));
    // SEB-81: pin the era's content mod (today's would break the old build).
    if header_mods.iter().any(|m| m.uid == CONTENT_UID) {
        match ensure_era_content(root, rules, repo) {
            Some(dir) => {
                if let Some(v) = legacy_mods_env(header_mods, Some(&dir)) {
                    c.env("FARUST_MODS", v);
                }
            }
            None => eprintln!("legacy: no era content for rules v{rules} (no repo); the old build uses ambient mods"),
        }
    }
    c
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Verifies `replay_path` with the archived build `bin`: every checkpoint and the recorded
/// final hash. `repo` (a farust checkout) lets a content replay check out its era's content
/// mod; `None` leaves the old build on ambient mods.
pub fn verify_with(
    bin: &Path,
    root: &Path,
    replay_path: &Path,
    game_dir: &Path,
    repo: Option<&Path>,
) -> Result<LegacyVerify, String> {
    let rep = Replay::load(replay_path)?;
    let out = legacy_command(bin, root, rep.header.rules, &rep.header.mods, repo)
        .args(["replay", "verify"])
        .arg(absolute(replay_path))
        .arg(absolute(game_dir))
        .output()
        .map_err(|e| format!("run {}: {e}", bin.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err.lines().find(|l| l.starts_with("error:")).unwrap_or(err.lines().next().unwrap_or(""));
        return Err(format!("rules v{} build: {first}", rep.header.rules));
    }
    let (final_hash, ticks) =
        parse_verified_hash(&stdout).ok_or_else(|| format!("unexpected output: {}", stdout.trim()))?;
    if final_hash != rep.final_hash {
        return Err(format!(
            "rules v{} build reached hash {final_hash:016x}, replay recorded {:016x}",
            rep.header.rules, rep.final_hash
        ));
    }
    Ok(LegacyVerify { rules: rep.header.rules, ticks, final_hash, recorded_hash: rep.final_hash, output: stdout })
}

/// Opens the replay in the archived build's viewer window (returns once it started).
/// `repo` pins the era content mod like [`verify_with`] does.
pub fn play_with(
    bin: &Path,
    root: &Path,
    replay_path: &Path,
    game_dir: &Path,
    extra: &[String],
    repo: Option<&Path>,
) -> Result<std::process::Child, String> {
    let rep = Replay::load(replay_path)?;
    legacy_command(bin, root, rep.header.rules, &rep.header.mods, repo)
        .args(["replay", "play"])
        .arg(absolute(replay_path))
        .arg(absolute(game_dir))
        .args(extra)
        .spawn()
        .map_err(|e| format!("run {}: {e}", bin.display()))
}

/// The menu's legacy action (worker thread): obtain the build, then verify or open the viewer.
pub fn menu_run(replay_path: &Path, game_dir: &Path, watch: bool) -> Result<String, String> {
    let rep = Replay::load(replay_path)?;
    let rules = rep.header.rules;
    let root = cache_root();
    let opts = EnsureOptions { allow_source_build: find_repo().is_some(), jobs: 4, ..Default::default() };
    let bin = ensure(&root, rules, &opts, &mut |_| {})?;
    let repo = find_repo();
    if watch {
        play_with(&bin, &root, replay_path, game_dir, &[], repo.as_deref())?;
        Ok(format!("Opened in the archived rules v{rules} build"))
    } else {
        let v = verify_with(&bin, &root, replay_path, game_dir, repo.as_deref())?;
        Ok(format!("VERIFIED OK with the rules v{rules} build: {} ticks, hash {:016x}", v.ticks, v.final_hash))
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// `farust legacy ...`
pub fn cmd_legacy(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust legacy <list | which FILE | fetch RULES | verify FILE [GAME_DIR] | play FILE [GAME_DIR] \
                         | clean [RULES]> [--build-from-source] [--repo DIR] [--commit SHA] [--jobs N] [--keep-target] \
                         [--releases-url URL|none] [--cache DIR]";
    let sub = args.get(2).map(String::as_str).ok_or(USAGE)?;
    let root = flag(args, "--cache").map(PathBuf::from).unwrap_or_else(cache_root);
    let opts = EnsureOptions {
        releases_url: flag(args, "--releases-url").map(|u| if u == "none" { String::new() } else { u }),
        allow_source_build: args.iter().any(|a| a == "--build-from-source"),
        repo: flag(args, "--repo").map(PathBuf::from),
        commit: flag(args, "--commit"),
        jobs: flag(args, "--jobs").and_then(|j| j.parse().ok()).unwrap_or(4),
        keep_target: args.iter().any(|a| a == "--keep-target"),
    };
    let mut log = |m: &str| eprintln!("legacy: {m}");
    // Positional arguments after the subcommand; `--flag value` pairs are skipped, and the
    // viewer's own flags are passed through to `replay play`.
    let valued = ["--repo", "--commit", "--jobs", "--releases-url", "--cache"];
    let viewer_valued = ["--speed", "--size", "--snapshot", "--snapshot-ticks", "--caster", "--vault"];
    let (mut pos, mut extra) = (Vec::new(), Vec::new());
    let mut i = 3;
    while i < args.len() {
        let a = args[i].as_str();
        if valued.contains(&a) {
            i += 2;
            continue;
        }
        if viewer_valued.contains(&a) {
            extra.extend(args[i..(i + 2).min(args.len())].iter().cloned());
            i += 2;
            continue;
        }
        if a == "--mute" {
            extra.push(a.to_string());
        } else if !a.starts_with("--") {
            pos.push(a.to_string());
        }
        i += 1;
    }
    let game_dir = || pos.get(1).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    match sub {
        "list" => {
            println!("cache: {}  (this build: rules v{RULES_VERSION})", root.display());
            for b in LEGACY_BUILDS {
                let bin = binary_path(&root, b.rules);
                let state = if bin.is_file() { "cached" } else { "-" };
                println!("rules v{:<3} {:<7} {}  {}", b.rules, state, &b.commit[..12], b.note);
            }
            Ok(())
        }
        "which" => {
            let p = PathBuf::from(pos.first().ok_or(USAGE)?);
            let rep = Replay::load(&p)?;
            let r = rep.header.rules;
            let build = if rep.header.build.is_empty() { "unknown (header < v7)" } else { &rep.header.build };
            println!("{}: rules v{r}, recorded by {build}", p.display());
            match dispatch(r) {
                Dispatch::Current => println!("plays in this build"),
                Dispatch::Legacy(b) => println!(
                    "needs the archived rules v{r} build (commit {}, {}): {}",
                    &b.commit[..12],
                    b.note,
                    if binary_path(&root, r).is_file() { "cached" } else { "not cached" }
                ),
                _ => println!("{}", refusal(&p, r).unwrap_or_default()),
            }
            Ok(())
        }
        "fetch" => {
            let rules: u32 = pos.first().and_then(|r| r.parse().ok()).ok_or(USAGE)?;
            let bin = ensure(&root, rules, &opts, &mut log)?;
            println!("rules v{rules}: {}", bin.display());
            Ok(())
        }
        "verify" | "play" => {
            let p = PathBuf::from(pos.first().ok_or(USAGE)?);
            let rep = Replay::load(&p)?;
            let rules = rep.header.rules;
            let bin = ensure(&root, rules, &opts, &mut log)?;
            if sub == "play" {
                let mut child = play_with(&bin, &root, &p, &game_dir(), &extra, opts.repo.as_deref())?;
                let st = child.wait().map_err(|e| e.to_string())?;
                return if st.success() { Ok(()) } else { Err(format!("rules v{rules} viewer exited with {st}")) };
            }
            let v = verify_with(&bin, &root, &p, &game_dir(), opts.repo.as_deref())?;
            println!(
                "legacy replay verified: {} | rules v{} via {} | ticks={} | hash={:016x} (recorded {:016x})",
                p.display(),
                v.rules,
                bin.display(),
                v.ticks,
                v.final_hash,
                v.recorded_hash
            );
            Ok(())
        }
        "clean" => {
            let targets: Vec<u32> = match pos.first().and_then(|r| r.parse().ok()) {
                Some(r) => vec![r],
                None => LEGACY_BUILDS.iter().map(|b| b.rules).collect(),
            };
            for r in targets {
                let d = rules_dir(&root, r);
                if d.exists() {
                    std::fs::remove_dir_all(&d).map_err(|e| format!("remove {}: {e}", d.display()))?;
                    println!("removed {}", d.display());
                }
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 96: version detection / dispatch.
    #[test]
    fn dispatch_by_rules_version() {
        assert_eq!(dispatch(RULES_VERSION), Dispatch::Current);
        assert_eq!(dispatch(RULES_VERSION + 1), Dispatch::Newer(RULES_VERSION + 1));
        assert_eq!(dispatch(0), Dispatch::Unknown(0));
        let Dispatch::Legacy(b) = dispatch(14) else { panic!() };
        assert_eq!(b.commit, "26241882fe14534d919d72ac3368500d3bdff8c3");
        // Every earlier rules version has exactly one archived build, in order, full commit ids.
        let rules: Vec<u32> = LEGACY_BUILDS.iter().map(|b| b.rules).collect();
        assert_eq!(rules, (1..RULES_VERSION).collect::<Vec<_>>(), "a RULES_VERSION bump adds the previous build");
        for b in LEGACY_BUILDS {
            assert_eq!(b.commit.len(), 40);
            assert!(b.commit.bytes().all(|c| c.is_ascii_hexdigit()));
            assert!(matches!(dispatch(b.rules), Dispatch::Legacy(x) if x == *b));
        }
    }

    #[test]
    fn refusal_points_to_legacy_playback() {
        let p = Path::new("old.farust-replay");
        assert!(refusal(p, RULES_VERSION).is_none());
        let m = refusal(p, 14).unwrap();
        assert!(m.contains("rules v14") && m.contains(&format!("rules v{RULES_VERSION}")), "{m}");
        assert!(m.contains("farust legacy verify old.farust-replay"), "{m}");
        assert!(refusal(p, RULES_VERSION + 3).unwrap().contains("newer farust"));
    }

    #[test]
    fn parses_tool_output() {
        assert_eq!(
            parse_rules_from_version("farust 0.1.0 (rules v14, protocol v21, linux/x86_64, build local)"),
            Some(14)
        );
        assert_eq!(parse_rules_from_version("farust 0.1.0"), None);
        let out = "replay verified: SCMP_001 | ticks=6000 cmds=251 checkpoints=20 | hash=81ea6c4d2be8d580 (431ms)\n";
        assert_eq!(parse_verified_hash(out), Some((0x81ea6c4d2be8d580, 6000)));
        assert_eq!(parse_verified_hash("error: x"), None);
        let n = asset_name(14);
        assert!(n.starts_with("farust-rules14-") && n.contains(std::env::consts::ARCH), "{n}");
    }

    /// The committed rules-14 fixture is detected as legacy and refused by this build.
    #[test]
    fn rules14_fixture_dispatches_to_the_archived_build() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
        let rep = Replay::load(&p).unwrap();
        assert_eq!(rep.header.rules, 14);
        assert_eq!(rep.final_hash, FIXTURE_FINAL_HASH);
        assert_eq!(rep.final_tick, 6000);
        assert!(rep.header.build.is_empty(), "v6 header: no build id");
        assert!(matches!(dispatch(rep.header.rules), Dispatch::Legacy(b) if b.rules == 14));
        assert!(rep.header.check_rules("x").is_err());
    }

    /// A release asset is found in a mocked releases list and downloaded.
    #[test]
    fn release_asset_download_from_mock() {
        use crate::http_fetch::mock;
        let name = asset_name(14);
        let srv_base = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let b2 = srv_base.clone();
        let n2 = name.clone();
        let srv = mock::serve(Box::new(move |path| match path {
            "/releases" => {
                let base = b2.lock().unwrap().clone();
                let json = format!(
                    r#"[{{"tag_name":"v0.3.0","assets":[{{"name":"other","browser_download_url":"{base}/x"}}]}},
                        {{"tag_name":"v0.2.0","assets":[{{"name":"{n2}","browser_download_url":"{base}/bin"}}]}}]"#
                );
                (200, vec![], json.into_bytes())
            }
            "/bin" => {
                (200, vec![], b"#!/bin/sh\necho 'farust 0.0.0 (rules v14, protocol v1, x/y, build t)'\n".to_vec())
            }
            _ => (404, vec![], vec![]),
        }));
        *srv_base.lock().unwrap() = srv.base.clone();
        let dir = std::env::temp_dir().join(format!("farust-legacy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = binary_path(&dir, 14);
        fetch_release_asset(&format!("{}/releases", srv.base), 14, &dest).unwrap();
        assert!(std::fs::read_to_string(&dest).unwrap().contains("rules v14"));
        #[cfg(unix)]
        {
            // The fake binary is a shell script reporting rules 14: ensure accepts it from cache.
            let opts = EnsureOptions { releases_url: Some(String::new()), ..Default::default() };
            assert_eq!(ensure(&dir, 14, &opts, &mut |_| {}).unwrap(), dest);
            assert!(check_binary(&dest, 15).is_err());
        }
        assert!(fetch_release_asset(&format!("{}/releases", srv.base), 13, &binary_path(&dir, 13)).is_err());
        let opts = EnsureOptions { releases_url: Some(String::new()), ..Default::default() };
        let e = ensure(&dir, 13, &opts, &mut |_| {}).unwrap_err();
        assert!(e.contains("no archived build for rules v13"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `farust` binary of this checkout, built or refreshed on demand (`cargo test` alone does
    /// not produce it); `None` under nextest. Honors
    /// `CARGO_BUILD_JOBS` like cargo does. Cargo itself says where the binary is: the place next
    /// to the test harness is not part of its interface (cargo 1.101 moved the harness).
    fn built_binary() -> Option<PathBuf> {
        // The CI test shards run a nextest archive: only the test harness, no build tree to make
        // a binary from. `cargo test`, which the release workflow runs, does the test.
        if std::env::var_os("NEXTEST").is_some() {
            eprintln!("legacy test: no build tree under nextest, skipped");
            return None;
        }
        // Always ask cargo (a no-op when fresh): an existing binary may be stale, built from
        // another checkout state with a different RULES_VERSION.
        eprintln!("legacy test: building {} ...", exe_name());
        let mut cmd = std::process::Command::new("cargo");
        cmd.args([
            "build",
            "--release",
            "--bin",
            "farust",
            "--message-format=json-render-diagnostics",
            "--manifest-path",
        ])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"));
        if let Ok(j) = std::env::var("CARGO_BUILD_JOBS") {
            cmd.arg("--jobs").arg(j);
        }
        let out = cmd.output().expect("cargo build runs in the test environment");
        assert!(
            out.status.success(),
            "cargo build --release --bin farust failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bin = built_executable(&String::from_utf8_lossy(&out.stdout)).expect("cargo names the binary it built");
        assert!(bin.is_file(), "{} was not built", bin.display());
        Some(bin)
    }

    /// The `"executable"` of the `farust` program in cargo's JSON messages (one per line).
    fn built_executable(messages: &str) -> Option<PathBuf> {
        messages.lines().filter(|l| l.contains("\"reason\":\"compiler-artifact\"")).find_map(|l| {
            let raw = l.split_once("\"executable\":\"")?.1.split_once('"')?.0;
            let path = PathBuf::from(raw.replace("\\\\", "\\"));
            (path.file_name()? == std::ffi::OsStr::new(&exe_name())).then_some(path)
        })
    }

    #[test]
    fn cargo_messages_name_the_built_binary() {
        let bin = exe_name();
        let msgs = format!(
            "{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"wgpu\"}},\"executable\":null}}\n\
             {{\"reason\":\"compiler-artifact\",\"executable\":\"/t/release/frontier-rift\",\"fresh\":true}}\n\
             {{\"reason\":\"compiler-artifact\",\"executable\":\"/t/release/{bin}\",\"fresh\":true}}\n\
             {{\"reason\":\"build-finished\",\"success\":true}}"
        );
        assert_eq!(built_executable(&msgs), Some(PathBuf::from(format!("/t/release/{bin}"))));
        assert_eq!(built_executable("{\"reason\":\"build-finished\",\"success\":true}"), None);
    }

    /// SEB-53: the release-asset path end to end with a real binary. A loopback server answers
    /// the releases list in the real GitHub shape (extra fields, several assets per release, a
    /// newer release without this platform's asset); the served bytes are the just-built `farust`
    /// binary, which is downloaded, installed, executed for its rules self-report, and then runs
    /// `update-check` against the same server. The only unreal part left is the server's
    /// operator: no tagged release exists yet, so GitHub itself cannot answer.
    #[test]
    fn release_asset_path_downloads_and_self_reports_a_real_binary() {
        use crate::http_fetch::mock;
        let Some(bin) = built_binary() else {
            return;
        };
        let asset_bytes = std::fs::read(&bin).unwrap();
        let name = asset_name(RULES_VERSION);
        // A second, other-platform asset proves the lookup matches the exact file name.
        let other = format!("farust-rules{RULES_VERSION}-plan9-riscv");
        let list = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let l2 = list.clone();
        let base = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let b2 = base.clone();
        let srv = mock::serve(Box::new(move |path| {
            if path == "/asset" {
                return (200, vec![("Content-Type".into(), "application/octet-stream".into())], asset_bytes.clone());
            }
            if path == "/latest" {
                let json = crate::update_check::FULL_SHAPE_LATEST_FOR_TESTS;
                return (200, vec![("Content-Type".into(), "application/json".into())], json.as_bytes().to_vec());
            }
            assert_eq!(path, "/releases");
            (200, vec![("Content-Type".into(), "application/json".into())], l2.lock().unwrap().clone().into_bytes())
        }));
        *base.lock().unwrap() = srv.base.clone();
        *list.lock().unwrap() = format!(
            r#"[{{"url":"{0}/r/2","html_url":"https://github.com/pittigs/farust/releases/tag/v0.2.0","id":2,
                "tag_name":"v0.2.0","target_commitish":"main","name":"Second","draft":false,"prerelease":false,
                "created_at":"2027-02-01T00:00:00Z","published_at":"2027-02-01T00:00:00Z",
                "author":{{"login":"pittigs","id":1,"type":"User"}},"assets":[
                {{"url":"{0}/a/1","id":1,"name":"{other}","label":null,
                  "uploader":{{"login":"pittigs","id":1}},"content_type":"application/octet-stream",
                  "state":"uploaded","size":123,"download_count":7,
                  "created_at":"2027-02-01T00:00:00Z","updated_at":"2027-02-01T00:00:00Z",
                  "browser_download_url":"{0}/asset"}}],
                "tarball_url":"{0}/t","zipball_url":"{0}/z","body":"notes"}},
               {{"url":"{0}/r/1","html_url":"https://github.com/pittigs/farust/releases/tag/v0.1.0","id":1,
                "tag_name":"v0.1.0","target_commitish":"main","name":"First","draft":false,"prerelease":false,
                "created_at":"2027-01-01T00:00:00Z","published_at":"2027-01-01T00:00:00Z",
                "author":{{"login":"pittigs","id":1,"type":"User"}},"assets":[
                {{"url":"{0}/a/2","id":2,"name":"{name}","label":"",
                  "uploader":{{"login":"pittigs","id":1}},"content_type":"application/octet-stream",
                  "state":"uploaded","size":456,"download_count":9,
                  "created_at":"2027-01-01T00:00:00Z","updated_at":"2027-01-01T00:00:00Z",
                  "browser_download_url":"{0}/asset"}}],
                "tarball_url":"{0}/t","zipball_url":"{0}/z","body":null}}]"#,
            b2.lock().unwrap()
        );
        let dir = std::env::temp_dir().join(format!("farust-legacy-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = binary_path(&dir, RULES_VERSION);
        // The newest release carries only the other platform's asset, so the older release's
        // exact-name asset must win (both point at the same bytes here).
        fetch_release_asset(&format!("{}/releases", srv.base), RULES_VERSION, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&bin).unwrap(), "downloaded bytes are the binary");
        check_binary(&dest, RULES_VERSION).unwrap();
        let v = std::process::Command::new(&dest).arg("version").output().unwrap();
        assert!(v.status.success());
        assert_eq!(parse_rules_from_version(&String::from_utf8_lossy(&v.stdout)), Some(RULES_VERSION));
        // The downloaded binary then runs the update check against the same server.
        let cache = dir.join("updates");
        let o = std::process::Command::new(&dest)
            .args(["update-check", "--url", &format!("{}/latest", srv.base), "--cache"])
            .arg(&cache)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let text = String::from_utf8_lossy(&o.stdout);
        assert!(text.contains("New version v99.0.0 available"), "{text}");
        let o = std::process::Command::new(&dest)
            .args(["update-check", "--url", &format!("{}/latest", srv.base), "--cache"])
            .arg(&cache)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&o.stdout);
        assert!(text.contains("(cached; --force asks again)"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A shallow clone (the CI test shards check out depth 1) has no history: the legacy
    /// table's commits and their content are not there to look up or archive.
    fn shallow_clone() -> bool {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(env!("CARGO_MANIFEST_DIR"))
            .args(["rev-parse", "--is-shallow-repository"])
            .output()
            .expect("git runs in the test environment");
        String::from_utf8_lossy(&out.stdout).trim() == "true"
    }

    /// SEB-53: every commit the legacy table names must exist in the clone the test runs from,
    /// else the source fallback would fail for that rules version. (One `git cat-file` call.)
    #[test]
    fn legacy_table_commits_exist_in_this_clone() {
        use std::io::Write;
        use std::process::Stdio;
        if shallow_clone() {
            eprintln!("legacy test: shallow clone, commit lookup skipped");
            return;
        }
        let mut child = std::process::Command::new("git")
            .arg("-C")
            .arg(env!("CARGO_MANIFEST_DIR"))
            .args(["cat-file", "--batch-check"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("git runs in the test environment");
        let input: String = LEGACY_BUILDS.iter().map(|b| format!("{}\n", b.commit)).collect();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout);
        let missing: Vec<String> = LEGACY_BUILDS
            .iter()
            .zip(text.lines())
            .filter(|(_, l)| l.split_whitespace().nth(1) != Some("commit"))
            .map(|(b, _)| format!("rules v{} = {}", b.rules, b.commit))
            .collect();
        assert!(missing.is_empty(), "commits missing from this clone: {}", missing.join(", "));
    }

    pub const FIXTURE: &str = "tests/fixtures/replays/rules14_scmp001.farust-replay";
    /// Final hash the rules-14 build (commit e601d1b, the parent of the rules-15 bump 6aba97d)
    /// recorded: `farust skirmish SCMP_001 --max-ticks 6000 --record ...` (FA data needed).
    pub const FIXTURE_FINAL_HASH: u64 = 0x81ea_6c4d_2be8_d580;

    /// SEB-53: the committed rules-13 fixture (recorded by a build of the table's rules-13
    /// commit `4ec024dc` with `farust skirmish SCMP_001 --max-ticks 1200 --record`, AI vs AI,
    /// 40 commands, 0 shots) is detected as legacy and refused by this build.
    pub const FIXTURE13: &str = "tests/fixtures/replays/rules13_scmp001.farust-replay";
    pub const FIXTURE13_FINAL_HASH: u64 = 0xbe48_26c2_3ac2_46dc;
    #[test]
    fn rules13_fixture_dispatches_to_the_archived_build() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE13);
        let rep = Replay::load(&p).unwrap();
        assert_eq!(rep.header.rules, 13);
        assert_eq!(rep.final_hash, FIXTURE13_FINAL_HASH);
        assert_eq!(rep.final_tick, 1200);
        assert!(rep.header.build.is_empty(), "v6 header: no build id");
        assert!(matches!(dispatch(rep.header.rules), Dispatch::Legacy(b) if b.rules == 13));
        assert!(rep.header.check_rules("x").is_err());
    }

    /// SEB-81: the rules-26 content-faction fixture, recorded by a build of the table's
    /// rules-26 commit (`3b6b925e`) with the era's content mod enabled:
    /// `FARUST_MODS=<era>/content/farust-content farust skirmish SCMP_001
    /// --factions rustborn,uef --max-ticks 1200 --record ...` (rustborn vs UEF, AI vs AI).
    pub const FIXTURE26: &str = "tests/fixtures/replays/rules26_content_scmp001.farust-replay";
    pub const FIXTURE26_FINAL_HASH: u64 = 0x5f49_53e4_cc8b_1c23;

    #[test]
    fn rules26_content_fixture_dispatches_to_the_archived_build() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE26);
        let rep = Replay::load(&p).unwrap();
        assert_eq!(rep.header.rules, 26);
        assert_eq!(rep.final_hash, FIXTURE26_FINAL_HASH);
        assert_eq!(rep.final_tick, 1200);
        assert!(rep.header.mods.iter().any(|m| m.uid == CONTENT_UID), "the content mod is recorded");
        assert!(matches!(dispatch(rep.header.rules), Dispatch::Legacy(b) if b.rules == 26));
        assert!(rep.header.check_rules("x").is_err());
    }

    /// SEB-81: a stock replay inherits ambient mods; a content replay pins the era content
    /// dir first and keeps the replay's other uids for the old binary to resolve.
    #[test]
    fn legacy_mods_env_pins_era_content_for_content_replays() {
        use crate::mods::ModIdentity;
        let id = |uid: &str| ModIdentity { name: uid.into(), uid: uid.into(), version: "1".into(), hash: 0 };
        assert_eq!(legacy_mods_env(&[], Some(Path::new("/era"))), None);
        assert_eq!(legacy_mods_env(&[id("other-pack")], Some(Path::new("/era"))), None);
        assert_eq!(legacy_mods_env(&[id(CONTENT_UID)], Some(Path::new("/era"))).as_deref(), Some("/era"));
        assert_eq!(
            legacy_mods_env(&[id(CONTENT_UID), id("other-pack")], Some(Path::new("/era"))).as_deref(),
            Some("/era,other-pack")
        );
        assert_eq!(legacy_mods_env(&[id(CONTENT_UID)], None), None, "no era content: inherit");
    }

    /// SEB-81: the era content mod materializes from this clone for rules 26 (and not for
    /// rules 13, whose commit predates content/).
    #[test]
    fn era_content_materializes_from_this_clone() {
        if shallow_clone() {
            eprintln!("legacy test: shallow clone, era content checkout skipped");
            return;
        }
        let root = std::env::temp_dir().join(format!("farust-era-content-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = ensure_era_content(&root, 26, Some(repo)).expect("rules-26 content checks out");
        assert!(dir.join("mod_info.lua").is_file());
        assert!(dir.join("factions").join("rustborn").is_dir());
        // Cached: the second call does not shell out (a bogus repo still hits the cache).
        let again = ensure_era_content(&root, 26, Some(Path::new("/nonexistent"))).unwrap();
        assert_eq!(again, dir);
        assert_eq!(ensure_era_content(&root, 13, Some(repo)), None, "rules 13 predates content/");
        assert_eq!(ensure_era_content(&root, 26, None), Some(dir), "cache hit needs no repo");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Phase 96 exit (ignored: needs the FA data and builds an old commit, ~minutes):
    /// `cargo test --release legacy_exit -- --ignored --nocapture`.
    /// The current build refuses each fixture, obtains the archived build through the legacy
    /// mechanism (release asset, else a local build of the table's commit) and that build plays
    /// the replay to its recorded final hash. SEB-53 added the rules-13 leg (the first rules
    /// version Phase 96 left untested).
    #[test]
    #[ignore = "slow: needs FA data and builds an old commit (minutes)"]
    fn legacy_exit_rules14_replay_plays_to_its_recorded_hash() {
        legacy_exit_for_fixture(FIXTURE, 14, 6000, FIXTURE_FINAL_HASH);
    }

    #[test]
    #[ignore = "slow: needs FA data and builds an old commit (minutes)"]
    fn legacy_exit_rules13_replay_plays_to_its_recorded_hash() {
        legacy_exit_for_fixture(FIXTURE13, 13, 1200, FIXTURE13_FINAL_HASH);
    }

    fn legacy_exit_for_fixture(fixture: &str, rules: u32, ticks: u64, hash: u64) {
        let game_dir = crate::scd::default_game_dir();
        if !game_dir.join("gamedata").is_dir() {
            eprintln!("skipped: no FA data at {}", game_dir.display());
            return;
        }
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture);
        assert!(refusal(&p, Replay::load(&p).unwrap().header.rules).is_some());
        let root = cache_root();
        let opts = EnsureOptions { allow_source_build: true, jobs: 4, ..Default::default() };
        let bin = ensure(&root, rules, &opts, &mut |m| eprintln!("legacy: {m}")).unwrap();
        // Both legs are stock replays: no era-content checkout, ambient mods for the old build.
        let v = verify_with(&bin, &root, &p, &game_dir, None).unwrap();
        assert_eq!((v.rules, v.ticks, v.final_hash), (rules, ticks, hash));
        eprintln!("legacy exit: rules v{rules} replay verified at hash {:016x} via {}", v.final_hash, bin.display());
    }

    /// SEB-81 exit (ignored: needs the FA data and builds an old commit, ~minutes):
    /// the rules-26 content-faction fixture plays through the legacy dispatcher to its
    /// recorded hash, with the era's content mod pinned automatically.
    #[test]
    #[ignore = "slow: needs FA data and builds an old commit (minutes)"]
    fn legacy_exit_rules26_content_replay_plays_to_its_recorded_hash() {
        let game_dir = crate::scd::default_game_dir();
        if !game_dir.join("gamedata").is_dir() {
            eprintln!("skipped: no FA data at {}", game_dir.display());
            return crate::test_support::skip::skip_no_fa();
        }
        let Some(repo) = find_repo() else {
            eprintln!("skipped: no farust checkout for the era content");
            return;
        };
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE26);
        assert!(refusal(&p, Replay::load(&p).unwrap().header.rules).is_some());
        let root = cache_root();
        let opts = EnsureOptions { allow_source_build: true, jobs: 4, ..Default::default() };
        let bin = ensure(&root, 26, &opts, &mut |m| eprintln!("legacy: {m}")).unwrap();
        let v = verify_with(&bin, &root, &p, &game_dir, Some(&repo)).unwrap();
        assert_eq!((v.rules, v.ticks, v.final_hash), (26, 1200, FIXTURE26_FINAL_HASH));
        eprintln!("legacy exit: rules v26 content replay verified at hash {:016x} via {}", v.final_hash, bin.display());
    }
}
