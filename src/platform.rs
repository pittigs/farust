//! Phase 56: per-OS user directories and Forged Alliance install discovery.
//!
//! Linux keeps the XDG layout (`$XDG_CONFIG_HOME`, `$XDG_DATA_HOME`, `$XDG_CACHE_HOME`,
//! falling back to `~/.config`, `~/.local/share`, `~/.cache`). Windows uses `%APPDATA%`
//! (config + data) and `%LOCALAPPDATA%` (cache); macOS uses `~/Library/Application Support`
//! and `~/Library/Caches`. An explicitly set absolute `XDG_*` variable wins on every OS
//! (handy for tests and portable installs).
//!
//! The game install is found (in order) via `$FA_PATH`, then every Steam library listed in
//! `steamapps/libraryfolders.vdf` of the known Steam roots, then GOG / retail / Wine-prefix
//! folders. A folder counts as an install when it has `gamedata/units.scd` (any case).

use std::path::{Path, PathBuf};

/// Steam's folder name for Supreme Commander: Forged Alliance (app 9420).
pub const FA_STEAM_DIR: &str = "Supreme Commander Forged Alliance";
/// Steam app ids of Forged Alliance and of the original Supreme Commander (Phase 92).
pub const FA_STEAM_APP: u32 = 9420;
pub const SUPCOM_STEAM_APP: u32 = 9350;
/// Steam's folder name for the original Supreme Commander (app 9350).
pub const SUPCOM_STEAM_DIR: &str = "Supreme Commander";

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn env_abs(var: &str) -> Option<PathBuf> {
    env_path(var).filter(|p| p.is_absolute())
}

/// The user's home directory (`HOME`, or `USERPROFILE` on Windows).
pub fn home_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        // Git Bash / MSYS export `HOME=/c/Users/x`, which is not an absolute Windows path.
        env_abs("HOME").or_else(|| env_path("USERPROFILE"))
    } else {
        env_path("HOME")
    }
}

/// Phase 177: in test builds the per-user folders ([`config_home`], [`data_home`],
/// [`cache_home`], and through them settings, saves, replays, ratings, synced maps, mods...)
/// resolve to a per-process sandbox under the temp folder, so no test ever writes to (or
/// reads settings from) the real `%APPDATA%`, `%LOCALAPPDATA%` or `~/.local/share/farust`.
/// Sandboxes of finished runs are removed by later runs (dead process on Linux, or older
/// than 12 hours anywhere).
#[cfg(test)]
pub(crate) fn test_sandbox() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let root = std::env::temp_dir().join("farust-test-home");
        sweep_test_sandboxes(&root);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = root.join(format!("{}-{nanos}", std::process::id()));
        for sub in ["config", "data", "cache"] {
            let _ = std::fs::create_dir_all(dir.join(sub));
        }
        dir
    })
}

/// The sandboxed `sub` folder in test builds, `None` otherwise.
fn test_home(sub: &str) -> Option<PathBuf> {
    #[cfg(test)]
    return Some(test_sandbox().join(sub));
    #[cfg(not(test))]
    {
        let _ = sub;
        None
    }
}

#[cfg(test)]
fn sweep_test_sandboxes(root: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    let now = std::time::SystemTime::now();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let pid: Option<u32> = name.split('-').next().and_then(|p| p.parse().ok());
        if pid == Some(std::process::id()) {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= std::time::Duration::from_secs(12 * 3600));
        let dead = cfg!(target_os = "linux") && pid.is_some_and(|p| !Path::new(&format!("/proc/{p}")).exists());
        if old || dead {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Base directory for configuration (`farust/` is appended by callers).
pub fn config_home() -> Option<PathBuf> {
    if let Some(d) = test_home("config") {
        return Some(d);
    }
    if let Some(d) = env_abs("XDG_CONFIG_HOME") {
        return Some(d);
    }
    if cfg!(windows) {
        env_path("APPDATA").or_else(|| home_dir().map(|h| h.join("AppData").join("Roaming")))
    } else if cfg!(target_os = "macos") {
        home_dir().map(|h| h.join("Library").join("Application Support"))
    } else {
        home_dir().map(|h| h.join(".config"))
    }
}

/// Base directory for user data (saves, replays, maps, mods).
pub fn data_home() -> PathBuf {
    if let Some(d) = test_home("data") {
        return d;
    }
    if let Some(d) = env_abs("XDG_DATA_HOME") {
        return d;
    }
    let base = if cfg!(windows) {
        env_path("APPDATA").or_else(|| home_dir().map(|h| h.join("AppData").join("Roaming")))
    } else if cfg!(target_os = "macos") {
        home_dir().map(|h| h.join("Library").join("Application Support"))
    } else {
        home_dir().map(|h| h.join(".local").join("share"))
    };
    base.unwrap_or_else(|| PathBuf::from("."))
}

/// Base directory for caches (extracted map archives, downloaded mods).
pub fn cache_home() -> PathBuf {
    if let Some(d) = test_home("cache") {
        return d;
    }
    if let Some(d) = env_abs("XDG_CACHE_HOME") {
        return d;
    }
    let base = if cfg!(windows) {
        env_path("LOCALAPPDATA").or_else(|| home_dir().map(|h| h.join("AppData").join("Local")))
    } else if cfg!(target_os = "macos") {
        home_dir().map(|h| h.join("Library").join("Caches"))
    } else {
        home_dir().map(|h| h.join(".cache"))
    };
    base.unwrap_or_else(std::env::temp_dir)
}

/// FA's own per-user folder (`Documents/My Games/Gas Powered Games/...`) on a native
/// Windows install; `None` elsewhere (Proton prefixes are derived from the install).
pub fn fa_documents_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    home_dir().map(|h| {
        h.join("Documents").join("My Games").join("Gas Powered Games").join("Supreme Commander Forged Alliance")
    })
}

/// Library roots listed in a Steam `libraryfolders.vdf` (`"path" "…"` entries; `\\` unescaped).
pub fn steam_library_paths(vdf: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in vdf.lines() {
        let mut parts = line.split('"').filter(|s| !s.trim().is_empty());
        if parts.next().is_some_and(|k| k.eq_ignore_ascii_case("path"))
            && let Some(v) = parts.next()
        {
            let p = PathBuf::from(v.replace("\\\\", "\\"));
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Whether the install / library scan may touch `p` on this OS.
///
/// macOS keeps user homes under `/Users`; `/home` is an automount stub and
/// touching anything under it can stall the process (it hung every menu test
/// via the `/` fallback scan). Linux and Windows probe everything, exactly as
/// before.
pub fn install_scan_probes(p: &Path) -> bool {
    if cfg!(target_os = "macos") { !p.starts_with("/home") } else { true }
}

/// Steam installation roots to look in on this OS.
pub fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(p) = env_path(var) {
                roots.push(p.join("Steam"));
            }
        }
        roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
    } else if let Some(h) = home_dir() {
        if cfg!(target_os = "macos") {
            roots.push(h.join("Library").join("Application Support").join("Steam"));
        } else {
            roots.push(h.join(".local").join("share").join("Steam"));
            roots.push(h.join(".steam").join("steam"));
            roots.push(h.join(".steam").join("root"));
            roots.push(h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
            roots.push(h.join("snap/steam/common/.local/share/Steam"));
        }
    }
    // No `/home` on macOS (see `install_scan_probes`); filter before the
    // canonicalize below, which would touch the automount itself.
    roots.retain(|r| install_scan_probes(r));
    // `~/.steam/steam` and `~/.steam/root` are usually symlinks to the same install.
    let mut seen = Vec::new();
    roots.retain(|r| {
        let key = std::fs::canonicalize(r).unwrap_or_else(|_| r.clone());
        let fresh = !seen.contains(&key);
        seen.push(key);
        fresh
    });
    roots
}

/// Every place an FA install may live, most likely first (existing or not).
pub fn fa_install_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    // Phase 92: Steam's own record of where app 9420 went (a renamed install folder too).
    for p in steam_app_dirs(FA_STEAM_APP) {
        push(p);
    }
    for root in steam_roots() {
        push(root.join("steamapps").join("common").join(FA_STEAM_DIR));
        if let Ok(vdf) = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
            for lib in steam_library_paths(&vdf) {
                push(lib.join("steamapps").join("common").join(FA_STEAM_DIR));
            }
        }
    }
    if cfg!(windows) {
        for drive in ["C:", "D:"] {
            push(PathBuf::from(format!(r"{drive}\GOG Games\Supreme Commander - Forged Alliance")));
        }
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(p) = env_path(var) {
                push(p.join("GOG Galaxy").join("Games").join("Supreme Commander Forged Alliance"));
                push(p.join("THQ").join("Gas Powered Games").join("Supreme Commander - Forged Alliance"));
            }
        }
        // Phase 92: install paths the GOG / THQ installers and Steam record in the registry.
        for p in registry_installs() {
            push(p);
        }
    } else if let Some(h) = home_dir() {
        push(h.join("GOG Games").join("Supreme Commander Forged Alliance"));
        let wine = h.join(".wine").join("drive_c");
        for p in prefix_installs(&wine) {
            push(p);
        }
        // Phase 92: Heroic (GOG) and Lutris default game folders.
        for name in ["Supreme Commander Forged Alliance", "Supreme Commander - Forged Alliance"] {
            push(h.join("Games").join("Heroic").join(name));
        }
        for p in prefix_installs(&h.join("Games/supreme-commander-forged-alliance/drive_c")) {
            push(p);
        }
    }
    // Phase 92: a retail / GOG copy installed into a Proton prefix (`compatdata/<app>/pfx`).
    for root in steam_library_roots() {
        let Ok(rd) = std::fs::read_dir(root.join("steamapps").join("compatdata")) else {
            continue;
        };
        for e in rd.flatten() {
            let drive_c = e.path().join("pfx").join("drive_c");
            for p in prefix_installs(&drive_c) {
                if p.is_dir() {
                    push(p);
                }
            }
        }
    }
    // No `/home` on macOS (see `install_scan_probes`): a shared or copied
    // `libraryfolders.vdf`, or a `$HOME` under `/home`, must not stall the scan.
    out.retain(|p| install_scan_probes(p));
    out
}

/// Phase 92: the GOG and retail (THQ) install folders inside a Windows / Wine `drive_c`.
fn prefix_installs(drive_c: &Path) -> Vec<PathBuf> {
    vec![
        drive_c.join("GOG Games").join("Supreme Commander - Forged Alliance"),
        drive_c.join("Program Files (x86)/THQ/Gas Powered Games/Supreme Commander - Forged Alliance"),
        drive_c.join("Program Files/THQ/Gas Powered Games/Supreme Commander - Forged Alliance"),
    ]
}

/// Phase 92: every Steam library root (the Steam roots plus `libraryfolders.vdf` entries).
pub fn steam_library_roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for root in steam_roots() {
        if !out.contains(&root) {
            out.push(root.clone());
        }
        if let Ok(vdf) = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
            for lib in steam_library_paths(&vdf) {
                // No `/home` on macOS (see `install_scan_probes`): never follow a
                // Linux library path into the automount from a shared `.vdf`.
                if install_scan_probes(&lib) && !out.contains(&lib) {
                    out.push(lib);
                }
            }
        }
    }
    out
}

/// Phase 92: `"installdir"` of a Steam `appmanifest_<id>.acf`.
pub fn steam_app_installdir(acf: &str) -> Option<String> {
    acf.lines().find_map(|line| {
        let mut parts = line.split('"').filter(|s| !s.trim().is_empty());
        if parts.next().is_some_and(|k| k.eq_ignore_ascii_case("installdir")) {
            parts.next().map(str::to_string).filter(|v| !v.trim().is_empty())
        } else {
            None
        }
    })
}

/// Phase 92: folders under `steamapps/common` Steam installed app `app_id` into, per library
/// (from its `appmanifest_<id>.acf`; libraries without the manifest are skipped).
pub fn steam_app_dirs(app_id: u32) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for lib in steam_library_roots() {
        let apps = lib.join("steamapps");
        if let Ok(acf) = std::fs::read_to_string(apps.join(format!("appmanifest_{app_id}.acf")))
            && let Some(dir) = steam_app_installdir(&acf)
        {
            let p = apps.join("common").join(dir);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Phase 92: install folders from `reg query` output (`    InstallLocation    REG_SZ    D:\X`):
/// values named `path`, `InstallLocation`, `InstallationDirectory` or `InstallPath`.
pub fn parse_reg_query(out: &str) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for line in out.lines() {
        let mut parts = line.trim().splitn(3, "    ").map(str::trim);
        let (Some(name), Some(ty), Some(val)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let wanted = ["path", "installlocation", "installationdirectory", "installpath"];
        if ty.starts_with("REG_") && !val.is_empty() && wanted.iter().any(|w| name.eq_ignore_ascii_case(w)) {
            let p = PathBuf::from(val.trim_end_matches('\\'));
            if !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

/// Phase 92: FA install folders recorded in the Windows registry (THQ retail key, GOG Galaxy
/// game keys, Steam's uninstall entry for app 9420), via `reg.exe` (no extra crates).
fn registry_installs() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let keys = [
        r"HKLM\SOFTWARE\WOW6432Node\THQ\Gas Powered Games\Supreme Commander - Forged Alliance",
        r"HKLM\SOFTWARE\THQ\Gas Powered Games\Supreme Commander - Forged Alliance",
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Steam App 9420",
        r"HKLM\SOFTWARE\WOW6432Node\GOG.com\Games",
    ];
    let mut out = Vec::new();
    for key in keys {
        let Ok(o) = std::process::Command::new("reg").args(["query", key, "/s"]).output() else {
            continue;
        };
        let text = String::from_utf8_lossy(&o.stdout);
        for p in parse_reg_query(&text) {
            let name = p.to_string_lossy().to_ascii_lowercase();
            if (name.contains("forged alliance") || !key.ends_with("Games")) && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// `dir` holds a Forged Alliance install (`gamedata/units.scd`, case-insensitive).
pub fn is_fa_install(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.file_name().to_string_lossy().eq_ignore_ascii_case("gamedata")
            && std::fs::read_dir(e.path())
                .is_ok_and(|g| g.flatten().any(|f| f.file_name().to_string_lossy().eq_ignore_ascii_case("units.scd")))
    })
}

/// The first existing FA install among [`fa_install_candidates`].
pub fn discover_fa_install() -> Option<PathBuf> {
    fa_install_candidates().into_iter().find(|p| is_fa_install(p))
}

/// Game directory: `$FA_PATH`, else the folder saved in `settings.ini` (when it still holds
/// an install), else the discovered install, else the most likely Steam location (so error
/// messages name a sensible path).
pub fn default_game_dir() -> PathBuf {
    if let Some(d) = env_path("FA_PATH") {
        return d;
    }
    // Phase 92: the folder picked in the first-run wizard / Options (`game_dir=` in settings).
    if let Some(d) = crate::settings::saved_game_dir()
        && is_fa_install(&d)
    {
        return d;
    }
    discover_fa_install()
        .or_else(|| fa_install_candidates().into_iter().next())
        .unwrap_or_else(|| PathBuf::from(FA_STEAM_DIR))
}

/// `farust platform`: prints the directories and install discovery for this machine.
pub fn cmd_platform() -> Result<(), String> {
    println!("os:        {} / {}", std::env::consts::OS, std::env::consts::ARCH);
    println!(
        "config:    {}",
        config_home().map(|p| p.join("farust").display().to_string()).unwrap_or_else(|| "(none)".into())
    );
    println!("data:      {}", data_home().join("farust").display());
    println!("cache:     {}", cache_home().join("farust").display());
    if let Some(d) = fa_documents_dir() {
        println!("fa user:   {}", d.display());
    }
    match env_path("FA_PATH") {
        Some(p) => {
            println!("FA_PATH:   {} ({})", p.display(), if is_fa_install(&p) { "ok" } else { "no gamedata/units.scd" })
        }
        None => println!("FA_PATH:   (unset)"),
    }
    println!("candidates:");
    for c in fa_install_candidates() {
        println!("  [{}] {}", if is_fa_install(&c) { "x" } else { " " }, c.display());
    }
    println!("game dir:  {}", default_game_dir().display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_library_folders_including_windows_escapes() {
        let vdf = r#""libraryfolders"
{
	"0"
	{
		"path"		"/home/user/.local/share/Steam"
		"label"		""
		"apps" { "9420" "123" }
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
	}
	"2"
	{
		"PATH"		"/mnt/games/SteamLibrary"
	}
}"#;
        assert_eq!(
            steam_library_paths(vdf),
            vec![
                PathBuf::from("/home/user/.local/share/Steam"),
                PathBuf::from(r"D:\SteamLibrary"),
                PathBuf::from("/mnt/games/SteamLibrary"),
            ]
        );
        assert!(steam_library_paths("garbage \"label\" \"x\"").is_empty());
    }

    #[test]
    fn install_detection_is_case_insensitive_and_needs_units_scd() {
        let root = std::env::temp_dir().join(format!("farust-platform-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("GameData")).unwrap();
        assert!(!is_fa_install(&root), "no units.scd yet");
        std::fs::write(root.join("GameData").join("Units.SCD"), b"x").unwrap();
        assert!(is_fa_install(&root));
        assert!(!is_fa_install(&root.join("missing")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_steam_manifests_and_registry_output() {
        let acf =
            "\"AppState\"\n{\n\t\"appid\"\t\t\"9420\"\n\t\"installdir\"\t\t\"Supreme Commander Forged Alliance\"\n}";
        assert_eq!(steam_app_installdir(acf).as_deref(), Some("Supreme Commander Forged Alliance"));
        assert_eq!(steam_app_installdir("\"installdir\" \"\""), None);
        let reg = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\GOG.com\\Games\\1207658769\r\n    path    REG_SZ    D:\\GOG Games\\Supreme Commander - Forged Alliance\\\r\n    gameName    REG_SZ    Supreme Commander: Forged Alliance\r\n    InstallationDirectory    REG_SZ    C:\\THQ\\FA\r\n";
        assert_eq!(
            parse_reg_query(reg),
            vec![PathBuf::from("D:\\GOG Games\\Supreme Commander - Forged Alliance"), PathBuf::from("C:\\THQ\\FA")]
        );
        assert!(parse_reg_query("ERROR: The system was unable to find the specified registry key").is_empty());
    }

    #[test]
    fn install_scan_skips_home_on_macos_only() {
        // macOS homes live under `/Users`; `/home` is an automount stub that can
        // stall the scan, so it is skipped there — and only there.
        let home = Path::new("/home/player/.local/share/Steam");
        if cfg!(target_os = "macos") {
            assert!(!install_scan_probes(home));
            assert!(!install_scan_probes(Path::new("/home")));
            assert!(!install_scan_probes(Path::new("/home/player")));
        } else {
            assert!(install_scan_probes(home));
            assert!(install_scan_probes(Path::new("/home")));
        }
        // Everything else is probed on every OS (a `/home2` prefix is not `/home`).
        for p in [
            "/Users/player/Library/Application Support/Steam",
            "/home2/player/Steam",
            "C:\\Program Files (x86)\\Steam",
            "relative/path",
            "/",
        ] {
            assert!(install_scan_probes(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn install_scan_roots_and_candidates_are_all_probeable() {
        let roots = steam_roots();
        let libs = steam_library_roots();
        let cands = fa_install_candidates();
        for p in roots.iter().chain(&libs).chain(&cands) {
            assert!(install_scan_probes(p), "unprobeable scan path: {}", p.display());
        }
    }

    #[test]
    fn candidates_cover_steam_and_dirs_are_absolute_with_home() {
        let c = fa_install_candidates();
        assert!(c.iter().any(|p| p.ends_with(Path::new("steamapps/common").join(FA_STEAM_DIR))));
        if home_dir().is_some() {
            assert!(data_home().is_absolute());
            assert!(cache_home().is_absolute());
            assert!(config_home().is_some_and(|p| p.is_absolute()));
        }
    }

    /// Phase 177 guard: in test builds every default per-user folder (settings, saves,
    /// replays, ratings, synced maps, mods, user maps, ...) resolves inside the test sandbox,
    /// never to the real `%APPDATA%` / `%LOCALAPPDATA%` / `~/.local/share` / `~/.config`.
    #[test]
    fn tests_never_resolve_real_user_folders() {
        let sb = test_sandbox();
        assert!(sb.starts_with(std::env::temp_dir()), "{}", sb.display());
        let env_set = |v: &str| std::env::var_os(v).is_some_and(|x| !x.is_empty());
        let mut dirs: Vec<(&str, PathBuf)> = vec![
            ("config_home", config_home().unwrap()),
            ("data_home", data_home()),
            ("cache_home", cache_home()),
            ("settings::config_dir", crate::settings::config_dir().unwrap()),
            ("settings::data_dir", crate::settings::data_dir().unwrap()),
            ("synced_maps_dir", crate::map_pack::synced_maps_dir()),
            ("farust_maps_dir", crate::scenario::farust_maps_dir()),
            ("map_cache_dir", crate::scenario::map_cache_dir()),
            ("downloaded_mods_dir", crate::mods::downloaded_mods_dir()),
            ("default_mods_dir", crate::mods::default_mods_dir()),
            ("user_modes_dir", crate::game_mode::user_modes_dir()),
            ("user_missions_dir", crate::map_pack::user_missions_dir()),
        ];
        if !env_set("FARUST_DATA_DIR") {
            for kind in ["saves", "replays", "crashes", "matchmaking", "rendezvous-ratings", "updates", "lobby"] {
                dirs.push(("savegame::data_dir", crate::savegame::data_dir(kind)));
            }
            if !env_set("FARUST_RENDEZVOUS_RATINGS_DIR") {
                dirs.push(("default_ratings_dir", crate::rendezvous::default_ratings_dir()));
            }
            if !env_set("FARUST_VAULT_DIR") {
                dirs.push(("default_vault_dir", crate::vault::default_vault_dir()));
            }
            if !env_set("FARUST_RENDEZVOUS_REPLAY_DIR") {
                dirs.push(("default_replay_store_dir", crate::rendezvous::default_replay_store_dir()));
            }
        }
        if let Some(p) = crate::settings::settings_path() {
            dirs.push(("settings_path", p));
        }
        for (what, d) in dirs {
            assert!(d.starts_with(sb), "{what} resolves outside the test sandbox: {}", d.display());
        }
    }
}
